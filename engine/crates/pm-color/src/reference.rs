//! The reference conversion: an HDR video source (PQ or HLG) in an SDR
//! project, converted the way professional editors on macOS convert it
//! (owner decision 2026-12-02, lane w205), the default of Interpret Footage
//! › Tone Mapping for PQ and HLG video.
//!
//! The reference is the operating system's own HDR to SDR conversion
//! (AVFoundation and VideoToolbox, asked for BT.709 colour properties),
//! which Apple documents as tone mapping automatically. It is static: it
//! ignores mastering display and content light level metadata, and a dimmer
//! frame converts with the same curve. This is an analytic model measured
//! against it, carrying none of its data:
//!
//! - **HLG** is scene light: the BT.2100 inverse OETF (1.0 = the signal's
//!   peak), with no OOTF. A norm between luminance and the largest component
//!   ([`HLG_NORM_LUMINANCE`] of luminance) goes through `A · n^P`, so the
//!   signal's peak reaches SDR white and HLG reference white (75 %) lands at
//!   code 156 of 255, mid grey (50 %) at 98. Every component is scaled by
//!   the same factor (hue and saturation are kept) and written for a
//!   BT.1886 display with a black level ([`HLG_BLACK`], the offset `b` of
//!   `V = L^(1/2.4) · (1 + b) − b`).
//! - **PQ** is display light with SDR white at [`PQ_WHITE`] cd/m²: the
//!   BT.2390 EETF from [`PQ_PEAK`] to SDR white on luminance, every component
//!   scaled alike, written with gamma 1/2.4.
//!
//! What falls outside Rec.709 is clipped per component, as the reference
//! does (a BT.2020 primary becomes the Rec.709 primary).
//!
//! Against the reference (lane w205, 2,304-patch charts, ProRes 4444 and
//! HEVC Main10, read in half float): HLG CIEDE2000 mean 0.18, p95 0.50, max
//! 0.69, greys within 0.3 of a code above code 5; PQ mean 0.18, p95 0.33,
//! greys within 0.6 of a code. PQ colours with components past 2,000 cd/m²
//! (2 % of the chart's random patches) differ by up to 12.
//!
//! The result is a Rec.709 code value, which the engine shows as it shows
//! every Rec.709 code (the working display curve), so an SDR export writes
//! the reference's codes. [`code`] is the f64 reference; [`wgsl`] defines
//! `pm_reference_sdr`.

use crate::primaries::{Mat3, apply};
use crate::tonemap::{HdrSignal, eetf_to, hlg_inverse_oetf, pq_eotf, pq_inverse_eotf};

/// HLG's neutral curve `A · n^P` on scene light (1.0 = peak).
pub const HLG_A: f64 = 1.0178;
pub const HLG_P: f64 = 0.8488;
/// The black offset of HLG's BT.1886 encoding.
pub const HLG_BLACK: f64 = 0.0558;
/// HLG's norm: this share of luminance, the rest the largest component.
pub const HLG_NORM_LUMINANCE: f64 = 0.645;
/// PQ light at SDR white, and the light the EETF maps to it, in cd/m².
pub const PQ_WHITE: f64 = 200.0;
pub const PQ_PEAK: f64 = 1000.0;

const Y709: [f64; 3] = [0.2126, 0.7152, 0.0722];

fn luminance(c: [f64; 3]) -> f64 {
    Y709[0] * c[0] + Y709[1] * c[1] + Y709[2] * c[2]
}

/// The neutral curve: norm light to SDR display light (0..1).
fn neutral(signal: HdrSignal, n: f64) -> f64 {
    let n = n.max(0.0);
    match signal {
        HdrSignal::Hlg => HLG_A * n.powf(HLG_P),
        HdrSignal::Pq => {
            pq_eotf(eetf_to(pq_inverse_eotf(n * PQ_WHITE), PQ_PEAK, PQ_WHITE)) / PQ_WHITE
        }
    }
    .min(1.0)
}

/// HDR signal R′G′B′ (0..1) whose primaries `to_709` converts to Rec.709 in
/// linear light, to the reference's Rec.709 code values (0..1).
pub fn code(signal: HdrSignal, rgb: [f64; 3], to_709: &Mat3) -> [f64; 3] {
    let rgb = rgb.map(|v| v.clamp(0.0, 1.0));
    let (light, black) = match signal {
        HdrSignal::Hlg => (rgb.map(hlg_inverse_oetf), HLG_BLACK),
        HdrSignal::Pq => (rgb.map(|v| pq_eotf(v) / PQ_WHITE), 0.0),
    };
    let l = apply(to_709, light);
    let y = luminance(l);
    let n = match signal {
        HdrSignal::Hlg => {
            HLG_NORM_LUMINANCE * y + (1.0 - HLG_NORM_LUMINANCE) * l[0].max(l[1]).max(l[2])
        }
        HdrSignal::Pq => y,
    };
    if n <= 0.0 {
        return [0.0; 3];
    }
    let k = neutral(signal, n) / n;
    l.map(|c| ((c * k).clamp(0.0, 1.0).powf(1.0 / 2.4) * (1.0 + black) - black).clamp(0.0, 1.0))
}

