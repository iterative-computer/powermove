//! Perceptual HDR to SDR, the default tone mapping for an HDR source in an
//! SDR project and for an HDR project's SDR delivery (owner decision HDR-2,
//! 2026-11-28, replacing HDR-1's BT.2390 per channel).
//!
//! On linear Rec.709-primaries light relative to SDR white (cd/m² / 203,
//! BT.2408), in two steps:
//!
//! 1. Luminance: identity up to [`KNEE`] of SDR white, then a shoulder in the
//!    PQ domain with slope 1 at the knee that reaches SDR white exactly at
//!    the content's peak. Every component is scaled by the same factor, so
//!    chromaticity (hue and saturation) is kept and in-gamut diffuse colours
//!    come out unchanged.
//!    Colour fades as light is compressed: OKLab chroma is scaled by
//!    (compressed / original luminance)^[`DESATURATION`] at constant hue,
//!    keeping the shoulder's luminance, so a 1,000 cd/m² sun or a 10,000
//!    cd/m² test bar goes to white as the references do instead of staying a
//!    yellow disc or settling on grey.
//! 2. Gamut: what still does not fit Rec.709 (a BT.2020 colour, or a colour
//!    too bright for its saturation) moves toward an adaptive grey point
//!    (Ottosson's L0: a nearly neutral colour keeps its lightness, a strongly
//!    coloured one moves toward mid lightness, so very bright colours go
//!    toward white while saturated ones keep their colour). Its distance `r`
//!    to the Rec.709 cube is measured in linear light along the straight line
//!    from that grey, exactly (the cube is convex, so `r` is continuous), and
//!    compressed: identity below [`THRESHOLD`], then a power curve with slope
//!    1 that approaches the boundary and never reaches it, so nothing clips
//!    and distinct colours stay distinct. Far outside (`r` ≥
//!    [`BLEND_END`]) the colour moves along its OKLab constant-hue ray to the
//!    point with the compressed distance; up to the boundary it moves along
//!    the straight line (constant CIE xy hue), because next to the Rec.709
//!    blue primary no constant-OKLab-hue path toward grey stays inside the
//!    cube; in between the two blend smoothly. Both lie inside, so the result
//!    does.
//!
//! Scene-referred light (a camera or ACES log, 0.18 mid grey) is first
//! taken to display light by the SDR system OOTF ([`scene_to_display`]):
//! the BT.709 OETF gives the Rec.709 signal a camera's Rec.709 output,
//! Resolve's forward OOTF and the makers' LUTs write, and the engine shows
//! that signal as it shows every Rec.709 code (the working display curve;
//! SDR files are retagged, never re-encoded). It puts 18 % scene grey at
//! code 0.409 (104 of 255; on a BT.1886 display 11.7 % light) instead of
//! 0.18 light (code 118), and is applied to luminance, so chromaticity
//! stays the shoulder's. [`map_scene`] is that and [`map`]; display light
//! (PQ, HLG after BT.2100's own OOTF) takes [`map`] alone.
//!
//! [`map`] is the f64 reference; [`wgsl`] defines `pm_perceptual_sdr` and
//! `pm_perceptual_scene_sdr`, the same steps in f32.

use crate::tonemap::{SDR_WHITE, pq_eotf, pq_inverse_eotf};

/// The shoulder starts at 80 % of SDR white (162 cd/m²).
pub const KNEE: f64 = 0.8;
/// Colours closer to the grey point than 90 % of the boundary are untouched.
pub const THRESHOLD: f64 = 0.9;
/// The compression curve's power.
pub const POWER: f64 = 1.2;
/// How strongly a coloured value is pulled toward mid lightness (Ottosson's
/// adaptive L0 α).
pub const ALPHA: f64 = 2.0;
/// How quickly compressed highlights lose colour.
pub const DESATURATION: f64 = 1.5;
/// Where the gamut move turns from the straight line to the OKLab ray.
pub const BLEND_START: f64 = 1.0;
pub const BLEND_END: f64 = 1.5;
/// OKLab chroma below which a colour is neutral (above f32 round-off).
const NEUTRAL: f64 = 1e-5;
/// Bisection steps of the search along the OKLab ray: 24 resolves it to
/// 6e-8, f32's own precision, so the GPU's f32 and this f64 reference take
/// the same steps and agree near black (20 left 1e-6, two thirds of a
/// 10-bit code on a gamma 2.4 output's sub-blacks).
pub const BISECTIONS: u32 = 24;

/// Rec.709 luminance.
const Y709: [f64; 3] = [0.2126, 0.7152, 0.0722];

