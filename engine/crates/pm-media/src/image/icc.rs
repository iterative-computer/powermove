//! ICC profile classification. Section 9: stills bypass ColorSync when the
//! profile is equivalent to sRGB (exact pass-through); Display P3 stills
//! convert in float. Equivalence is decided from the profile's colorants and
//! tone curves, not its name.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IccClass {
    /// sRGB primaries (D50-adapted colorants) and the sRGB curve.
    Srgb,
    /// Display P3 primaries and the sRGB curve.
    DisplayP3,
    /// Gray with the sRGB curve.
    GraySrgb,
    /// Anything else: converted by the color pipeline.
    Other,
    /// The samples are already sRGB: ImageIO drew a still whose color model
    /// is neither RGB nor gray (CMYK, Lab, indexed) or whose packing has no
    /// direct reading into 16-bit sRGB, converting through the file's
    /// profile with ColorSync. The profile bytes are the file's and are kept
    /// for its facts only; they must not be applied again.
    ConvertedToSrgb,
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn s15(b: &[u8], at: usize) -> Option<f64> {
    Some(be32(b, at)? as i32 as f64 / 65536.0)
}

pub(super) fn tag<'a>(icc: &'a [u8], sig: &[u8; 4]) -> Option<&'a [u8]> {
    let n = be32(icc, 128)? as usize;
    for i in 0..n.min(1000) {
        let e = 132 + i * 12;
        if icc.get(e..e + 4)? == sig {
            let off = be32(icc, e + 4)? as usize;
            let len = be32(icc, e + 8)? as usize;
            return icc.get(off..off + len);
        }
    }
    None
}

/// The H.273 primaries and transfer a profile's `cicp` tag states (ICC.1:2022,
/// 9.2.17), for RGB: a tag with other matrix coefficients is not one.
pub fn cicp(icc: &[u8]) -> Option<(u8, u8)> {
    match *tag(icc, b"cicp")? {
        [b'c', b'i', b'c', b'p', _, _, _, _, primaries, transfer, 0, _] => {
            Some((primaries, transfer))
        }
        _ => None,
    }
}

pub(super) fn xyz(icc: &[u8], sig: &[u8; 4]) -> Option<[f64; 3]> {
    let t = tag(icc, sig)?;
    if t.get(..4)? != b"XYZ " {
        return None;
    }
    Some([s15(t, 8)?, s15(t, 12)?, s15(t, 16)?])
}

/// The sRGB EOTF (IEC 61966-2-1).
fn srgb(v: f64) -> f64 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// Stored value to linear light.
pub(super) type Curve = Box<dyn Fn(f64) -> f64>;

/// A `curv` or `para` tone curve (ICC.1:2022, 10.6 and 10.18) as a function.
/// Tables interpolate and stop at their ends; formulas go on past 1.
pub(super) fn curve(t: &[u8]) -> Option<Curve> {
    match t.get(..4)? {
        b"curv" => match be32(t, 8)? as usize {
            0 => Some(Box::new(|x| x)),
            1 => {
                let gamma = f64::from(u16::from_be_bytes([*t.get(12)?, *t.get(13)?])) / 256.0;
                Some(Box::new(move |x| x.max(0.0).powf(gamma)))
            }
            n => {
                let bytes = t.get(12..n.checked_mul(2)?.checked_add(12)?)?;
                let table: Vec<f64> = bytes
                    .chunks_exact(2)
                    .map(|b| f64::from(u16::from_be_bytes([b[0], b[1]])) / 65535.0)
                    .collect();
                Some(Box::new(move |x| {
                    let p = x.clamp(0.0, 1.0) * (n - 1) as f64;
                    let i = (p as usize).min(n - 2);
                    table[i] + (table[i + 1] - table[i]) * (p - i as f64)
                }))
            }
        },
        b"para" => {
            let kind = usize::from(u16::from_be_bytes([*t.get(8)?, *t.get(9)?]));
            let count = *[1, 3, 4, 5, 7].get(kind)?;
            let v: Vec<f64> = (0..count).map(|i| s15(t, 12 + 4 * i)).collect::<Option<_>>()?;
            let at = |i: usize| v.get(i).copied().unwrap_or(0.0);
            let (g, a, b) = (v[0], if kind == 0 { 1.0 } else { v[1] }, at(2));
            // Above `d` the power, below it a line: of slope `c` from `f`.
            let (c, d, e, f) = match kind {
                0 => (0.0, 0.0, 0.0, 0.0),
                1 => (0.0, -b / a, 0.0, 0.0),
                2 => (0.0, -b / a, v[3], v[3]),
                _ => (v[3], v[4], at(5), at(6)),
            };
            Some(Box::new(move |x| {
                if x >= d { (a * x + b).max(0.0).powf(g) + e } else { c * x + f }
            }))
        }
        _ => None,
    }
}

/// Whether a tone curve is the sRGB curve (within 1/1024 over the whole
/// input range).
fn is_srgb_curve(t: &[u8]) -> bool {
    curve(t).is_some_and(|curve| {
        (0..=256).all(|i| {
            let x = i as f64 / 256.0;
            (curve(x) - srgb(x)).abs() <= 1.0 / 1024.0
        })
    })
}