/// [`code`] as the engine's working light (linear Rec.709): the codes read
/// through the working display curve.
pub fn to_sdr(signal: HdrSignal, rgb: [f64; 3], to_709: &Mat3) -> [f64; 3] {
    code(signal, rgb, to_709).map(crate::transfer::display_decode)
}

/// WGSL defining `pm_reference_sdr(signal: vec3<f32>, hlg: bool, to_709:
/// mat3x3<f32>) -> vec3<f32>`: [`to_sdr`]. Needs `tonemap::wgsl()` (PQ, HLG,
/// the EETF) and `wgsl::COLOR` (E⁻¹) before it.
pub fn wgsl() -> String {
    let f = |v: f64| format!("{v:.9e}");
    format!(
        r#"
fn pm_reference_sdr(signal: vec3<f32>, hlg: bool, to_709: mat3x3<f32>) -> vec3<f32> {{
    let s = clamp(signal, vec3<f32>(0.0), vec3<f32>(1.0));
    var l: vec3<f32>;
    var n: f32;
    var v: f32;
    var black: f32 = 0.0;
    if (hlg) {{
        l = to_709 * pm_hlg_inverse_oetf(s);
        n = {hw} * dot(l, vec3<f32>(0.2126, 0.7152, 0.0722)) + (1.0 - {hw}) * max(l.r, max(l.g, l.b));
        v = min({a} * pow(max(n, 0.0), {p}), 1.0);
        black = {b};
    }} else {{
        l = to_709 * (pm_pq_eotf(s) / {white});
        n = dot(l, vec3<f32>(0.2126, 0.7152, 0.0722));
        let e = pm_eetf(pm_pq_inverse_eotf(vec3<f32>(max(n, 0.0) * {white})), {peak}, {white});
        v = min(pm_pq_eotf(e).x / {white}, 1.0);
    }}
    if (n <= 0.0) {{
        return vec3<f32>(0.0);
    }}
    let c = clamp(l * (v / n), vec3<f32>(0.0), vec3<f32>(1.0));
    let encoded = clamp(pow(c, vec3<f32>(1.0 / 2.4)) * (1.0 + black) - black, vec3<f32>(0.0), vec3<f32>(1.0));
    return pm_e_decode3(encoded);
}}
"#,
        a = f(HLG_A),
        p = f(HLG_P),
        b = f(HLG_BLACK),
        hw = f(HLG_NORM_LUMINANCE),
        white = f(PQ_WHITE),
        peak = f(PQ_PEAK),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::perceptual::tests::{de2000, lab};
    use crate::tonemap::bt2020_to_709;

    /// The reference's Rec.709 codes (lane w205: AVAssetReader with BT.709
    /// colour properties, half float, mean of a 30 × 30 patch of a ProRes
    /// 4444 XQ chart). Greys: (signal × 255, code × 255).
    const HLG_GREYS: [(u32, f64); 9] = [
        (26, 22.60),
        (64, 55.10),
        (102, 81.93),
        (128, 98.61),
        (153, 116.79),
        (191, 155.02),
        (217, 189.88),
        (242, 231.59),
        (255, 255.00),
    ];
    const PQ_GREYS: [(u32, f64); 9] = [
        (38, 27.78),
        (64, 55.81),
        (90, 95.81),
        (112, 142.57),
        (128, 186.27),
        (148, 231.09),
        (160, 245.79),
        (176, 253.88),
        (192, 255.00),
    ];
    /// Skin and natural colours (the ColorChecker's and skin types I to VI
    /// as SDR colours placed at 1×, 2× and 4× SDR white): signal, then the
    /// reference's codes × 255.
    type Patch = ([f64; 3], [f64; 3]);
    const HLG_COLOURS: [Patch; 16] = [
        ([0.613451, 0.530345, 0.449542], [132.23, 98.99, 83.86]),
        ([0.673280, 0.593358, 0.484355], [148.29, 110.44, 87.16]),
        ([0.520226, 0.394535, 0.262703], [116.73, 75.27, 46.85]),
        ([0.225302, 0.162528, 0.111656], [59.17, 33.09, 19.47]),
        ([0.499898, 0.390951, 0.313587], [111.44, 75.45, 60.17]),
        ([0.732585, 0.658225, 0.585782], [165.48, 124.70, 106.08]),
        ([0.927863, 0.870935, 0.812750], [241.18, 191.37, 165.85]),
        ([0.377336, 0.423358, 0.557285], [65.18, 84.61, 112.99]),
        ([0.323416, 0.375196, 0.236314], [61.29, 79.44, 43.92]),
        ([0.547501, 0.241579, 0.205532], [133.35, 31.42, 36.51]),
        ([0.469114, 0.641332, 0.356580], [54.10, 130.99, 57.37]),
        ([0.227078, 0.213506, 0.568557], [35.89, 40.40, 119.97]),
        ([0.804789, 0.768782, 0.323474], [186.52, 158.75, 11.95]),
        ([0.298070, 0.457194, 0.569837], [0.37, 92.76, 115.36]),
        ([0.704843, 0.443262, 0.654091], [170.08, 70.29, 132.60]),
        ([0.869424, 0.717044, 0.354763], [231.84, 130.36, 35.95]),
    ];
    const PQ_COLOURS: [Patch; 16] = [
        ([0.493632, 0.457709, 0.425639], [195.36, 151.16, 130.99]),
        ([0.527647, 0.489943, 0.444923], [225.86, 173.20, 140.95]),
        ([0.443267, 0.391629, 0.321517], [162.24, 110.75, 75.45]),
        ([0.270401, 0.224361, 0.177882], [70.35, 45.23, 32.19]),
        ([0.434803, 0.389392, 0.350635], [154.52, 110.26, 91.39]),
        ([0.564077, 0.526442, 0.492594], [254.00, 196.35, 169.96]),
        ([0.695733, 0.662784, 0.629895], [255.00, 240.31, 210.55]),
        ([0.383300, 0.404135, 0.457984], [98.55, 122.89, 158.25]),
        ([0.350316, 0.376193, 0.298732], [87.47, 108.76, 67.30]),
        ([0.446701, 0.301677, 0.276703], [176.31, 54.19, 60.39]),
        ([0.437481, 0.510706, 0.386816], [93.70, 199.22, 98.05]),
        ([0.282087, 0.272780, 0.443174], [56.22, 61.35, 151.16]),
        ([0.612547, 0.592882, 0.384289], [255.00, 233.96, 35.64]),
        ([0.342923, 0.419071, 0.464067], [0.00, 133.97, 162.11]),
        ([0.539013, 0.424042, 0.513871], [251.64, 115.61, 200.59]),
        ([0.648276, 0.564921, 0.400495], [255.00, 199.34, 69.29]),
    ];

    fn shown(code: [f64; 3]) -> [f64; 3] {
        lab(code.map(|v| v.clamp(0.0, 1.0).powf(2.4)))
    }

    #[test]
    fn greys_land_where_the_reference_puts_them() {
        let m = bt2020_to_709();
        for (signal, greys) in [(HdrSignal::Hlg, HLG_GREYS), (HdrSignal::Pq, PQ_GREYS)] {
            for (s, want) in greys {
                let v = f64::from(s) / 255.0;
                let got = code(signal, [v; 3], &m);
                assert!(
                    (got[0] - got[1]).abs() < 1e-9 && (got[1] - got[2]).abs() < 1e-9,
                    "{signal:?} {s}: {got:?}"
                );
                assert!(
                    (got[0] * 255.0 - want).abs() < 0.6,
                    "{signal:?} {s}: {} against {want}",
                    got[0] * 255.0
                );
            }
        }
        // HLG reference white (75 %) at 156 of 255 and mid grey at 98, not
        // near SDR white; PQ's 203 cd/m² just below SDR white.
        let at = |signal, v: f64| (code(signal, [v; 3], &m)[0] * 255.0).round();
        assert_eq!(at(HdrSignal::Hlg, 0.75), 155.0);
        assert_eq!(at(HdrSignal::Hlg, 0.5), 98.0);
        assert_eq!(at(HdrSignal::Pq, pq_inverse_eotf(203.0)), 231.0);
    }

    #[test]
    fn colours_match_the_reference() {
        let m = bt2020_to_709();
        for (signal, patches) in [(HdrSignal::Hlg, HLG_COLOURS), (HdrSignal::Pq, PQ_COLOURS)] {
            let mut worst: f64 = 0.0;
            for (rgb, want) in patches {
                let de = de2000(shown(code(signal, rgb, &m)), shown(want.map(|v| v / 255.0)));
                worst = worst.max(de);
            }
            assert!(worst < 0.5, "{signal:?}: CIEDE2000 {worst}");
        }
    }

    #[test]
    fn highlights_roll_off_and_primaries_stay_saturated() {
        let m = bt2020_to_709();
        // HLG 75 % to 100 % keeps 99 codes of highlight range.
        let range = code(HdrSignal::Hlg, [1.0; 3], &m)[0] - code(HdrSignal::Hlg, [0.75; 3], &m)[0];
        assert!((range * 255.0 - 99.0).abs() < 1.5, "{}", range * 255.0);
        // A BT.2020 primary at full signal becomes the Rec.709 primary.
        for (i, c) in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
            .into_iter()
            .enumerate()
        {
            for signal in [HdrSignal::Hlg, HdrSignal::Pq] {
                let got = code(signal, c, &m);
                let mut want = [0.0; 3];
                want[i] = 1.0;
                assert_eq!(got, want, "{signal:?} {c:?}");
            }
        }
        // Monotonic on the neutral axis.
        for signal in [HdrSignal::Hlg, HdrSignal::Pq] {
            let mut last = -1.0;
            for i in 0..=1000 {
                let v = code(signal, [f64::from(i) / 1000.0; 3], &m)[0];
                assert!(v >= last - 1e-12, "{signal:?} {i}: {v} after {last}");
                last = v;
            }
        }
    }
}