/// Linear Rec.709 to LMS and LMS′ to OKLab (Ottosson, 2020).
const M1: [[f64; 3]; 3] = [
    [0.412_221_470_8, 0.536_332_536_3, 0.051_445_992_9],
    [0.211_903_498_2, 0.680_699_545_1, 0.107_396_956_6],
    [0.088_302_461_9, 0.281_718_837_6, 0.629_978_700_5],
];
const M2: [[f64; 3]; 3] = [
    [0.210_454_255_3, 0.793_617_785_0, -0.004_072_046_8],
    [1.977_998_495_1, -2.428_592_205_0, 0.450_593_709_9],
    [0.025_904_037_1, 0.782_771_766_2, -0.808_675_766_0],
];
const M2_INV: [[f64; 3]; 3] = [
    [1.0, 0.396_337_777_4, 0.215_803_757_3],
    [1.0, -0.105_561_345_8, -0.063_854_172_8],
    [1.0, -0.089_484_177_5, -1.291_485_548_0],
];
const M1_INV: [[f64; 3]; 3] = [
    [4.076_741_662_1, -3.307_711_591_3, 0.230_969_929_2],
    [-1.268_438_004_6, 2.609_757_401_1, -0.341_319_396_5],
    [-0.004_196_086_3, -0.703_418_614_7, 1.707_614_701_0],
];

fn mul(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2])
}

/// Linear Rec.709 to OKLab (any range: the cube root keeps the sign).
pub fn oklab(c: [f64; 3]) -> [f64; 3] {
    mul(&M2, mul(&M1, c).map(f64::cbrt))
}

/// OKLab to linear Rec.709.
pub fn oklab_inverse(lab: [f64; 3]) -> [f64; 3] {
    mul(&M1_INV, mul(&M2_INV, lab).map(|v| v * v * v))
}

/// The SDR system OOTF on relative luminance: the BT.709 OETF's code, as
/// display light through the working display curve (the engine's reading
/// of a Rec.709 code). Scene 1.0 stays 1.0; above it both curves continue,
/// so highlights stay ordered for the shoulder.
pub fn system_ootf(y: f64) -> f64 {
    if y <= 0.0 {
        return y;
    }
    crate::transfer::display_decode(crate::transfer::bt709_oetf(y))
}

/// Scene light (linear Rec.709, 0.18 mid grey) to SDR display light:
/// [`system_ootf`] on Rec.709 luminance, every component scaled alike.
pub fn scene_to_display(c: [f64; 3]) -> [f64; 3] {
    let y = Y709[0] * c[0] + Y709[1] * c[1] + Y709[2] * c[2];
    if y <= 0.0 {
        return c;
    }
    let k = system_ootf(y) / y;
    c.map(|v| v * k)
}

/// The display peak of scene light whose peak is `scene_peak` cd/m² (its
/// relative light × 203), capped at PQ's 10,000 cd/m².
pub fn display_peak(scene_peak: f64) -> f64 {
    (system_ootf(scene_peak / SDR_WHITE) * SDR_WHITE).min(10000.0)
}

/// Scene light (linear Rec.709 relative to SDR white, 0.18 mid grey) whose
/// peak is `scene_peak` cd/m² to SDR linear Rec.709: [`scene_to_display`],
/// then [`map`] from [`display_peak`].
pub fn map_scene(c: [f64; 3], scene_peak: f64) -> [f64; 3] {
    map(scene_to_display(c), display_peak(scene_peak))
}

/// The luminance curve: relative luminance `x` (1 = SDR white) of content
/// whose peak is `peak` (in units of SDR white) to SDR.
pub fn shoulder(x: f64, peak: f64) -> f64 {
    if peak <= 1.0 {
        return x.min(1.0);
    }
    if x <= KNEE {
        return x;
    }
    let enc = |v: f64| pq_inverse_eotf(v * SDR_WHITE);
    let (ek, ep, e1) = (enc(KNEE), enc(peak), enc(1.0));
    let s = (ep - ek) / (e1 - ek);
    let t = ((enc(x) - ek) / (ep - ek)).clamp(0.0, 1.0);
    pq_eotf(ek + (e1 - ek) * s * t / (1.0 + (s - 1.0) * t)) / SDR_WHITE
}

/// The distance of `c` from grey `g0` relative to the Rec.709 cube along
/// the straight line between them (1 on the boundary, below 1 inside): the
/// inverse of the largest `s` with `g0 + s (c - g0)` inside.
fn distance(g0: f64, c: [f64; 3]) -> f64 {
    c.iter().fold(0.0, |r: f64, &v| {
        let d = v - g0;
        if d > 1e-12 {
            r.max(d / (1.0 - g0).max(1e-9))
        } else if d < -1e-12 {
            r.max(-d / g0.max(1e-9))
        } else {
            r
        }
    })
}

/// The compression of a distance `r` relative to the boundary.
pub fn compress(r: f64) -> f64 {
    if r <= THRESHOLD {
        return r;
    }
    let x = (r - THRESHOLD) / (1.0 - THRESHOLD);
    THRESHOLD + (1.0 - THRESHOLD) * x / (1.0 + x.powf(POWER)).powf(1.0 / POWER)
}

/// Ottosson's adaptive grey point: L for a neutral, toward 0.5 with chroma.
fn grey_point(l: f64, chroma: f64) -> f64 {
    let ld = l - 0.5;
    let e1 = 0.5 + ld.abs() + ALPHA * chroma;
    0.5 * (1.0 + ld.signum() * (e1 - (e1 * e1 - 2.0 * ld.abs()).max(0.0).sqrt()))
}

