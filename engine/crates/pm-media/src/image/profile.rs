//! Samples through an ICC profile into extended linear sRGB, relative
//! colorimetric, where there is no ColorSync. Gray and matrix profiles by
//! their own curves and colorants, exactly and with nothing clipped; the
//! ones made of tables (printers, scanners, CMYK) by `moxcms`.

use super::icc;
use crate::error::{MediaError, Result};
use moxcms::{ColorProfile, Layout, RenderingIntent, TransformOptions};

type Matrix = [[f64; 3]; 3];

/// The sRGB colorants as sRGB's own profile states them (columns, D50).
const SRGB: Matrix = [
    [0.436_065_674, 0.385_147_095, 0.143_066_406],
    [0.222_488_403, 0.716_873_169, 0.060_607_910],
    [0.013_916_016, 0.097_076_416, 0.714_096_069],
];

fn inverse(m: Matrix) -> Matrix {
    let minor = |r: usize, c: usize| {
        let (a, b, x, y) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
        m[a][x] * m[b][y] - m[a][y] * m[b][x]
    };
    let det: f64 = (0..3).map(|c| m[0][c] * minor(0, c)).sum();
    [0, 1, 2].map(|r| [0, 1, 2].map(|c| minor(c, r) / det))
}

/// Converts four values a pixel in place: R, G, B (a gray profile takes the
/// first), or C, M, Y, K with 1 for full ink. The fourth comes back as 1.
pub(super) fn to_linear_srgb(profile: &[u8], px: &mut [f32]) -> Result<()> {
    let broken = || MediaError::Image("the picture's ICC profile can't be used".into());
    let space = profile.get(16..20).ok_or_else(broken)?;
    let has = |sig: &[u8; 4]| icc::tag(profile, sig).is_some();
    if space == b"CMYK" || has(b"A2B0") || has(b"A2B1") {
        return tables(profile, space, has(b"A2B1"), px);
    }
    let many = px.len() > 1 << 18;
    let curve = |sig| {
        let curve = icc::tag(profile, sig).and_then(icc::curve).ok_or_else(broken)?;
        Ok::<_, MediaError>(if many { tabled(curve) } else { curve })
    };
    if space == b"GRAY" {
        let gray = curve(b"kTRC")?;
        let lightness = profile[20..24] == *b"Lab ";
        for p in px.chunks_exact_mut(4) {
            let mut y = gray(f64::from(p[0]));
            if lightness {
                y = if y > 0.08 { ((y + 0.16) / 1.16).powi(3) } else { y / 9.033 };
            }
            p.copy_from_slice(&[y as f32, y as f32, y as f32, 1.0]);
        }
        return Ok(());
    }
    if space != b"RGB " {
        return Err(broken());
    }
    let colorant = |sig| icc::xyz(profile, sig).ok_or_else(broken);
    let (r, g, b) = (colorant(b"rXYZ")?, colorant(b"gXYZ")?, colorant(b"bXYZ")?);
    let to_srgb = inverse(SRGB);
    let m = to_srgb.map(|row| {
        [r, g, b].map(|c| row[0] * c[0] + row[1] * c[1] + row[2] * c[2])
    });
    let curves = [curve(b"rTRC")?, curve(b"gTRC")?, curve(b"bTRC")?];
    for p in px.chunks_exact_mut(4) {
        let v = [0, 1, 2].map(|i| curves[i](f64::from(p[i])));
        for (out, row) in p.iter_mut().zip(m) {
            *out = (row[0] * v[0] + row[1] * v[1] + row[2] * v[2]) as f32;
        }
        p[3] = 1.0;
    }
    Ok(())
}

/// A curve for a whole photo: every 8 and 16-bit value worked out once, any
/// other as it comes.
fn tabled(curve: icc::Curve) -> icc::Curve {
    let step = |n: u32| f64::from(n as f32 / 65535.0);
    let table: Vec<f64> = (0..=65535).map(|n| curve(step(n))).collect();
    Box::new(move |v| {
        let n = (v.clamp(0.0, 1.0) * 65535.0).round() as u32;
        if (v - step(n)).abs() < 1e-7 { table[n as usize] } else { curve(v) }
    })
}

