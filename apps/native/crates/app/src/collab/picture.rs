//! What a shared project looks like to whoever hasn't got it on their Mac:
//! Home's picture of it, which goes along with every push of Main.
use crate::{poster, session::Controller};
use gpui::{App, Context};
use pm_cloud_client::wire::Uuid;
use std::path::{Path, PathBuf};

/// The most the cloud takes (`PICTURE_BYTES`), and how wide a card needs it.
const BYTES: usize = 200 * 1024;
const WIDTH: u32 = 640;

/// A poster as it is sent. `None`: there is nothing to see in it.
fn sent(png: &[u8]) -> Option<Vec<u8>> {
    use image::codecs::jpeg::JpegEncoder;
    let picture = poster::has_content(png).then(|| image::load_from_memory(png).ok()).flatten()?;
    let picture = image::DynamicImage::ImageRgb8(picture.thumbnail(WIDTH, 2 * WIDTH).to_rgb8());
    [85, 65, 40].into_iter().find_map(|quality| {
        let mut jpeg = vec![];
        picture.write_with_encoder(JpegEncoder::new_with_quality(&mut jpeg, quality)).ok()?;
        (jpeg.len() <= BYTES).then_some(jpeg)
    })
}
/// Where picture `id` of `project` is kept; another one of it takes its place.
fn file(dir: &Path, project: &Uuid, id: &str) -> PathBuf {
    dir.join(format!("cloud-{project}-{id}.jpg"))
}
/// Picture `id` of `project`, from here or the cloud, then `done` with it.
pub(crate) fn read(dir: PathBuf, project: Uuid, id: String, cx: &mut App, done: impl FnOnce(Option<Vec<u8>>, &mut App) + 'static) {
    let read = move |cloud: &pm_cloud_client::Cloud| {
        let kept = file(&dir, &project, &id);
        if let Ok(jpeg) = std::fs::read(&kept) {
            return Ok(jpeg);
        }
        let jpeg = cloud.picture(&project)?;
        let _ = std::fs::create_dir_all(&dir);
        let before = format!("cloud-{project}-");
        for old in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if old.file_name().to_string_lossy().starts_with(&before) {
                let _ = std::fs::remove_file(old.path());
            }
        }
        let _ = std::fs::write(kept, &jpeg);
        Ok(jpeg)
    };
    super::run(cx, read, move |jpeg, cx| done(jpeg.ok(), cx));
}
impl Controller {
    /// Has the cloud show the open project as it is now.
    pub(crate) fn send_picture(&mut self, cx: &mut Context<Self>) {
        let (Some(session), Some(published)) = (self.session.clone(), self.published.clone()) else { return };
        let Some(project) = self.cloud_link().project else { return };
        if !self.branch().is_some_and(|branch| branch.is_main()) {
            return;
        }
        self.sync.pictured = true;
        let renderer = crate::mcp_services::frame_renderer(
            self.kernel.clone(),
            session.project.clone(),
            self.profile.clone(),
            self.job_overrides.clone(),
            crate::mcp_services::Capture::Poster,
        );
        let (Ok(renderer), dir) = (renderer, self.profile.join("caches").join("thumbnails")) else { return };
        let send = move |cloud: &pm_cloud_client::Cloud| {
            let (size, duration) = poster::frame_of(&published);
            let png = poster::write(&renderer, Some(published), &dir, &session.project, poster::now_ms(), size, duration);
            // One without its footage or its 3D isn't what the others would see.
            let png = png.filter(|_| crate::mcp_services::poster_is_whole(&session.project));
            match png.as_deref().and_then(sent) {
                Some(jpeg) => cloud.set_picture(&project, &jpeg),
                None => Ok(()),
            }
        };
        super::run(cx, send, |sent, _| {
            if let Err(why) = sent {
                eprintln!("[cloud] a project's picture wasn't sent: {why}");
            }
        });
    }
    /// The same once for one shared before there were pictures.
    pub(crate) fn send_first_picture(&mut self, cx: &mut Context<Self>) {
        if self.sync.pictured || self.sync.arriving {
            return;
        }
        let up_to_date = self.sharing_status(cx).is_some_and(|status| {
            status.running.is_none() && status.state.as_ref().is_some_and(|state| !state.arriving && state.behind.count() == 0)
        });
        let Some(project) = up_to_date.then(|| self.cloud_link().project).flatten() else { return };
        let listed = super::lists(cx).and_then(|lists| lists.shared.iter().find(|one| one.id == project.as_str()));
        if listed.is_some_and(|one| one.picture.is_none() && one.deleted_ms.is_none()) {
            self.send_picture(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn png(w: u32, h: u32, at: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut png = std::io::Cursor::new(vec![]);
        image::RgbImage::from_fn(w, h, |x, y| image::Rgb(at(x, y))).write_to(&mut png, image::ImageFormat::Png).unwrap();
        png.into_inner()
    }
    #[test]
    fn a_picture_is_small_whatever_is_in_it_and_an_empty_one_is_not_sent() {
        assert_eq!(sent(&png(960, 540, |_, _| [0; 3])), None);
        let size = |jpeg: &[u8]| {
            let picture = image::load_from_memory(jpeg).unwrap();
            (picture.width(), picture.height())
        };
        let mut noise = 1u32;
        let grain: Vec<u8> = (0..1920 * 1080 * 3).map(|_| { noise = noise.wrapping_mul(1664525).wrapping_add(1013904223); (noise >> 24) as u8 }).collect();
        let jpeg = sent(&png(1920, 1080, |x, y| { let at = ((y * 1920 + x) * 3) as usize; [grain[at], grain[at + 1], grain[at + 2]] })).unwrap();
        assert!(jpeg.len() <= BYTES && size(&jpeg) == (640, 360));
        // A small one isn't blown up, and a tall one stays tall.
        let jpeg = sent(&png(360, 640, |x, _| [(x % 255) as u8; 3])).unwrap();
        assert!(size(&jpeg).0 < size(&jpeg).1 && jpeg.starts_with(&[0xff, 0xd8]) && jpeg.ends_with(&[0xff, 0xd9]));
    }
}