/// Linear Rec.709 light relative to SDR white (any range) of content whose
/// peak is `peak` cd/m², to SDR linear Rec.709 in 0..1.
pub fn map(c: [f64; 3], peak: f64) -> [f64; 3] {
    let y = Y709[0] * c[0] + Y709[1] * c[1] + Y709[2] * c[2];
    if y <= 0.0 {
        return [0.0; 3];
    }
    let k = shoulder(y, peak / SDR_WHITE) / y;
    let mut c1 = c.map(|v| v * k);
    let mut lab = oklab(c1);
    if lab[1].hypot(lab[2]) < NEUTRAL {
        return c1.map(|v| v.clamp(0.0, 1.0));
    }
    if k < 1.0 {
        let g = k.powf(DESATURATION);
        let faded = oklab_inverse([lab[0], lab[1] * g, lab[2] * g]);
        // Keep the shoulder's luminance, so a fully faded highlight is white.
        let yf = Y709[0] * faded[0] + Y709[1] * faded[1] + Y709[2] * faded[2];
        let s = if yf > 1e-12 { k * y / yf } else { 1.0 };
        c1 = faded.map(|v| v * s);
        lab = oklab(c1);
    }
    let chroma = lab[1].hypot(lab[2]);
    let l0 = grey_point(lab[0], chroma);
    let g0 = l0.clamp(0.0, 1.0).powi(3);
    let r = distance(g0, c1);
    if r <= THRESHOLD {
        return c1.map(|v| v.clamp(0.0, 1.0));
    }
    let target = compress(r);
    // Along the straight line.
    let line = c1.map(|v| g0 + target / r * (v - g0));
    // Along the OKLab ray, the point at the compressed distance.
    let at = |x: f64| oklab_inverse([l0 + x * (lab[0] - l0), x * lab[1], x * lab[2]]);
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..BISECTIONS {
        let mid = (lo + hi) / 2.0;
        if distance(g0, at(mid)) <= target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let ray = at(lo);
    let u = ((r - BLEND_START) / (BLEND_END - BLEND_START)).clamp(0.0, 1.0);
    let w = u * u * (3.0 - 2.0 * u);
    std::array::from_fn(|i| (line[i] + w * (ray[i] - line[i])).clamp(0.0, 1.0))
}

/// WGSL defining `pm_perceptual_sdr(c: vec3<f32>, peak: f32) -> vec3<f32>`,
/// [`map`] in f32. Needs `tonemap::wgsl()` before it.
pub fn wgsl() -> String {
    let m = |m: [[f64; 3]; 3]| {
        // WGSL matrices are column-major.
        (0..3)
            .map(|j| format!("vec3<f32>({:e}, {:e}, {:e})", m[0][j], m[1][j], m[2][j]))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        r#"
fn pm_ok_cbrt(v: vec3<f32>) -> vec3<f32> {{
    return sign(v) * pow(abs(v), vec3<f32>(1.0 / 3.0));
}}

fn pm_oklab(c: vec3<f32>) -> vec3<f32> {{
    return mat3x3<f32>({m2}) * pm_ok_cbrt(mat3x3<f32>({m1}) * c);
}}

fn pm_oklab_inverse(lab: vec3<f32>) -> vec3<f32> {{
    let l = mat3x3<f32>({m2i}) * lab;
    return mat3x3<f32>({m1i}) * (l * l * l);
}}

fn pm_perceptual_shoulder(x: f32, peak: f32) -> f32 {{
    if (peak <= 1.0) {{ return min(x, 1.0); }}
    if (x <= {knee}) {{ return x; }}
    let e = pm_pq_inverse_eotf(vec3<f32>({knee}, peak, 1.0) * {white});
    let ek = e.x;
    let ep = e.y;
    let e1 = e.z;
    let s = (ep - ek) / (e1 - ek);
    let t = clamp((pm_pq_inverse_eotf(vec3<f32>(x * {white})).x - ek) / (ep - ek), 0.0, 1.0);
    return pm_pq_eotf(vec3<f32>(ek + (e1 - ek) * s * t / (1.0 + (s - 1.0) * t))).x / {white};
}}

fn pm_perceptual_distance(g0: f32, c: vec3<f32>) -> f32 {{
    let d = c - vec3<f32>(g0);
    let up = select(vec3<f32>(0.0), d / max(1.0 - g0, 1e-9), d > vec3<f32>(1e-12));
    let dn = select(vec3<f32>(0.0), -d / max(g0, 1e-9), d < vec3<f32>(-1e-12));
    let m = max(up, dn);
    return max(m.x, max(m.y, m.z));
}}

fn pm_perceptual_sdr(c: vec3<f32>, peak: f32) -> vec3<f32> {{
    let y = dot(c, vec3<f32>({y0}, {y1}, {y2}));
    if (!(y > 0.0)) {{ return vec3<f32>(0.0); }}
    let k = pm_perceptual_shoulder(y, peak / {white}) / y;
    var c1 = c * k;
    var lab = pm_oklab(c1);
    if (length(lab.yz) < {neutral}) {{ return clamp(c1, vec3<f32>(0.0), vec3<f32>(1.0)); }}
    if (k < 1.0) {{
        let faded = pm_oklab_inverse(vec3<f32>(lab.x, lab.yz * pow(k, {desaturation})));
        let yf = dot(faded, vec3<f32>({y0}, {y1}, {y2}));
        c1 = faded * select(1.0, k * y / yf, yf > 1e-12);
        lab = pm_oklab(c1);
    }}
    let chroma = length(lab.yz);
    let ld = lab.x - 0.5;
    let e = 0.5 + abs(ld) + {alpha} * chroma;
    let l0 = 0.5 * (1.0 + sign(ld) * (e - sqrt(max(e * e - 2.0 * abs(ld), 0.0))));
    let g0 = pow(clamp(l0, 0.0, 1.0), 3.0);
    let r = pm_perceptual_distance(g0, c1);
    if (r <= {threshold}) {{ return clamp(c1, vec3<f32>(0.0), vec3<f32>(1.0)); }}
    let x = (r - {threshold}) / (1.0 - {threshold});
    let goal = {threshold} + (1.0 - {threshold}) * x / pow(1.0 + pow(x, {power}), 1.0 / {power});
    let line = vec3<f32>(g0) + goal / r * (c1 - vec3<f32>(g0));
    let d = vec3<f32>(lab.x - l0, lab.yz);
    var lo = 0.0;
    var hi = 1.0;
    for (var i = 0u; i < {bisections}u; i++) {{
        let mid = (lo + hi) / 2.0;
        if (pm_perceptual_distance(g0, pm_oklab_inverse(vec3<f32>(l0, 0.0, 0.0) + mid * d)) <= goal) {{ lo = mid; }} else {{ hi = mid; }}
    }}
    let ray = pm_oklab_inverse(vec3<f32>(l0, 0.0, 0.0) + lo * d);
    let w = smoothstep({blend0}, {blend1}, r);
    return clamp(mix(line, ray, w), vec3<f32>(0.0), vec3<f32>(1.0));
}}

// Scene light to SDR: the system OOTF (the BT.709 OETF's code as display
// light) on luminance, then pm_perceptual_sdr from the scene peak's display
// peak.
fn pm_system_ootf(y: f32) -> f32 {{
    if (!(y > 0.0)) {{ return y; }}
    let e = select(1.099 * pow(y, 0.45) - 0.099, 4.5 * y, y < 0.018);
    return select(pow((e + 0.055) / 1.055, 2.4), e / 12.92, e <= 0.04045);
}}

fn pm_perceptual_scene_sdr(c: vec3<f32>, peak: f32) -> vec3<f32> {{
    let y = dot(c, vec3<f32>({y0}, {y1}, {y2}));
    let d = select(c, c * (pm_system_ootf(y) / y), y > 0.0);
    return pm_perceptual_sdr(d, min(pm_system_ootf(peak / {white}) * {white}, 10000.0));
}}
"#,
        m1 = m(M1),
        m2 = m(M2),
        m1i = m(M1_INV),
        m2i = m(M2_INV),
        knee = f(KNEE),
        white = f(SDR_WHITE),
        y0 = f(Y709[0]),
        y1 = f(Y709[1]),
        y2 = f(Y709[2]),
        alpha = f(ALPHA),
        threshold = f(THRESHOLD),
        power = f(POWER),
        desaturation = f(DESATURATION),
        bisections = BISECTIONS,
        neutral = f(NEUTRAL),
        blend0 = f(BLEND_START),
        blend1 = f(BLEND_END),
    )
}

/// GLSL ES 3.0 defining `vec3 pm_perceptual_sdr(vec3 c, float peak)` and
/// the OKLab helpers, [`map`] in f32 for the Color Space Transform effect:
/// the WGSL's steps with the same constants (pm-render's grade tests hold
/// the effect to [`map`]).
pub fn glsl() -> String {
    let m = |m: [[f64; 3]; 3]| {
        // GLSL matrices are column-major.
        format!(
            "mat3({})",
            (0..3)
                .flat_map(|j| (0..3).map(move |i| format!("{:e}", m[i][j])))
                .collect::<Vec<_>>()
                .join(",")
        )
    };
    format!(
        r#"vec3 pm_ok_cbrt(vec3 v){{return sign(v)*pow(abs(v),vec3(1./3.));}}
vec3 pm_oklab(vec3 c){{return {m2}*pm_ok_cbrt({m1}*c);}}
vec3 pm_oklab_inverse(vec3 lab){{vec3 l={m2i}*lab;return {m1i}*(l*l*l);}}
float pm_pq(float e){{float p=pow(max(e,0.),1./78.84375);return 10000.*pow(max(p-.8359375,0.)/(18.8515625-18.6875*p),1./.1593017578125);}}
float pm_pq_inv(float n){{float y=pow(max(n/10000.,0.),.1593017578125);return pow((.8359375+18.8515625*y)/(1.+18.6875*y),78.84375);}}
float pm_perceptual_shoulder(float x,float peak){{
 if(peak<=1.)return min(x,1.);
 if(x<={knee})return x;
 float ek=pm_pq_inv({knee}*{white}),ep=pm_pq_inv(peak*{white}),e1=pm_pq_inv({white});
 float s=(ep-ek)/(e1-ek);
 float t=clamp((pm_pq_inv(x*{white})-ek)/(ep-ek),0.,1.);
 return pm_pq(ek+(e1-ek)*s*t/(1.+(s-1.)*t))/{white};}}
float pm_perceptual_distance(float g0,vec3 c){{
 vec3 d=c-vec3(g0);
 vec3 up=mix(vec3(0.),d/max(1.-g0,1e-9),greaterThan(d,vec3(1e-12)));
 vec3 dn=mix(vec3(0.),-d/max(g0,1e-9),lessThan(d,vec3(-1e-12)));
 vec3 m=max(up,dn);
 return max(m.x,max(m.y,m.z));}}
vec3 pm_perceptual_sdr(vec3 c,float peak){{
 vec3 yw=vec3({y0},{y1},{y2});
 float y=dot(c,yw);
 if(!(y>0.))return vec3(0.);
 float k=pm_perceptual_shoulder(y,peak/{white})/y;
 vec3 c1=c*k;
 vec3 lab=pm_oklab(c1);
 if(length(lab.yz)<{neutral})return clamp(c1,0.,1.);
 if(k<1.){{
  vec3 faded=pm_oklab_inverse(vec3(lab.x,lab.yz*pow(k,{desaturation})));
  float yf=dot(faded,yw);
  c1=faded*(yf>1e-12?k*y/yf:1.);
  lab=pm_oklab(c1);
 }}
 float chroma=length(lab.yz);
 float ld=lab.x-.5;
 float e=.5+abs(ld)+{alpha}*chroma;
 float l0=.5*(1.+sign(ld)*(e-sqrt(max(e*e-2.*abs(ld),0.))));
 float g0=pow(clamp(l0,0.,1.),3.);
 float r=pm_perceptual_distance(g0,c1);
 if(r<={threshold})return clamp(c1,0.,1.);
 float x=(r-{threshold})/(1.-{threshold});
 float goal={threshold}+(1.-{threshold})*x/pow(1.+pow(x,{power}),1./{power});
 vec3 line=vec3(g0)+goal/r*(c1-vec3(g0));
 vec3 d=vec3(lab.x-l0,lab.yz);
 float lo=0.,hi=1.;
 for(int i=0;i<{bisections};i++){{float mid=(lo+hi)/2.;if(pm_perceptual_distance(g0,pm_oklab_inverse(vec3(l0,0.,0.)+mid*d))<=goal)lo=mid;else hi=mid;}}
 vec3 ray=pm_oklab_inverse(vec3(l0,0.,0.)+lo*d);
 return clamp(mix(line,ray,smoothstep({blend0},{blend1},r)),0.,1.);}}
float pm_system_ootf(float y){{if(!(y>0.))return y;float e=y<.018?4.5*y:1.099*pow(y,.45)-.099;return e<=.04045?e/12.92:pow((e+.055)/1.055,2.4);}}
vec3 pm_perceptual_scene_sdr(vec3 c,float peak){{
 float y=dot(c,vec3({y0},{y1},{y2}));
 vec3 d=y>0.?c*(pm_system_ootf(y)/y):c;
 return pm_perceptual_sdr(d,min(pm_system_ootf(peak/{white})*{white},10000.));}}
"#,
        m1 = m(M1),
        m2 = m(M2),
        m1i = m(M1_INV),
        m2i = m(M2_INV),
        knee = f(KNEE),
        white = f(SDR_WHITE),
        y0 = f(Y709[0]),
        y1 = f(Y709[1]),
        y2 = f(Y709[2]),
        alpha = f(ALPHA),
        threshold = f(THRESHOLD),
        power = f(POWER),
        desaturation = f(DESATURATION),
        bisections = BISECTIONS,
        neutral = f(NEUTRAL),
        blend0 = f(BLEND_START),
        blend1 = f(BLEND_END),
    )
}

fn f(v: f64) -> String {
    format!("{v:.9e}")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::primaries::{apply, conversion};
    use crate::tonemap::{HLG_PEAK, HdrSignal, to_working_light};
    use pm_protocol::color::Primaries;

    fn srgb_decode(v: f64) -> f64 {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }

    /// CIELAB (D65, white 1.0) of linear Rec.709.
    pub(crate) fn lab(c: [f64; 3]) -> [f64; 3] {
        let xyz = mul(
            &[
                [0.4124, 0.3576, 0.1805],
                [0.2126, 0.7152, 0.0722],
                [0.0193, 0.1192, 0.9505],
            ],
            c,
        );
        let w = [0.9505, 1.0, 1.089];
        let f = |t: f64| {
            if t > (6.0f64 / 29.0).powi(3) {
                t.cbrt()
            } else {
                t / (3.0 * (6.0f64 / 29.0).powi(2)) + 4.0 / 29.0
            }
        };
        let [fx, fy, fz] = [f(xyz[0] / w[0]), f(xyz[1] / w[1]), f(xyz[2] / w[2])];
        [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
    }

    /// CIEDE2000 (Sharma, Wu and Dalal's formulation).
    pub(crate) fn de2000(p: [f64; 3], q: [f64; 3]) -> f64 {
        let (l1, a1, b1, l2, a2, b2) = (p[0], p[1], p[2], q[0], q[1], q[2]);
        let cb = (a1.hypot(b1) + a2.hypot(b2)) / 2.0;
        let g = 0.5 * (1.0 - (cb.powi(7) / (cb.powi(7) + 25f64.powi(7))).sqrt());
        let (a1, a2) = ((1.0 + g) * a1, (1.0 + g) * a2);
        let (c1, c2) = (a1.hypot(b1), a2.hypot(b2));
        let hp = |b: f64, a: f64| b.atan2(a).to_degrees().rem_euclid(360.0);
        let (h1, h2) = (hp(b1, a1), hp(b2, a2));
        let mut dh = h2 - h1;
        if c1 * c2 == 0.0 {
            dh = 0.0;
        } else if dh > 180.0 {
            dh -= 360.0;
        } else if dh < -180.0 {
            dh += 360.0;
        }
        let d_h = 2.0 * (c1 * c2).sqrt() * (dh.to_radians() / 2.0).sin();
        let lb = (l1 + l2) / 2.0;
        let cbp = (c1 + c2) / 2.0;
        let hb = if c1 * c2 == 0.0 {
            h1 + h2
        } else if (h1 - h2).abs() <= 180.0 {
            (h1 + h2) / 2.0
        } else if h1 + h2 < 360.0 {
            (h1 + h2 + 360.0) / 2.0
        } else {
            (h1 + h2 - 360.0) / 2.0
        };
        let cos = |d: f64| d.to_radians().cos();
        let t = 1.0 - 0.17 * cos(hb - 30.0) + 0.24 * cos(2.0 * hb) + 0.32 * cos(3.0 * hb + 6.0)
            - 0.2 * cos(4.0 * hb - 63.0);
        let dth = 30.0 * (-((hb - 275.0) / 25.0).powi(2)).exp();
        let rc = 2.0 * (cbp.powi(7) / (cbp.powi(7) + 25f64.powi(7))).sqrt();
        let sl = 1.0 + 0.015 * (lb - 50.0).powi(2) / (20.0 + (lb - 50.0).powi(2)).sqrt();
        let sc = 1.0 + 0.045 * cbp;
        let sh = 1.0 + 0.015 * cbp * t;
        let rt = -(2.0 * dth).to_radians().sin() * rc;
        let (x, y, z) = ((l2 - l1) / sl, (c2 - c1) / sc, d_h / sh);
        (x * x + y * y + z * z + rt * y * z).sqrt()
    }

    fn hue(lab: [f64; 3]) -> f64 {
        lab[2].atan2(lab[1]).to_degrees()
    }

    fn hue_difference(a: f64, b: f64) -> f64 {
        (a - b + 540.0).rem_euclid(360.0) - 180.0
    }

    /// The ColorChecker's sRGB values, the SDR intent of the chart w155
    /// measured: placed at SDR white = 203 cd/m², they come back unchanged.
    const CHECKER: [[u8; 3]; 24] = [
        [115, 82, 68],
        [194, 150, 130],
        [98, 122, 157],
        [87, 108, 67],
        [133, 128, 177],
        [103, 189, 170],
        [214, 126, 44],
        [80, 91, 166],
        [193, 90, 99],
        [94, 60, 108],
        [157, 188, 64],
        [224, 163, 46],
        [56, 61, 150],
        [70, 148, 73],
        [175, 54, 60],
        [231, 199, 31],
        [187, 86, 149],
        [8, 133, 161],
        [243, 243, 242],
        [200, 200, 200],
        [160, 160, 160],
        [122, 122, 121],
        [85, 85, 85],
        [52, 52, 52],
    ];

    #[test]
    fn oklab_round_trips_and_holds_its_anchors() {
        let white = oklab([1.0; 3]);
        assert!(
            (white[0] - 1.0).abs() < 1e-6 && white[1].abs() < 1e-6,
            "{white:?}"
        );
        for c in [[0.2, 0.5, 0.9], [1.5, -0.1, 0.3], [0.0, 0.0, 1.0]] {
            let back = oklab_inverse(oklab(c));
            for (a, b) in c.iter().zip(back) {
                assert!((a - b).abs() < 1e-6, "{c:?} {back:?}");
            }
        }
    }

    /// In-gamut diffuse colours at or below the knee are the identity; the
    /// chart's white patch (182 cd/m²) and the saturated patches next to the
    /// boundary stay within a CIEDE2000 of 1 (w155 measured 0.77 at most).
    #[test]
    fn diffuse_colours_below_the_knee_are_unchanged() {
        for code in CHECKER {
            let c = code.map(|v| srgb_decode(f64::from(v) / 255.0));
            let out = map(c, HLG_PEAK);
            let tight = c.iter().all(|&v| v <= KNEE) && c.iter().all(|&v| v > 0.02);
            if tight {
                for (a, b) in c.iter().zip(out) {
                    assert!((a - b).abs() <= 1e-9, "{code:?}: {c:?} -> {out:?}");
                }
            }
            let de = de2000(lab(c), lab(out));
            assert!(de <= 0.8, "{code:?}: ΔE2000 {de}");
        }
    }

    /// Reference white (203 cd/m², HLG 75 %) lands at 96 % of SDR white
    /// (code 244), the chart's white patch at 239 of 243, and the content
    /// peak exactly at SDR white; above the knee the curve is smooth,
    /// increasing and below the identity.
    #[test]
    fn reference_white_and_the_peak() {
        let white = map([1.0; 3], HLG_PEAK)[0];
        assert!((0.90..0.92).contains(&white), "{white}");
        assert_eq!(map([HLG_PEAK / SDR_WHITE; 3], HLG_PEAK), [1.0; 3]);
        // A peak white off neutral by round-off (as f32 decoding leaves it)
        // is white too, never a division by the white grey point's zero room.
        let off = map([4.926_108, 4.926_109, 4.926_107], HLG_PEAK);
        assert!(off.iter().all(|&v| v > 0.999), "{off:?}");
        let tinted = map([4.93, 4.92, 4.90], HLG_PEAK);
        assert!(
            tinted.iter().all(|&v| v.is_finite() && v > 0.99),
            "{tinted:?}"
        );
        assert_eq!(map([0.0; 3], HLG_PEAK), [0.0; 3]);
        let peak = HLG_PEAK / SDR_WHITE;
        let mut last = 0.0;
        for i in 1..=4000 {
            let x = f64::from(i) / 4000.0 * peak;
            let y = shoulder(x, peak);
            assert!(y > last && y <= x.min(1.0) + 1e-12, "{x}: {y}");
            last = y;
        }
        // Slope 1 at the knee: continuous first derivative.
        let d = |x: f64| (shoulder(x + 1e-6, peak) - shoulder(x - 1e-6, peak)) / 2e-6;
        assert!((d(KNEE + 1e-5) - 1.0).abs() < 1e-3, "{}", d(KNEE + 1e-5));
        // Content no brighter than SDR white is clipped there, not compressed.
        assert_eq!(shoulder(0.95, 1.0), 0.95);
    }

    /// Bright and BT.2020 colours keep their OKLab hue within 2° (exactly
    /// far outside Rec.709; the straight-line move near the boundary drifts
    /// by at most that) and come back inside Rec.709 without clipping: a
    /// 600 cd/m² red goes toward white instead of turning orange (BT.2390 per
    /// channel gave 255, 94, 35).
    #[test]
    fn saturated_highlights_keep_their_hue() {
        let to_709 = conversion(Primaries::Bt2020, Primaries::Bt709).unwrap();
        for nits in [100.0, 300.0, 600.0, 1000.0] {
            for primary in [
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0, 1.0, 1.0],
                [1.0, 0.0, 1.0],
                [1.0, 1.0, 0.0],
            ] {
                for bt2020 in [false, true] {
                    let c = if bt2020 {
                        apply(&to_709, primary.map(|v| v * nits / SDR_WHITE))
                    } else {
                        primary.map(|v| v * nits / SDR_WHITE)
                    };
                    let out = map(c, HLG_PEAK);
                    assert!(out.iter().all(|v| (0.0..=1.0).contains(v)), "{out:?}");
                    let d = hue_difference(hue(oklab(out)), hue(oklab(c)));
                    assert!(d.abs() < 2.0, "{nits} {primary:?} {bt2020}: {d}");
                }
            }
        }
        let red = map([600.0 / SDR_WHITE, 0.0, 0.0], HLG_PEAK);
        assert!(red[0] > 0.99 && red[1] > 0.15 && red[1] < 0.3, "{red:?}");
    }

    /// A 1,000 cd/m² yellowish white (a sun clipped in BT.2020, as graded
    /// HLG holds it) goes to white instead of staying a yellow disc.
    #[test]
    fn compressed_highlights_go_to_white() {
        let to_709 = conversion(Primaries::Bt2020, Primaries::Bt709).unwrap();
        let sun = map(
            apply(
                &to_709,
                [1000.0 / SDR_WHITE, 1000.0 / SDR_WHITE, 682.0 / SDR_WHITE],
            ),
            HLG_PEAK,
        );
        assert!(sun.iter().all(|&v| v > 0.95), "{sun:?}");
        let chroma = |c: [f64; 3]| oklab(c)[1].hypot(oklab(c)[2]);
        let before = apply(&to_709, [1.0, 1.0, 0.682]);
        assert!(chroma(sun) < 0.2 * chroma(before), "{sun:?}");
    }

    /// Fully saturated in-gamut colours move only inside the threshold band
    /// (ΔE2000 ≤ 2.5), and next to the Rec.709 blue primary, where no
    /// constant-OKLab-hue path toward grey stays inside the cube, a change of
    /// 0.001 in a component changes the result by a similar amount, not more
    /// (an OKLab-only search once turned it into ΔE 5 and amplified noise
    /// thirteenfold).
    #[test]
    fn saturated_in_gamut_colours_stay_put_and_continuous() {
        for i in 0..72 {
            let h = f64::from(i) / 72.0 * 6.0;
            let x = 1.0 - ((h % 2.0) - 1.0).abs();
            let rgb = match h as u32 {
                0 => [1.0, x, 0.0],
                1 => [x, 1.0, 0.0],
                2 => [0.0, 1.0, x],
                3 => [0.0, x, 1.0],
                4 => [x, 0.0, 1.0],
                _ => [1.0, 0.0, x],
            };
            let c = rgb.map(|v| srgb_decode(v) * 0.6);
            let de = de2000(lab(c), lab(map(c, HLG_PEAK)));
            assert!(de <= 2.5, "{rgb:?}: {de}");
        }
        let blue = [0.0, 0.0, 0.74];
        let base = map(blue, HLG_PEAK);
        for d in [
            [1e-3, 0.0, 0.0],
            [-1e-3, 0.0, 0.0],
            [0.0, 1e-3, 0.0],
            [0.0, -1e-3, 0.0],
            [-1e-3, -1e-3, 0.0],
        ] {
            let moved = map(std::array::from_fn(|i| blue[i] + d[i]), HLG_PEAK);
            let de = de2000(lab(base), lab(moved));
            assert!(de < 0.5, "{d:?}: {base:?} -> {moved:?}, ΔE {de}");
        }
    }

    /// Saturated bars far above the content peak (100 % PQ, 10,000 cd/m²)
    /// fade to white, as ACES 2.0 renders them, not to grey.
    #[test]
    fn bars_above_the_peak_fade_to_white() {
        for primary in [
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 1.0],
        ] {
            let out = map(primary.map(|v| v * 10_000.0 / SDR_WHITE), HLG_PEAK);
            assert!(out.iter().all(|&v| v > 0.9), "{primary:?}: {out:?}");
        }
    }

    /// Ramps from black to the peak stay monotonic in OKLab lightness for
    /// neutrals, skin, and every primary and secondary of both gamuts.
    #[test]
    fn ramps_are_monotonic() {
        let to_709 = conversion(Primaries::Bt2020, Primaries::Bt709).unwrap();
        let colours: Vec<[f64; 3]> = [[1.0, 1.0, 1.0], [0.76, 0.59, 0.51]]
            .into_iter()
            .chain([
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                [0.0, 1.0, 1.0],
                [1.0, 0.0, 1.0],
                [1.0, 1.0, 0.0],
            ])
            .chain([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|p| apply(&to_709, p)))
            .collect();
        for colour in colours {
            let mut last = -1.0;
            for i in 0..=2048 {
                let signal = f64::from(i) / 2048.0 * pq_inverse_eotf(HLG_PEAK);
                let nits = pq_eotf(signal);
                let out = map(colour.map(|v| v * nits / SDR_WHITE), HLG_PEAK);
                let l = oklab(out)[0];
                assert!(l >= last - 1e-9, "{colour:?} at {nits}: {l} after {last}");
                last = l;
            }
        }
    }

    /// HLG reference white through the BT.2100 OOTF is the same light as a
    /// PQ 203 cd/m² signal, so both land on the same SDR white.
    #[test]
    fn hlg_and_pq_reference_white_agree() {
        let hlg = to_working_light(HdrSignal::Hlg, [0.75; 3]);
        let pq = to_working_light(HdrSignal::Pq, [pq_inverse_eotf(203.0); 3]);
        let (a, b) = (map(hlg, HLG_PEAK), map(pq, HLG_PEAK));
        assert!((a[0] - b[0]).abs() < 2e-3, "{a:?} {b:?}");
    }

    /// Scene light takes the SDR system OOTF before the shoulder: 18 % scene
    /// grey lands on the BT.709 OETF's code 0.409, 104 of 255 (ARRI's
    /// Rec.709 LUTs give 102, Panasonic's 108; on BT.1886 that is 11.7 %
    /// light, and HLG's own BT.2100 chain and BT.2408's PQ grey put it at 26
    /// of 203 cd/m², 12.8 %), for every camera peak. Chromaticity is kept,
    /// highlights still reach white at the peak, and the ramp is monotonic.
    #[test]
    fn scene_mid_grey_lands_where_the_standard_puts_it() {
        assert_eq!(system_ootf(0.0), 0.0);
        assert!((system_ootf(1.0) - 1.0).abs() < 1e-12);
        for peak in [1000.0, 7799.0, 9355.0, 10000.0] {
            let grey = map_scene([0.18; 3], peak);
            for v in grey {
                let code = crate::transfer::display_encode(v);
                assert!((code - 0.409).abs() < 1e-4, "{peak}: {grey:?}");
                assert_eq!((code * 255.0).round(), 104.0, "{peak}");
            }
            // The scene peak reaches SDR white.
            let top = map_scene([peak / SDR_WHITE; 3], peak);
            assert!(top.iter().all(|v| (v - 1.0).abs() < 1e-9), "{peak}: {top:?}");
            let mut last = -1.0;
            for i in 0..=4096 {
                let y = (peak / SDR_WHITE) * (f64::from(i) / 4096.0).powi(3);
                let v = map_scene([y; 3], peak)[1];
                assert!(v >= last - 1e-12, "{peak} at {y}");
                last = v;
            }
        }
        // HLG: 18 % grey's BT.2408 signal (38 %) on its 1,000 cd/m² display.
        let hlg = to_working_light(HdrSignal::Hlg, [0.38; 3])[0];
        assert!((0.12..0.135).contains(&hlg), "{hlg}");
        // A diffuse colour keeps its chromaticity through the OOTF.
        let c = [0.3, 0.15, 0.05];
        let d = scene_to_display(c);
        assert!((d[0] / d[1] - 2.0).abs() < 1e-12 && (d[1] / d[2] - 3.0).abs() < 1e-12);
    }
}