/// Classifies an ICC profile.
pub fn classify(icc: &[u8]) -> IccClass {
    if icc.len() < 132 {
        return IccClass::Other;
    }
    let space = &icc[16..20];
    let close = |a: [f64; 3], b: [f64; 3]| a.iter().zip(&b).all(|(x, y)| (x - y).abs() <= 0.002);
    if space == b"GRAY" {
        return match tag(icc, b"kTRC") {
            Some(t) if is_srgb_curve(t) => IccClass::GraySrgb,
            _ => IccClass::Other,
        };
    }
    if space != b"RGB " {
        return IccClass::Other;
    }
    let (Some(r), Some(g), Some(b)) = (xyz(icc, b"rXYZ"), xyz(icc, b"gXYZ"), xyz(icc, b"bXYZ"))
    else {
        return IccClass::Other;
    };
    let curves = [b"rTRC", b"gTRC", b"bTRC"]
        .iter()
        .all(|s| tag(icc, s).is_some_and(is_srgb_curve));
    if !curves {
        return IccClass::Other;
    }
    // D50-adapted colorants (ICC v4 Bradford adaptation from D65).
    const SRGB: [[f64; 3]; 3] = [
        [0.4361, 0.2225, 0.0139],
        [0.3851, 0.7169, 0.0971],
        [0.1431, 0.0606, 0.7141],
    ];
    const P3: [[f64; 3]; 3] = [
        [0.5151, 0.2412, -0.0011],
        [0.2920, 0.6922, 0.0419],
        [0.1571, 0.0666, 0.7841],
    ];
    if close(r, SRGB[0]) && close(g, SRGB[1]) && close(b, SRGB[2]) {
        IccClass::Srgb
    } else if close(r, P3[0]) && close(g, P3[1]) && close(b, P3[2]) {
        IccClass::DisplayP3
    } else {
        IccClass::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal RGB profile with the given colorants and a `para` sRGB curve.
    pub(crate) fn profile(colorants: [[f64; 3]; 3], gamma_only: bool) -> Vec<u8> {
        let fx = |v: f64| ((v * 65536.0).round() as i32).to_be_bytes();
        let mut tags: Vec<([u8; 4], Vec<u8>)> = vec![];
        for (sig, c) in [
            (*b"rXYZ", colorants[0]),
            (*b"gXYZ", colorants[1]),
            (*b"bXYZ", colorants[2]),
        ] {
            let mut t = b"XYZ \0\0\0\0".to_vec();
            for v in c {
                t.extend_from_slice(&fx(v));
            }
            tags.push((sig, t));
        }
        let mut para = b"para\0\0\0\0".to_vec();
        if gamma_only {
            para.extend_from_slice(&[0, 0, 0, 0]);
            para.extend_from_slice(&fx(2.2));
        } else {
            para.extend_from_slice(&[0, 3, 0, 0]);
            for v in [2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045] {
                para.extend_from_slice(&fx(v));
            }
        }
        for sig in [*b"rTRC", *b"gTRC", *b"bTRC"] {
            tags.push((sig, para.clone()));
        }
        let mut icc = vec![0u8; 128];
        icc[16..20].copy_from_slice(b"RGB ");
        icc.extend_from_slice(&(tags.len() as u32).to_be_bytes());
        let mut off = 132 + 12 * tags.len();
        let mut data = vec![];
        for (sig, t) in &tags {
            icc.extend_from_slice(sig);
            icc.extend_from_slice(&(off as u32).to_be_bytes());
            icc.extend_from_slice(&(t.len() as u32).to_be_bytes());
            data.extend_from_slice(t);
            off += t.len();
        }
        icc.extend(data);
        let len = icc.len() as u32;
        icc[..4].copy_from_slice(&len.to_be_bytes());
        icc
    }

    #[test]
    fn classifies_by_colorants_and_curves() {
        let srgb = [
            [0.4361, 0.2225, 0.0139],
            [0.3851, 0.7169, 0.0971],
            [0.1431, 0.0606, 0.7141],
        ];
        let p3 = [
            [0.5151, 0.2412, -0.0011],
            [0.2920, 0.6922, 0.0419],
            [0.1571, 0.0666, 0.7841],
        ];
        assert_eq!(classify(&profile(srgb, false)), IccClass::Srgb);
        assert_eq!(classify(&profile(p3, false)), IccClass::DisplayP3);
        assert_eq!(
            classify(&profile(srgb, true)),
            IccClass::Other,
            "gamma 2.2 is not the sRGB curve"
        );
        assert_eq!(classify(&[0u8; 40]), IccClass::Other);
    }

    #[test]
    fn reads_the_signal_a_profile_states() {
        let with = |body: &[u8]| {
            let mut icc = vec![0u8; 128];
            icc.extend_from_slice(&1u32.to_be_bytes());
            icc.extend_from_slice(b"cicp");
            icc.extend_from_slice(&144u32.to_be_bytes());
            icc.extend_from_slice(&(body.len() as u32).to_be_bytes());
            icc.extend_from_slice(body);
            icc
        };
        assert_eq!(cicp(&with(b"cicp\0\0\0\0\x09\x10\0\x01")), Some((9, 16)));
        assert_eq!(cicp(&with(b"cicp\0\0\0\0\x09\x12\0\x01")), Some((9, 18)));
        // Y'CbCr codes, a cut-off tag, and no tag at all.
        assert_eq!(cicp(&with(b"cicp\0\0\0\0\x09\x10\x09\0")), None);
        assert_eq!(cicp(&with(b"cicp\0\0\0\0\x09")), None);
        assert_eq!(cicp(&[0u8; 140]), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn system_profiles() {
        let dir = std::path::Path::new("/System/Library/ColorSync/Profiles");
        let read = |n: &str| std::fs::read(dir.join(n)).unwrap_or_else(|e| panic!("{n}: {e}"));
        assert_eq!(classify(&read("sRGB Profile.icc")), IccClass::Srgb);
        assert_eq!(classify(&read("Display P3.icc")), IccClass::DisplayP3);
        assert_eq!(classify(&read("AdobeRGB1998.icc")), IccClass::Other);
        assert_eq!(classify(&read("ITU-709.icc")), IccClass::Other);
        assert_eq!(classify(&read("Generic CMYK Profile.icc")), IccClass::Other);
    }
}