/// Through the profile's tables into ProPhoto RGB, which holds every ink and
/// every scanner's colour, and from there without a clip.
fn tables(profile: &[u8], space: &[u8], colorimetric: bool, px: &mut [f32]) -> Result<()> {
    let failed = |e: moxcms::CmsError| MediaError::Image(format!("the picture's ICC profile: {e}"));
    let source = ColorProfile::new_from_slice(profile).map_err(failed)?;
    let wide = ColorProfile::new_pro_photo_rgb().encode().map_err(failed)?;
    let options = TransformOptions {
        rendering_intent: if colorimetric {
            RenderingIntent::RelativeColorimetric
        } else {
            RenderingIntent::Perceptual
        },
        prefer_fixed_point: false,
        ..TransformOptions::default()
    };
    // Four values a pixel either way: `Rgba` is C, M, Y, K to a CMYK profile.
    let (layout, channels) = if space == b"GRAY" { (Layout::Gray, 1) } else { (Layout::Rgba, 4) };
    let to = ColorProfile::new_from_slice(&wide).map_err(failed)?;
    let transform = source
        .create_transform_f32(layout, &to, Layout::Rgba, options)
        .map_err(failed)?;
    let stored: Vec<f32> = px.chunks_exact(4).flat_map(|p| &p[..channels]).copied().collect();
    transform.transform(&stored, px).map_err(failed)?;
    to_linear_srgb(&wide, px)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every profile of this folder against LittleCMS (`PROFILES`, one
    /// `<name>.icc` beside `<name>.txt`: four stored values and the three
    /// linear sRGB values a line).
    #[test]
    #[ignore = "needs PROFILES, a folder of profiles and reference values"]
    fn profiles_match_their_reference() {
        let dir = std::path::PathBuf::from(std::env::var("PROFILES").unwrap());
        let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
        names.sort();
        for path in names.iter().filter(|p| p.extension().is_some_and(|e| e == "icc")) {
            let text = std::fs::read_to_string(path.with_extension("txt")).unwrap();
            let rows: Vec<Vec<f32>> = text
                .lines()
                .map(|l| l.split(' ').map(|v| v.parse().unwrap()).collect())
                .collect();
            let mut px: Vec<f32> = rows.iter().flat_map(|r| &r[..4]).copied().collect();
            let name = path.file_stem().unwrap().to_string_lossy();
            if let Err(e) = to_linear_srgb(&std::fs::read(path).unwrap(), &mut px) {
                println!("{name}: {e}");
                continue;
            }
            // In steps of an 8-bit display, where a difference is seen.
            let shown = |v: f32| {
                let v = v.clamp(0.0, 1.0);
                255.0 * if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
            };
            let (mut worst, mut sum, mut at) = (0f32, 0f32, 0);
            for (i, (p, r)) in px.chunks_exact(4).zip(&rows).enumerate() {
                for c in 0..3 {
                    let d = (shown(p[c]) - shown(r[4 + c])).abs();
                    sum += d;
                    if d > worst {
                        (worst, at) = (d, i);
                    }
                }
            }
            println!(
                "{name}: worst {worst:.3}, mean {:.4} of 255; at {:?} got {:?}",
                sum / (rows.len() * 3) as f32,
                rows[at],
                &px[at * 4..at * 4 + 3]
            );
        }
    }

    /// Adobe RGB's pure green lies outside sRGB and stays there.
    #[test]
    fn a_matrix_profile_keeps_what_lies_outside_srgb() {
        let adobe = ColorProfile::new_adobe_rgb().encode().unwrap();
        let mut px = [0.0, 1.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.5, 0.5, 0.5, 1.0];
        to_linear_srgb(&adobe, &mut px).unwrap();
        let half = 0.5f32.powf(563.0 / 256.0);
        let want = [-0.3985, 1.0, -0.0429, 1.0, 1.0, 1.0, 1.0, 1.0, half, half, half, 1.0];
        for (got, want) in px.iter().zip(want) {
            assert!((got - want).abs() < 1e-3, "{px:?}");
        }
        // A whole photo goes by a table, to the same values.
        let one = [0.2, 77.0 / 255.0, 1234.0 / 65535.0, 1.0];
        let mut few = one;
        let mut many = one.repeat(1 << 17);
        to_linear_srgb(&adobe, &mut few).unwrap();
        to_linear_srgb(&adobe, &mut many).unwrap();
        for (got, want) in many[many.len() - 4..].iter().zip(few) {
            assert!((got - want).abs() < 1e-6, "{got} {want}");
        }
    }
}
