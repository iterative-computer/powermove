//! Settings › Account: the picture everybody sees of this person. One of the
//! faces in one of their colours, or a photo of their own.
use super::{avatars, form::Form, person::At};
use gpui::App;
use pm_cloud_client::NewAvatar;
use pm_shell::avatar::{self, Avatar};
use std::{cell::RefCell, rc::Rc};

#[cfg_attr(target_os = "macos", path = "picture_sheet/mac.rs")]
#[cfg_attr(not(target_os = "macos"), path = "picture_sheet/drawn.rs")]
mod native;
use native::{Block, photo};

/// A face to choose, the picture as it will be, and the room beside it: with
/// the gaps, a card's width.
const FACE: f64 = 48.;
const APART: f64 = 20.;
const NOT: &str = "That file isn’t a picture Powermove can read.";
const TOO_MUCH: &str = "That picture is too detailed to keep this small. Try another.";
/// What the file chooser offers, in each system's own names.
const PICTURES: &[&str] = if cfg!(target_os = "macos") {
    &["public.image"]
} else {
    &["png", "jpg", "jpeg", "webp", "avif", "heic", "heif", "tif", "tiff", "gif", "bmp"]
};

#[derive(Clone)]
struct Chosen {
    face: String,
    colour: String,
    /// It is that face and not a photo.
    drawn: bool,
    /// The new photo, a PNG, and what it is kept as here.
    photo: Option<(String, Vec<u8>)>,
}
impl Chosen {
    fn of(now: &Avatar) -> Self {
        let first = |mut all: Box<dyn Iterator<Item = &'static str>>| all.next().unwrap_or_default().to_owned();
        let (face, colour) = match now {
            Avatar::Face { face, colour } => (face.clone(), colour.clone()),
            _ => (first(Box::new(avatar::faces())), first(Box::new(avatar::colours()))),
        };
        Self { face, colour, drawn: matches!(now, Avatar::Face { .. }), photo: None }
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

impl crate::session::Controller {
    pub(crate) fn account_picture(&mut self, cx: &mut gpui::Context<Self>) {
        let at = At { window: self.settings_window(cx), ..self.at() };
        cx.defer(move |cx| open(at, cx));
    }
}
/// Asks which picture the account has from here on.
pub fn open(at: At, cx: &mut App) {
    let mut sheet = super::form::blank("Your Picture", &at.tokens);
    sheet.line("Everyone you work with sees it.", at.tokens.typography.body.into(), at.tokens.colors.secondary);
    let chosen = Rc::new(RefCell::new(Chosen::of(&crate::cloud::avatar(cx))));
    let block = Rc::new(Block::on(&mut sheet, at.tokens.accessibility.reduce_motion));
    sheet.button("photo", "Choose Photo…", true, false, false);
    sheet.button("shuffle", "Shuffle", true, false, false);
    sheet.button("cancel", "Cancel", true, false, true);
    sheet.button("apply", "Save", true, true, false);
    sheet.footer(&["cancel", "apply"], ["photo", "shuffle"]);
    block.show(&chosen.borrow());
    block.show_large(crate::cloud::avatar(cx));
    let window = at.window.clone();
    let first = block.clone();
    let form = Form::present((sheet, Default::default()), &window, None, &at.tokens, cx, move |form, action, cx| {
        match (action.split_once(':'), action) {
            (Some(("face", face)), _) => {
                let mut chosen = chosen.borrow_mut();
                (chosen.face, chosen.drawn, chosen.photo) = (face.into(), true, None);
            }
            (Some(("colour", colour)), _) => {
                let mut chosen = chosen.borrow_mut();
                (chosen.colour, chosen.drawn, chosen.photo) = (colour.into(), true, None);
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
                (chosen.drawn, chosen.photo) = (true, None);
            }
            (_, "photo") => {
                let file = crate::platform::typed_file(&form.window(), "Choose a picture of you.", PICTURES);
                let (form, chosen, block) = (form.clone(), chosen.clone(), block.clone());
                return cx
                    .spawn(async move |_| {
                        let Ok(Some(path)) = file.recv().await else { return };
                        match photo(&path) {
                            Ok(png) => {
                                let id = pm_project_history::new_project_id();
                                avatar::keep(&id, &png);
                                let mut chosen = chosen.borrow_mut();
                                (chosen.drawn, chosen.photo) = (false, Some((id, png)));
                                block.show(&chosen);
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
        block.show(&chosen.borrow());
    });
    first.first(&form.open);
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_cloud_client::PHOTO_SIDE;
    use std::path::Path;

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
    /// As an iPhone writes one: lying on its side, to be turned when shown.
    #[test]
    fn a_phones_photo_stands_upright() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../engine/fixtures/still-tiles.heic");
        let png = photo(&file).unwrap();
        let read = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(read.dimensions(), (PHOTO_SIDE, PHOTO_SIDE));
        // Red over green; stored, they lie side by side.
        let (above, below) = (read.get_pixel(139, 40).0, read.get_pixel(139, 238).0);
        assert!(above[0] > 150 && above[1] < 90, "{above:?}");
        assert!(below[1] > 120 && below[0] < 90, "{below:?}");
    }
    /// The cloud there is for looking keeps it and gives it back.
    #[test]
    fn a_photo_comes_back_from_the_cloud_as_it_was_sent() {
        let cloud = pm_cloud_client::Cloud::new(std::sync::Arc::new(super::super::fake::Fake::studio()));
        let Ok(pm_cloud_client::wire::avatar::Avatar::Photo { photo }) = cloud.set_avatar(NewAvatar::Photo(b"a picture".to_vec())) else { panic!() };
        assert_eq!(cloud.photo(&photo).unwrap(), b"a picture");
    }
}
