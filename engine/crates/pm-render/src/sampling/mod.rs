//! Sampling and antialiasing (plan section 8, "Sampling and
//! antialiasing"; section 2's antialiasing bar).
//!
//! All raster content uses the same declared kernel and analytic coverage,
//! independently of its authored compatibility level.
//!
//! - **Playback** ([`Sampling::Playback`], frames while playing and scrub
//!   frames): trilinear filtering over a box-filtered mip pyramid, the
//!   level of detail from the exact Jacobian of the mapping.
//! - **Final** ([`Sampling::Final`], paused frames, exports, captures):
//!   Lanczos-3 in the principal axes of the mapping, its support widened by
//!   the minification (`max(1, σ)` per axis, σ the singular values of the
//!   output-to-source Jacobian) and taken from the pyramid level that keeps
//!   at most 4 source texels per kernel unit, with the anti-ringing clamp
//!   to the minimum and maximum of the kernel's central texels, in
//!   premultiplied space.
//! - **Edges.** Each output pixel's coverage is the exact area of the pixel
//!   square inside the layer's quad (the projected quad clipped at the
//!   camera plane), so a quad edge is antialiased analytically instead of
//!   at pixel centers.
//!
//! The draw itself (`shaders/resample.wgsl`, [`gpu`]) covers the quad's
//! pixel bounds and maps each pixel back through the inverse homography,
//! so affine and 2.5D quads take the same path.

use pm_eval::{JsResult, Scope, node};
use pm_model::Node;

pub mod gpu;

/// Which resampler raster content uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Sampling {
    /// Trilinear (mipmapped) during playback.
    Playback,
    /// Lanczos-3 with the anti-ringing clamp: paused frames and exports.
    #[default]
    Final,
}

/// The layer's content is `compat` level 2 or later.
pub fn is_level2(layer: &Node) -> bool {
    let c = node::to_number(node::member(Some(layer), "compat"));
    c >= 2.0
}

/// The largest edge of a continuously rasterized precomp target.
pub const MAX_TARGET: f64 = 16384.0;

/// `x.hypot(y)` as macOS rounds it, on every machine: each platform's own is
/// off in other last bits, and text sent by a Mac is looked up by the exact
/// density it was laid out for.
pub(crate) fn hypot(x: f64, y: f64) -> f64 {
    let (large, small) = if x.abs() >= y.abs() { (x, y) } else { (y, x) };
    small.mul_add(small, large * large).sqrt()
}

/// Output pixels per composition pixel of a level 2 precomp's quad where
/// it is densest, per axis of the quad: the column lengths of its world
/// matrix scaled to output pixels, or for a 2.5D plane the largest over the
/// quad's corners. Capped so the target stays within [`MAX_TARGET`]; a
/// plane with a corner behind the camera keeps the output scale.
#[allow(clippy::too_many_arguments)]
pub fn precomp_density<'d>(
    scope: &mut Scope<'_, 'd>,
    layer: &'d Node,
    time: f64,
    scale: (f64, f64),
    w: f64,
    h: f64,
) -> JsResult<(f64, f64)> {
    let offset = scope.size_anchor_offset(layer, time)?;
    let (ax, ay) = (-offset.x, -offset.y);
    let density = match crate::space25d::projected(scope, layer, time, scale, w, h, ax, ay)? {
        Some(plane) => match crate::space25d::corner_density(&plane) {
            Some((du, dv)) => (du / w.max(1e-9), dv / h.max(1e-9)),
            None => scale,
        },
        None => {
            let m = scope.world_matrix(layer, time)?;
            (
                hypot(m[0] * scale.0, m[1] * scale.1),
                hypot(m[2] * scale.0, m[3] * scale.1),
            )
        }
    };
    let cap = |d: f64, size: f64| {
        if d.is_finite() {
            d.min(MAX_TARGET / size.max(1.0))
        } else {
            0.0
        }
    };
    Ok((cap(density.0, w), cap(density.1, h)))
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn hypot_is_the_macs() {
        let mut bits = 1u64;
        let mut number = || {
            bits ^= bits << 13;
            bits ^= bits >> 7;
            bits ^= bits << 17;
            // Any sign and fraction, from 2^-40 to 2^40.
            f64::from_bits((bits & !(0x7ff << 52)) | ((983 + (bits >> 53) % 81) << 52))
        };
        for _ in 0..1_000_000 {
            let (x, y) = (number(), number());
            assert_eq!(super::hypot(x, y).to_bits(), x.hypot(y).to_bits(), "{x} {y}");
        }
        for (x, y) in [(0., 0.), (1., 0.), (0., -2.), (f64::INFINITY, 1.)] {
            assert_eq!(super::hypot(x, y), x.hypot(y));
        }
        assert!(super::hypot(3., f64::NAN).is_nan());
    }
}
