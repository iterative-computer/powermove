//! Stills with a colour profile of their own, and the TIFF kinds the `image`
//! crate doesn't open: the same values on every system.

use pm_media::image::{self, icc::IccClass, imageio, rgba_unit};
use pm_media::pool::FramePool;
use pm_protocol::color::AlphaMode;
use std::path::PathBuf;
use tempfile::TempDir;

/// A little-endian TIFF of one strip: `bits` a sample, `samples` a pixel.
fn tiff(dir: &TempDir, size: (u32, u32), bits: u32, samples: u32, more: &[(u32, u32)], data: &[u8]) -> PathBuf {
    let mut tags = vec![
        (256, size.0), (257, size.1), (259, 1), (273, 0), (277, samples), (278, size.1),
        (279, data.len() as u32), (284, 1),
    ];
    tags.extend(more);
    tags.push((258, 0));
    tags.sort();
    let depths = 8 + 2 + 12 * tags.len() as u32 + 4;
    let start = depths + samples * 2;
    let mut out = b"II*\0\x08\0\0\0".to_vec();
    out.extend((tags.len() as u16).to_le_bytes());
    for (tag, value) in tags {
        let long = matches!(tag, 273 | 279);
        let (count, value) = match tag {
            258 if samples == 2 => (2, bits | bits << 16),
            258 => (samples, depths),
            273 => (1, start),
            _ => (1, value),
        };
        out.extend((tag as u16).to_le_bytes());
        out.extend((if long { 4u16 } else { 3 }).to_le_bytes());
        out.extend(count.to_le_bytes());
        out.extend(value.to_le_bytes());
    }
    out.extend([0; 4]);
    (0..samples).for_each(|_| out.extend((bits as u16).to_le_bytes()));
    out.extend(data);
    let path = dir.path().join(format!("{bits}-{samples}.tif"));
    std::fs::write(&path, out).unwrap();
    path
}

fn near(got: &[f32], want: &[f32], by: f32) {
    assert_eq!(got.len(), want.len());
    assert!(got.iter().zip(want).all(|(a, b)| (a - b).abs() <= by), "{got:?} is not {want:?}");
}

#[test]
fn an_adobe_rgb_picture_is_read_through_its_profile() {
    use ::image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("adobe.png");
    let mut png = PngEncoder::new(std::fs::File::create(&path).unwrap());
    png.set_icc_profile(moxcms::ColorProfile::new_adobe_rgb().encode().unwrap()).unwrap();
    let px = [0, 255, 0, 255, 255, 255, 255, 51, 128, 128, 128, 255];
    png.write_image(&px, 3, 1, ExtendedColorType::Rgba8).unwrap();
    let pool = FramePool::new(0);
    let still = image::read(&path, &pool).unwrap();
    assert_eq!(still.color.icc_class, Some(IccClass::Other));
    let linear = imageio::convert_to_linear_srgb(&still, &pool, AlphaMode::Straight).unwrap();
    assert_eq!(linear.color.alpha, AlphaMode::Premultiplied);
    let half = (128f32 / 255.0).powf(563.0 / 256.0);
    // Adobe RGB's green lies outside sRGB and isn't clipped.
    let want = [-0.3985, 1.0, -0.0429, 1.0, 0.2, 0.2, 0.2, 0.2, half, half, half, 1.0];
    near(&rgba_unit(&linear.frame).unwrap(), &want, 2e-3);
}

#[test]
fn a_gray_tiff_keeps_its_depth_and_its_alpha() {
    let dir = TempDir::new().unwrap();
    let pool = FramePool::new(0);
    let gray = [(262, 1), (338, 2)];
    let still = image::read(&tiff(&dir, (2, 1), 8, 2, &gray, &[200, 255, 40, 51]), &pool).unwrap();
    assert_eq!((still.bit_depth, still.color.alpha), (8, AlphaMode::Straight));
    let (a, b) = (200.0 / 255.0, 40.0 / 255.0);
    near(&rgba_unit(&still.frame).unwrap(), &[a, a, a, 1.0, b, b, b, 0.2], 1e-6);
    let data: Vec<u8> = [1000u16, 65535, 300, 32768].iter().flat_map(|v| v.to_le_bytes()).collect();
    let still = image::read(&tiff(&dir, (1, 2), 16, 2, &gray, &data), &pool).unwrap();
    assert_eq!((still.bit_depth, still.frame.format.height), (16, 2));
    let (a, b) = (1000.0 / 65535.0, 300.0 / 65535.0);
    near(&rgba_unit(&still.frame).unwrap(), &[a, a, a, 1.0, b, b, b, 32768.0 / 65535.0], 1e-6);
}

#[test]
fn a_cmyk_tiff_without_a_profile_is_device_cmyk() {
    let dir = TempDir::new().unwrap();
    let file = tiff(&dir, (2, 1), 8, 4, &[(262, 5), (332, 1)], &[255, 0, 0, 0, 0, 51, 102, 51]);
    let still = image::read(&file, &FramePool::new(0)).unwrap();
    near(&rgba_unit(&still.frame).unwrap(), &[0.0, 1.0, 1.0, 1.0, 0.8, 0.64, 0.48, 1.0], 1e-3);
}
