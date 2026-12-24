//! What a surface is made of. Colours are written as they look on screen and
//! become linear light here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    /// Linear RGB.
    pub color: [f32; 3],
    pub rough: f32,
    pub metal: f32,
    /// Linear RGB light given off.
    pub glow: [f32; 3],
    pub glass: f32,
    pub ior: f32,
    pub coat: f32,
    pub sheen: f32,
    /// Film thickness, nanometres.
    pub film: f32,
    pub rainbow: f32,
    pub wet: f32,
    pub brushed: f32,
    /// How far light travels inside, in units.
    pub soft: f32,
    pub opacity: f32,
    pub hair: f32,
    /// Fine relief: how strong, how large in units, and how far it has drifted.
    pub bump: f32,
    pub grain: f32,
    pub flow: f32,
}
impl Default for Material {
    fn default() -> Self {
        Self {
            color: [0.6; 3],
            rough: 0.5,
            metal: 0.,
            glow: [0.; 3],
            glass: 0.,
            ior: 1.5,
            coat: 0.,
            sheen: 0.,
            film: 0.,
            rainbow: 0.,
            wet: 0.,
            brushed: 0.,
            soft: 0.,
            opacity: 1.,
            hair: 0.,
            bump: 0.,
            grain: 0.1,
            flow: 0.,
        }
    }
}
pub const PRESETS: &[&str] = &[
    "gold", "chrome", "steel", "copper", "glass", "frosted", "water", "ice", "rubber", "plastic", "lacquer", "ceramic",
    "wax", "skin", "velvet", "pearl", "hair", "matte",
];
/// Numbers a surface takes, each a value or a function of place.
pub const FIELDS: &[&str] = &[
    "rough", "metal", "glass", "ior", "coat", "sheen", "film", "rainbow", "wet", "brushed", "soft", "opacity", "hair",
    "bump", "grain", "flow",
];
/// Other words for the same thing.
pub fn field(name: &str) -> Option<&'static str> {
    let name = match name {
        "roughness" => "rough",
        "metalness" | "metallic" => "metal",
        "transmission" => "glass",
        "clearcoat" => "coat",
        "iridescence" => "film",
        "dispersion" => "rainbow",
        "droplets" => "wet",
        "anisotropy" => "brushed",
        "subsurface" | "sss" => "soft",
        "alpha" => "opacity",
        n => n,
    };
    FIELDS.iter().find(|f| **f == name).copied()
}
pub fn linear(c: [f32; 3]) -> [f32; 3] {
    c.map(|v| {
        let v = v.max(0.);
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    })
}
/// How much one grain of smoke or cloud scatters, for the whole to look like
/// this linear colour. Light bounces about inside, so it takes far more than
/// the colour itself (Kulla and Conty, 2017).
pub fn cloudy(c: [f32; 3]) -> [f32; 3] {
    c.map(|a| 1. - (-5.09406 * a + 2.61188 * a * a - 4.31805 * a * a * a).exp())
}
impl Material {
    pub fn set(&mut self, name: &str, v: f32) {
        let unit = v.clamp(0., 1.);
        match name {
            "rough" => self.rough = v.clamp(0.02, 1.),
            "metal" => self.metal = unit,
            "glass" => self.glass = unit,
            "ior" => self.ior = v.clamp(1., 2.6),
            "coat" => self.coat = unit,
            "sheen" => self.sheen = unit,
            "film" => self.film = v.clamp(0., 1200.),
            "rainbow" => self.rainbow = unit,
            "wet" => self.wet = unit,
            "brushed" => self.brushed = v.clamp(-1., 1.),
            "soft" => self.soft = v.clamp(0., 1000.),
            "opacity" => self.opacity = unit,
            "hair" => self.hair = unit,
            "bump" => self.bump = v.clamp(0., 3.),
            "grain" => self.grain = v.clamp(1e-4, 1e4),
            "flow" => self.flow = v.clamp(-1e5, 1e5),
            _ => {}
        }
    }
    pub fn preset(name: &str) -> Option<Self> {
        let base = Self::default();
        let c = |r: f32, g: f32, b: f32| linear([r, g, b]);
        Some(match name {
            "gold" => Self { color: c(0.95, 0.74, 0.33), metal: 1., rough: 0.18, ..base },
            "chrome" => Self { color: c(0.95, 0.95, 0.96), metal: 1., rough: 0.04, ..base },
            "steel" => Self { color: c(0.72, 0.73, 0.75), metal: 1., rough: 0.32, ..base },
            "copper" => Self { color: c(0.93, 0.6, 0.45), metal: 1., rough: 0.24, ..base },
            "glass" => Self { color: [1.; 3], glass: 1., rough: 0.02, ..base },
            "frosted" => Self { color: [0.95; 3], glass: 1., rough: 0.35, ..base },
            "water" => Self { color: c(0.9, 0.97, 1.), glass: 1., rough: 0.02, ior: 1.33, ..base },
            "ice" => Self { color: c(0.86, 0.95, 1.), glass: 1., rough: 0.16, ior: 1.31, ..base },
            "rubber" => Self { color: c(0.12, 0.12, 0.13), rough: 0.8, ..base },
            "plastic" => Self { rough: 0.3, coat: 0.3, ..base },
            "lacquer" => Self { rough: 0.4, coat: 1., ..base },
            "ceramic" => Self { color: c(0.93, 0.92, 0.9), rough: 0.35, coat: 1., ..base },
            "wax" => Self { color: c(0.95, 0.87, 0.74), rough: 0.45, soft: 0.1, ..base },
            "skin" => Self { color: c(0.85, 0.62, 0.5), rough: 0.5, soft: 0.05, ..base },
            "velvet" => Self { color: c(0.45, 0.08, 0.14), rough: 0.9, sheen: 1., ..base },
            "pearl" => Self { color: c(0.93, 0.9, 0.88), rough: 0.25, coat: 1., film: 380., ..base },
            "hair" => Self { color: c(0.4, 0.25, 0.14), rough: 0.35, hair: 1., ..base },
            "matte" => Self { rough: 0.95, ..base },
            _ => return None,
        })
    }
}
