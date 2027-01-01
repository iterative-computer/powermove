//! The same where we draw the sheet.
use super::{APART, Chosen, FACE, NOT, TOO_MUCH};
use crate::{dialogs::sheet_layout::native::{Control, Item, Shared, Sheet}, sheets::OpenSheet};
use pm_cloud_client::{PHOTO_BYTES, PHOTO_SIDE};
use pm_shell::avatar::{self, Avatar};
use std::{io::Cursor, path::Path};

/// The picture as it will be over the colours, and beside them the faces.
pub(super) struct Block(Shared);
impl Block {
    pub(super) fn on(sheet: &mut Sheet, _: bool) -> Self {
        sheet.pictures([("face", "Face", 5), ("colour", "Color", 3)], [FACE as f32, APART as f32]);
        Self(sheet.model.clone())
    }
    /// The arrow keys choose a face from the start.
    pub(super) fn first(&self, open: &OpenSheet) {
        open.enter("face");
    }
    pub(super) fn show_large(&self, picture: Avatar) {
        self.0.change(|m| {
            for item in &mut m.items {
                if let Item::Pictures { large, .. } = item {
                    *large = Some(picture.clone());
                }
            }
        });
    }
    /// Has every one show what pressing it gives.
    pub(super) fn show(&self, chosen: &Chosen) {
        self.show_large(chosen.shown());
        let faces = avatar::faces().map(|face| (face.to_owned(), chosen.face(face))).collect();
        let colours = avatar::colours().map(|colour| (colour.to_owned(), chosen.colour(colour))).collect();
        self.0.change(|m| {
            for (id, now, each) in [("face", &chosen.face, faces), ("colour", &chosen.colour, colours)] {
                let each: Vec<(String, Avatar)> = each;
                if let Some(Control::Pictures { all, chosen: at, .. }) = m.parts.get_mut(id).map(|part| &mut part.control) {
                    *at = each.iter().position(|(name, _)| name == now).filter(|_| chosen.drawn);
                    *all = each;
                }
            }
        });
    }
}
/// The middle of the photo at `path`, as large as the cloud keeps one, and
/// nothing else the file says.
pub(super) fn photo(path: &Path) -> Result<Vec<u8>, &'static str> {
    let file = std::fs::read(path).map_err(|_| NOT)?;
    let (w, h, px) = pm_compat_runner::read_picture(&file).ok_or(NOT)?;
    let picture = image::RgbaImage::from_raw(w, h, px).ok_or(NOT)?;
    let short = w.min(h);
    let middle = image::imageops::crop_imm(&picture, (w - short) / 2, (h - short) / 2, short, short);
    let small = image::imageops::resize(&*middle, PHOTO_SIDE, PHOTO_SIDE, image::imageops::FilterType::Lanczos3);
    let mut png = vec![];
    small.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png).map_err(|_| NOT)?;
    if png.len() > PHOTO_BYTES { Err(TOO_MUCH) } else { Ok(png) }
}
