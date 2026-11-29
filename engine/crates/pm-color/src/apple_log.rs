//! Apple Log to Rec.709: the default look of an Apple Log source (an
//! iPhone's log video, Interpret Footage › Apple Log) in an SDR project.
//!
//! Apple publishes its Apple Log to Rec.709 conversion only as a 3D LUT
//! (AppleLogToRec709 v1.0, Apple Developer Downloads, "Apple Log profile").
//! This is an analytic model measured against it, carrying none of its data:
//!
//! 1. The scene linear light the Apple Log curve decodes (`camera_log`),
//!    in Rec.709 primaries (the source pass converts from BT.2020).
//! 2. A norm between luminance and the largest component
//!    ([`NORM_LUMINANCE`] of luminance) goes through a rational tone curve
//!    fitted to the LUT's neutral axis, which reaches white at the top of the
//!    Apple Log range (scene 12). Every component is scaled by the same
//!    factor, so hue and saturation are kept as the LUT keeps them.
//! 3. OKLab chroma gains [`SATURATION`], as the LUT's colours do; what falls
//!    outside Rec.709 is clipped per component, as the LUT does.
//!
//! Against the LUT (tetrahedral, 65³) on a ColorChecker shot at 0 to +3
//! stops: CIEDE2000 1.82 at most at normal exposure, 2.7 at +3 stops; on
//! 6,000 random scene colours, 0.86 mean, 1.84 at the 95th percentile.
//!
//! [`look`] is the f64 reference; [`wgsl`] defines `pm_apple_log_sdr`.

use crate::perceptual::{oklab, oklab_inverse};

/// The rational curve x (a x + b) / (x (c x + d) + e) on scene light.
const A: f64 = 2.245_923;
const B: f64 = 0.222_141;
const C: f64 = 2.440_281;
const D: f64 = 0.684_624;
const E: f64 = 0.183_231;
/// The top of the Apple Log range in scene light (code 1.0), which reaches
/// white, and where the rise to it starts.
pub const SCENE_MAX: f64 = 12.0;
const RISE_FROM: f64 = 4.0;
/// The norm's share of luminance (the rest is the largest component).
pub const NORM_LUMINANCE: f64 = 0.55;
/// The OKLab chroma gain.
pub const SATURATION: f64 = 1.07;

fn bt709_oetf(l: f64) -> f64 {
    if l < 0.018 {
        4.5 * l
    } else {
        1.099 * l.powf(0.45) - 0.099
    }
}

fn bt709_inverse_oetf(v: f64) -> f64 {
    if v < 0.081 {
        v / 4.5
    } else {
        ((v + 0.099) / 1.099).powf(1.0 / 0.45)
    }
}

fn rational(x: f64) -> f64 {
    let x = x.max(0.0);
    x * (A * x + B) / (x * (C * x + D) + E)
}

/// The neutral tone curve: scene light to a Rec.709 code value.
pub fn curve(x: f64) -> f64 {
    let top = bt709_oetf(rational(SCENE_MAX).min(1.0));
    let u = ((x - RISE_FROM) / (SCENE_MAX - RISE_FROM)).clamp(0.0, 1.0);
    (bt709_oetf(rational(x).min(1.0)) + (1.0 - top) * u * u).min(1.0)
}

/// Scene linear light in Rec.709 primaries (Apple Log decoded, any range)
/// to Rec.709 code values (BT.709 OETF, 0..1), as Apple's LUT gives them.
pub fn look(c: [f64; 3]) -> [f64; 3] {
    let y = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let n = (NORM_LUMINANCE * y + (1.0 - NORM_LUMINANCE) * c[0].max(c[1]).max(c[2])).max(1e-9);
    let k = bt709_inverse_oetf(curve(n)) / n;
    let lab = oklab(c.map(|v| v * k));
    oklab_inverse([lab[0], lab[1] * SATURATION, lab[2] * SATURATION])
        .map(|v| bt709_oetf(v.clamp(0.0, 1.0)))
}

