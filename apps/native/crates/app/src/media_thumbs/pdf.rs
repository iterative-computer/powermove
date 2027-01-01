//! Reuse the desktop's thumbnail when it belongs to this version of the
//! file. Never run a thumbnailer or open the PDF to make a preview.
use super::{PREVIEW_EDGE, Preview, cached_preview};
use md5::{Digest, Md5};
use std::io::BufReader;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub(super) fn preview(path: &Path, meta: &std::fs::Metadata) -> Option<Preview> {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))?;
    let uri = url::Url::from_file_path(std::path::absolute(path).ok()?).ok()?;
    let name = format!("{:x}.png", Md5::digest(uri.as_str().as_bytes()));
    for size in ["x-large", "large", "normal"] {
        let file = cache.join("thumbnails").join(size).join(&name);
        if let Some(picture) = read(&file, uri.as_str(), meta.mtime()) {
            let mut hash = blake3::Hasher::new_derive_key("powermove PDF thumbnail");
            hash.update(&picture.width().to_le_bytes());
            hash.update(picture.as_raw());
            let digest = hash.finalize();
            let key = format!("agent-thumb/{}", &digest.to_hex()[..32]);
            return cached_preview(key, || {
                Some(if picture.width().max(picture.height()) > PREVIEW_EDGE {
                    image::DynamicImage::ImageRgba8(picture)
                        .thumbnail(PREVIEW_EDGE, PREVIEW_EDGE)
                        .into_rgba8()
                } else {
                    picture
                })
            });
        }
    }
    None
}

fn read(file: &Path, uri: &str, modified: i64) -> Option<image::RgbaImage> {
    if !file.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let input = std::fs::File::open(file).ok()?;
    if input.metadata().ok()?.len() > 4 << 20 {
        return None;
    }
    let mut decoder = png::Decoder::new(BufReader::new(input));
    decoder.set_limits(png::Limits { bytes: 4 << 20 });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut png = decoder.read_info().ok()?;
    let (w, h) = png.info().size();
    if w.max(h) > 512 || png.info().animation_control.is_some() {
        return None;
    }
    let mut bytes = vec![0; png.output_buffer_size()?];
    let frame = png.next_frame(&mut bytes).ok()?;
    png.finish().ok()?;
    let field = |name: &str| {
        png.info()
            .uncompressed_latin1_text
            .iter()
            .find(|t| t.keyword == name)
            .map(|t| t.text.as_str())
    };
    if field("Thumb::URI")? != uri || field("Thumb::MTime")?.parse::<i64>().ok()? != modified {
        return None;
    }
    match frame.color_type {
        png::ColorType::Rgba => image::RgbaImage::from_raw(w, h, bytes),
        png::ColorType::Rgb => Some(
            image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(w, h, bytes)?).into_rgba8(),
        ),
        png::ColorType::Grayscale => Some(
            image::DynamicImage::ImageLuma8(image::GrayImage::from_raw(w, h, bytes)?).into_rgba8(),
        ),
        png::ColorType::GrayscaleAlpha => Some(
            image::DynamicImage::ImageLumaA8(image::GrayAlphaImage::from_raw(w, h, bytes)?)
                .into_rgba8(),
        ),
        png::ColorType::Indexed => None,
    }
}
