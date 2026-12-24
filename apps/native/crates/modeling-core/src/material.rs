//! PBR materials and Studio material presets.
use alloc::string::String;
use crate::math::fpow;

#[derive(Clone, Debug)]
pub struct Material {
    pub name: String,
    /// Linear RGBA color [0..1] for glTF PBR baseColorFactor.
    pub base_color: [f32; 4],
    /// sRGB RGB [0..255] for fast preview rendering.
    pub preview_rgb: [u8; 3],
    pub metallic: f32,
    pub roughness: f32,
    pub clearcoat: f32,
    pub clearcoat_roughness: f32,
    pub transmission: f32,
    pub ior: f32,
    pub emissive: [f32; 3],
}

impl Default for Material {
    fn default() -> Self {
        Self::preset("default")
    }
}

#[inline]
pub fn srgb_to_linear(c: u8) -> f32 {
    let s = c as f64 / 255.0;
    let l = if s <= 0.04045 { s / 12.92 } else { fpow((s + 0.055) / 1.055, 2.4) };
    l as f32
}

#[inline]
fn hex_nib(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#').unwrap_or(s).as_bytes();
    if h.len() == 6 {
        let r = (hex_nib(h[0])? << 4) | hex_nib(h[1])?;
        let g = (hex_nib(h[2])? << 4) | hex_nib(h[3])?;
        let b = (hex_nib(h[4])? << 4) | hex_nib(h[5])?;
        Some([r, g, b])
    } else if h.len() == 3 {
        let r = hex_nib(h[0])? * 17;
        let g = hex_nib(h[1])? * 17;
        let b = hex_nib(h[2])? * 17;
        Some([r, g, b])
    } else {
        None
    }
}

impl Material {
    pub fn from_srgb(name: impl Into<String>, rgb: [u8; 3], metallic: f32, roughness: f32) -> Self {
        Self {
            name: name.into(),
            base_color: [
                srgb_to_linear(rgb[0]),
                srgb_to_linear(rgb[1]),
                srgb_to_linear(rgb[2]),
                1.0,
            ],
            preview_rgb: rgb,
            metallic,
            roughness,
            clearcoat: 0.0,
            clearcoat_roughness: 0.05,
            transmission: 0.0,
            ior: 1.5,
            emissive: [0.0; 3],
        }
    }

    /// The preset of that name, or a plain grey material.
    pub fn preset(name: &str) -> Self {
        Self::known(name).unwrap_or_else(|| Self::from_srgb(name, [180, 186, 194], 0.0, 0.45))
    }

    #[inline(never)]
    pub fn known(name: &str) -> Option<Self> {
        // (names, rgb, met*100, rough*100, cc*100, ccr*100, tr*100, ior*100)
        const PRESETS: &[(&str, [u8; 3], u8, u8, u8, u8, u8, u8)] = &[
            ("chrome", [232, 236, 240], 100, 5, 0, 5, 0, 150),
            ("polished", [232, 236, 240], 100, 5, 0, 5, 0, 150),
            ("steel", [204, 208, 214], 100, 23, 0, 5, 0, 150),
            ("brushed", [198, 202, 208], 100, 26, 0, 5, 0, 150),
            ("anodized", [160, 166, 174], 92, 34, 0, 5, 0, 150),
            ("aluminum", [214, 217, 222], 100, 32, 0, 5, 0, 150),
            ("aluminium", [214, 217, 222], 100, 32, 0, 5, 0, 150),
            ("paint", [198, 62, 54], 0, 28, 80, 5, 0, 150),
            ("fabric", [120, 124, 130], 0, 92, 0, 5, 0, 150),
            ("leather", [112, 66, 42], 0, 55, 0, 5, 0, 150),
            ("concrete", [168, 166, 160], 0, 88, 0, 5, 0, 150),
            ("marble", [236, 234, 230], 0, 18, 30, 8, 0, 150),
            ("clay", [186, 108, 78], 0, 85, 0, 5, 0, 150),
            ("brass", [218, 178, 92], 100, 14, 0, 5, 0, 150),
            ("gold", [238, 196, 102], 100, 12, 0, 5, 0, 150),
            ("copper", [216, 134, 96], 100, 18, 0, 5, 0, 150),
            ("walnut", [132, 74, 38], 0, 36, 35, 14, 0, 150),
            ("wood", [132, 74, 38], 0, 36, 35, 14, 0, 150),
            ("enamel", [28, 62, 56], 0, 16, 70, 6, 0, 150),
            ("lacquer", [28, 62, 56], 0, 16, 70, 6, 0, 150),
            // A clear glaze over a satin body.
            ("ceramic", [242, 240, 235], 0, 30, 60, 6, 0, 150),
            ("porcelain", [242, 240, 235], 0, 30, 60, 6, 0, 150),
            ("rubber", [34, 36, 40], 0, 72, 0, 5, 0, 150),
            ("soft-touch", [34, 36, 40], 0, 72, 0, 5, 0, 150),
            ("plastic", [32, 32, 35], 0, 24, 0, 5, 0, 150),
            ("bakelite", [32, 32, 35], 0, 24, 0, 5, 0, 150),
            ("glass", [238, 246, 250], 0, 4, 0, 5, 92, 152),
            ("frosted", [232, 238, 244], 0, 28, 0, 5, 75, 148),
            ("espresso", [142, 84, 42], 0, 12, 0, 5, 0, 150),
            // Foam scatters the softbox reflection much more than clear espresso.
            ("crema", [169, 90, 32], 0, 48, 0, 5, 0, 133),
            ("dial", [242, 238, 224], 0, 32, 0, 5, 0, 150),
            ("screen", [18, 20, 24], 0, 6, 100, 2, 0, 150),
        ];
        for &(k, rgb, met, rgh, cc, ccr, tr, ior) in PRESETS {
            if k == name {
                let mut m = Self::from_srgb(name, rgb, met as f32 * 0.01, rgh as f32 * 0.01);
                m.clearcoat = cc as f32 * 0.01;
                m.clearcoat_roughness = ccr as f32 * 0.01;
                m.transmission = tr as f32 * 0.01;
                m.ior = ior as f32 * 0.01;
                return Some(m);
            }
        }
        None
    }
}
