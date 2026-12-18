//! Premultiplication rules (section 9, "Alpha"; contract 4 invariant 5).
//!
//! Working values are premultiplied. Sources and outputs follow:
//!
//! - straight sources: input transform, then premultiply;
//! - premultiplied sources: used as they are when the input transform is the
//!   identity; otherwise unpremultiplied (guarded below α = 1/4096),
//!   transformed, and re-premultiplied;
//! - "premultiplied with color": the matte color is removed first;
//! - additive pixels (α = 0, RGB > 0) are never unpremultiplied;
//! - outputs: an identity output transform writes premultiplied working
//!   values directly to premultiplied outputs; otherwise unpremultiply,
//!   transform, and write straight or re-premultiplied in the encoded domain.

use pm_protocol::color::{AlphaMode, UNPREMULTIPLY_ALPHA_FLOOR, may_unpremultiply};

/// How a source's samples become premultiplied working values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SourceAlpha {
    /// No alpha: α = 1, color transformed.
    Opaque,
    /// Straight alpha: transform the color, then premultiply.
    TransformThenPremultiply,
    /// Premultiplied with an identity input transform: used as stored.
    AsIs,
    /// Premultiplied with a non-identity input: unpremultiply (guarded),
    /// transform, re-premultiply.
    Unpremultiply,
    /// Premultiplied against a matte color: remove the matte, then as
    /// [`SourceAlpha::Unpremultiply`] (or as is when the input is the identity).
    RemoveMatte { matte: [f64; 3], identity: bool },
}

/// The plan for a source's alpha mode and whether its input transform is
/// the identity (`ColorDescription::input_is_identity`).
pub fn source_plan(mode: AlphaMode, input_is_identity: bool) -> SourceAlpha {
    match mode {
        AlphaMode::Opaque => SourceAlpha::Opaque,
        AlphaMode::Straight => SourceAlpha::TransformThenPremultiply,
        AlphaMode::Premultiplied if input_is_identity => SourceAlpha::AsIs,
        AlphaMode::Premultiplied => SourceAlpha::Unpremultiply,
        AlphaMode::PremultipliedWithColor { matte } => SourceAlpha::RemoveMatte {
            matte,
            identity: input_is_identity,
        },
    }
}

/// The plan as the integer the source shader switches on (`pm-render`).
pub fn shader_code(plan: SourceAlpha) -> u32 {
    match plan {
        SourceAlpha::Opaque => 0,
        SourceAlpha::TransformThenPremultiply => 1,
        SourceAlpha::AsIs => 2,
        SourceAlpha::Unpremultiply => 3,
        SourceAlpha::RemoveMatte { .. } => 4,
    }
}

/// Premultiplies straight RGBA.
pub fn premultiply(rgba: [f64; 4]) -> [f64; 4] {
    [
        rgba[0] * rgba[3],
        rgba[1] * rgba[3],
        rgba[2] * rgba[3],
        rgba[3],
    ]
}

/// Unpremultiplies, guarded: below the floor (and for additive pixels with
/// α = 0) the color is returned unchanged and flagged, so a transform never
/// divides by a near-zero alpha.
pub fn unpremultiply(rgba: [f64; 4]) -> Unpremultiplied {
    if may_unpremultiply(rgba[3]) {
        let a = rgba[3];
        Unpremultiplied::Straight([rgba[0] / a, rgba[1] / a, rgba[2] / a, a])
    } else {
        Unpremultiplied::Kept(rgba)
    }
}

/// The result of [`unpremultiply`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Unpremultiplied {
    /// Straight color and alpha.
    Straight([f64; 4]),
    /// α below [`UNPREMULTIPLY_ALPHA_FLOOR`]: the premultiplied value, to be
    /// passed through a color transform as is (additive pixels stay additive).
    Kept([f64; 4]),
}

/// Applies a per-channel color transform to a premultiplied pixel following
/// the rules above: identity inputs are untouched; otherwise unpremultiply,
/// transform, re-premultiply, keeping pixels below the floor as they are.
pub fn transform_premultiplied(
    rgba: [f64; 4],
    identity: bool,
    transform: impl Fn(f64) -> f64,
) -> [f64; 4] {
    if identity {
        return rgba;
    }
    match unpremultiply(rgba) {
        Unpremultiplied::Straight(s) => {
            premultiply([transform(s[0]), transform(s[1]), transform(s[2]), s[3]])
        }
        Unpremultiplied::Kept(k) => k,
    }
}

/// The unpremultiply floor (1/4096, safe at half float).
pub const FLOOR: f64 = UNPREMULTIPLY_ALPHA_FLOOR;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_follow_section_9() {
        assert_eq!(
            source_plan(AlphaMode::Straight, true),
            SourceAlpha::TransformThenPremultiply
        );
        assert_eq!(
            source_plan(AlphaMode::Premultiplied, true),
            SourceAlpha::AsIs
        );
        assert_eq!(
            source_plan(AlphaMode::Premultiplied, false),
            SourceAlpha::Unpremultiply
        );
        assert_eq!(source_plan(AlphaMode::Opaque, false), SourceAlpha::Opaque);
    }

    #[test]
    fn additive_pixels_are_never_unpremultiplied() {
        let additive = [0.3, 0.2, 0.1, 0.0];
        let out = transform_premultiplied(additive, false, |v| v * 2.0);
        assert_eq!(out, additive);
        let tiny = [0.0001, 0.0, 0.0, 1.0 / 8192.0];
        assert_eq!(transform_premultiplied(tiny, false, |v| v * 2.0), tiny);
        assert!(matches!(
            unpremultiply([0.1, 0.1, 0.1, FLOOR]),
            Unpremultiplied::Straight(_)
        ));
    }
}