/// WGSL defining `pm_apple_log_sdr(c: vec3<f32>) -> vec3<f32>`: [`look`]
/// on scene linear Rec.709, returning the code values. Needs
/// `perceptual::wgsl()` (OKLab).
pub fn wgsl() -> String {
    let f = |v: f64| format!("{v:.9e}");
    format!(
        r#"
fn pm_al_oetf(l: vec3<f32>) -> vec3<f32> {{
    return select(1.099 * pow(max(l, vec3<f32>(0.0)), vec3<f32>(0.45)) - 0.099, 4.5 * l, l < vec3<f32>(0.018));
}}

fn pm_al_rational(x: f32) -> f32 {{
    let v = max(x, 0.0);
    return v * ({a} * v + {b}) / (v * ({c} * v + {d}) + {e});
}}

fn pm_apple_log_curve(x: f32) -> f32 {{
    let top = pm_al_oetf(vec3<f32>(min(pm_al_rational({xmax}), 1.0))).x;
    let u = clamp((x - {rise}) / ({xmax} - {rise}), 0.0, 1.0);
    return min(pm_al_oetf(vec3<f32>(min(pm_al_rational(x), 1.0))).x + (1.0 - top) * u * u, 1.0);
}}

fn pm_apple_log_sdr(c: vec3<f32>) -> vec3<f32> {{
    let y = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    let n = max({w} * y + (1.0 - {w}) * max(c.r, max(c.g, c.b)), 1e-9);
    let v = pm_apple_log_curve(n);
    let lin = select(pow((v + 0.099) / 1.099, 1.0 / 0.45), v / 4.5, v < 0.081);
    let lab = pm_oklab(c * (lin / n));
    let out = pm_oklab_inverse(vec3<f32>(lab.x, lab.yz * {sat}));
    return pm_al_oetf(clamp(out, vec3<f32>(0.0), vec3<f32>(1.0)));
}}
"#,
        a = f(A),
        b = f(B),
        c = f(C),
        d = f(D),
        e = f(E),
        xmax = f(SCENE_MAX),
        rise = f(RISE_FROM),
        w = f(NORM_LUMINANCE),
        sat = f(SATURATION),
    )
}

/// GLSL ES 3.0 defining `vec3 pm_apple_log_sdr(vec3 c)`, the WGSL's
/// [`look`] for the Color Space Transform effect. Needs
/// `perceptual::glsl()` (OKLab).
pub fn glsl() -> String {
    let f = |v: f64| format!("{v:.9e}");
    format!(
        r#"vec3 pm_al_oetf(vec3 l){{return mix(1.099*pow(max(l,0.),vec3(.45))-.099,4.5*l,lessThan(l,vec3(.018)));}}
float pm_al_rational(float x){{float v=max(x,0.);return v*({a}*v+{b})/(v*({c}*v+{d})+{e});}}
float pm_apple_log_curve(float x){{
 float top=pm_al_oetf(vec3(min(pm_al_rational({xmax}),1.))).x;
 float u=clamp((x-{rise})/({xmax}-{rise}),0.,1.);
 return min(pm_al_oetf(vec3(min(pm_al_rational(x),1.))).x+(1.-top)*u*u,1.);}}
vec3 pm_apple_log_sdr(vec3 c){{
 float y=dot(c,vec3(.2126,.7152,.0722));
 float n=max({w}*y+(1.-{w})*max(c.r,max(c.g,c.b)),1e-9);
 float v=pm_apple_log_curve(n);
 float lin=v<.081?v/4.5:pow((v+.099)/1.099,1./.45);
 vec3 lab=pm_oklab(c*(lin/n));
 vec3 o=pm_oklab_inverse(vec3(lab.x,lab.yz*{sat}));
 return pm_al_oetf(clamp(o,0.,1.));}}
"#,
        a = f(A),
        b = f(B),
        c = f(C),
        d = f(D),
        e = f(E),
        xmax = f(SCENE_MAX),
        rise = f(RISE_FROM),
        w = f(NORM_LUMINANCE),
        sat = f(SATURATION),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_protocol::color::Transfer;

    /// The neutral axis as Apple's LUT renders it (measured from
    /// AppleLogToRec709 v1.0 at whole stops around 18 % grey), within 0.008
    /// of a code value up to +4 stops, and white at the top of the range.
    #[test]
    fn neutral_axis_follows_apples_curve() {
        let apple = [
            (-3, 0.1307),
            (-2, 0.2249),
            (-1, 0.3599),
            (0, 0.5342),
            (1, 0.7013),
            (2, 0.8284),
            (3, 0.8940),
            (4, 0.9264),
        ];
        for (stops, want) in apple {
            let x = 0.18 * 2f64.powi(stops);
            let got = look([x; 3])[1];
            assert!((got - want).abs() < 0.008, "{stops:+}: {got} {want}");
        }
        let top = crate::camera_log::decode(Transfer::AppleLog, 1.0).unwrap();
        assert!(look([top; 3]).iter().all(|&v| v > 0.999));
        let mut last = -1.0;
        for i in 0..=1200 {
            let v = curve(f64::from(i) / 100.0);
            assert!(v >= last, "{i}");
            last = v;
        }
    }

    /// A ColorChecker colour keeps its hue and gains a little chroma, as the
    /// LUT's does (light skin at 0 stops: Apple 214, 156, 130).
    #[test]
    fn skin_renders_as_apples_lut_does() {
        let got = look([0.545, 0.302, 0.223]).map(|v| (v * 255.0).round());
        for (g, w) in got.iter().zip([214.0, 156.0, 130.0]) {
            assert!((g - w).abs() <= 4.0, "{got:?}");
        }
    }
}
