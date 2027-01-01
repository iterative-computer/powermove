//! A still through its own ICC profile into linear sRGB: what is the same
//! whoever converts the colours (ColorSync on the Mac, [`super::profile`]
//! elsewhere). A profile transforms colours, never alpha.

use super::{ImageColor, Rgba, StillImage, pool_rgba, rgba_unit};
use crate::error::{MediaError, Result};
use crate::pool::FramePool;
use pm_protocol::color::{AlphaMode, Transfer, may_unpremultiply};

/// `still` in premultiplied linear light with Rec.709 primaries and no
/// profile, its stored samples read with `alpha`. `convert` takes the
/// profile, the size, and opaque RGBA in the stored encoding, and gives
/// opaque RGBA in extended linear sRGB.
pub(super) fn through(
    still: &StillImage,
    pool: &FramePool,
    alpha: AlphaMode,
    convert: impl FnOnce(&[u8], (usize, usize), Vec<f32>) -> Result<Vec<f32>>,
) -> Result<StillImage> {
    let Some(profile) = still.color.icc.as_ref() else {
        return Err(MediaError::invalid("the still has no ICC profile"));
    };
    let f = &still.frame;
    if f.format.layout != crate::frame::Layout::Rgba {
        return Err(MediaError::unsupported("profile conversion of planar stills"));
    }
    let (w, h) = (f.format.width, f.format.height);
    let stored = rgba_unit(f)?;
    // The color to convert (straight, stored encoding), the alpha to keep,
    // and whether the pixel is premultiplied again after conversion.
    let mut color = Vec::with_capacity(w * h * 4);
    let mut alphas = Vec::with_capacity(w * h);
    let mut kept = Vec::with_capacity(w * h);
    for px in stored.chunks_exact(4) {
        let a = px[3];
        let (rgb, a, premultiply) = match alpha {
            AlphaMode::Opaque => ([px[0], px[1], px[2]], 1.0, false),
            AlphaMode::Straight => ([px[0], px[1], px[2]], a, true),
            AlphaMode::Premultiplied | AlphaMode::PremultipliedWithColor { .. } => {
                let matte = match alpha {
                    AlphaMode::PremultipliedWithColor { matte } => matte.map(|m| m as f32),
                    _ => [0.0; 3],
                };
                let removed = [0, 1, 2].map(|c| px[c] - (1.0 - a) * matte[c]);
                if may_unpremultiply(f64::from(a)) {
                    (removed.map(|v| v / a), a, true)
                } else {
                    (removed, a, false)
                }
            }
        };
        color.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 1.0]);
        alphas.push(a);
        kept.push(!premultiply);
    }
    let mut out = convert(profile, (w, h), color)?;
    // The source was opaque: `out` holds straight linear color.
    for (i, px) in out.chunks_exact_mut(4).enumerate() {
        let a = alphas[i];
        if !kept[i] {
            for v in &mut px[..3] {
                *v *= a;
            }
        }
        px[3] = a;
    }
    let opaque = matches!(alpha, AlphaMode::Opaque);
    let frame = pool_rgba(
        pool,
        w,
        h,
        Rgba::F32(&out),
        !opaque,
        32,
        format!("extended linear sRGB from {}", f.format.label),
    )?;
    Ok(StillImage {
        frame,
        format: still.format,
        backend: still.backend,
        bit_depth: 32,
        float: true,
        color: ImageColor::plain(
            Transfer::Linear,
            if opaque {
                AlphaMode::Opaque
            } else {
                AlphaMode::Premultiplied
            },
        ),
        orientation: still.orientation,
        oriented: still.oriented,
    })
}
