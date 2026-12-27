//! Environment lighting and participating media. All GPU data is a versioned
//! trailer after the existing light/instance rows; old uploads need no changes.
use crate::{
    math::{Vec3, v3},
    scene::GpuLight,
};
use std::f32::consts::{PI, TAU};

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct World {
    pub sky: Option<Sky>,
    /// Linear scene-referred equirectangular pixels. Decode files before upload.
    pub hdri: Option<EnvironmentMap>,
    pub atmosphere: Atmosphere,
    pub volumes: Vec<Volume>,
    /// Optional per-volume procedural 3D noise / soft falloff / emission overrides
    /// indexed in parallel with [`Self::volumes`]. Missing entries default to
    /// homogeneous non-emissive media.
    pub volume_noise: Vec<VolumeNoise>,
    /// Measured density for volumes that have it, in parallel with
    /// [`Self::volumes`]: `density` is then the most any cell holds.
    #[serde(skip)]
    pub volume_grids: Vec<Option<std::sync::Arc<VolumeGrid>>>,
    /// Optional per-light bitmask (24-bit) restricting each light to surfaces
    /// whose group mask shares a bit. Zero (or empty vec) illuminates all surfaces.
    pub light_link_masks: Vec<u32>,
    /// Optional per-material light-linking group bitmask (24-bit) indexed by
    /// `Scene::materials` index.
    pub material_light_groups: Vec<u32>,
    pub adaptive: AdaptiveSampling,
    /// Patterns, shading and skies written as programs, one after another as
    /// [`Program::rows`] gives them, after two rows on the sky's sun: the way
    /// to it, and its light. A material points to its own by row, in
    /// `imported[1]`: the pattern's, then the shading's.
    #[serde(skip)]
    pub programs: Vec<[f32; 4]>,
}
/// A short program run at each point the camera sees (`look_run` in
/// trace.wgsl, which lists the operations).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Program {
    /// Operation and register written, then three operands, a byte each.
    pub code: Vec<[u32; 2]>,
    pub constants: Vec<f32>,
    /// Where each of the twelve answers is, if there.
    pub outputs: [Option<u8>; 12],
    /// A glow is a share of the colour, not a colour.
    pub glow_scales: bool,
}
impl Program {
    /// Numbers under 2^24 are exact as floats, whatever the GPU makes of bits.
    pub fn rows(&self) -> Vec<[f32; 4]> {
        let mut rows = vec![[self.code.len() as f32, f32::from(u8::from(self.glow_scales)), 0., 0.]];
        let place = |k: usize| self.outputs[k].map_or(-1., f32::from);
        rows.extend((0..3).map(|r| std::array::from_fn(|k| place(r * 4 + k))));
        rows.extend(self.code.chunks(2).map(|c| {
            let last = c.get(1).copied().unwrap_or_default();
            [c[0][0] as f32, c[0][1] as f32, last[0] as f32, last[1] as f32]
        }));
        rows.extend(self.constants.chunks(4).map(|c| std::array::from_fn(|k| c.get(k).copied().unwrap_or(0.))));
        rows
    }
}
impl World {
    /// Adds a program and says where it is.
    pub fn add_program(&mut self, program: &Program) -> u32 {
        if self.programs.is_empty() {
            self.programs = vec![[0.; 4]; 2];
        }
        let at = self.programs.len() as u32;
        self.programs.extend(program.rows());
        at
    }
}
/// Cells of a box, x fastest: share of the volume's density, and a tint each
/// (or none, for the volume's own).
#[derive(Clone, Debug)]
pub struct VolumeGrid {
    pub dims: [u32; 3],
    pub density: Vec<f32>,
    pub color: Vec<Vec3>,
    /// Tells apart grids with different cells.
    pub id: u64,
}
impl VolumeGrid {
    pub const MAX_CELLS: usize = 1 << 22;
    /// Blocks each way that hold the most of the cells in them, so that a ray
    /// can pass over empty parts. In step with `GRID_BLOCKS` in the shader.
    const BLOCKS: usize = 12;
    const BLOCK_ROWS: usize = Self::BLOCKS.pow(3) / 4;
    fn cells(&self) -> usize {
        self.dims.iter().map(|d| *d as usize).product()
    }
    fn rows(&self) -> usize {
        Self::BLOCK_ROWS + if self.color.is_empty() { self.cells().div_ceil(4) } else { self.cells() }
    }
    /// The most a look-up anywhere in each block can find. Look-ups move by up
    /// to half a cell, so the cells beside a block count too.
    fn blocks(&self) -> Vec<f32> {
        let n = Self::BLOCKS;
        let dims = self.dims.map(|d| d as usize);
        let spans = dims.map(|d| {
            std::array::from_fn::<_, { Self::BLOCKS }, _>(|b| {
                let at = |b: usize, by: f32| ((b * d) as f32 / n as f32 + by).floor().clamp(0., (d - 1) as f32) as usize;
                at(b, -0.51)..=at(b + 1, 0.51)
            })
        });
        let mut most = vec![0f32; n * n * n];
        for (k, most) in most.iter_mut().enumerate() {
            let [bx, by, bz] = [k % n, k / n % n, k / n / n];
            for z in spans[2][bz].clone() {
                for y in spans[1][by].clone() {
                    let row = dims[0] * (y + dims[1] * z);
                    let cells = &self.density[row + spans[0][bx].start()..=row + spans[0][bx].end()];
                    *most = cells.iter().copied().fold(*most, f32::max);
                }
            }
        }
        most
    }
    fn valid(&self) -> bool {
        self.dims.iter().all(|d| (1..1024).contains(d))
            && self.cells() <= Self::MAX_CELLS
            && self.density.len() == self.cells()
            && (self.color.is_empty() || self.color.len() == self.cells())
            && self.density.iter().all(|d| (0. ..=1.).contains(d))
            && self.color.iter().all(|c| color_valid(*c))
    }
}
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Sky {
    pub elevation: f32,
    pub azimuth: f32,
    pub turbidity: f32,
    pub ground_albedo: Vec3,
    pub intensity: f32,
    pub sun_intensity: f32,
    /// Angular radius, degrees (the real sun is about 0.266 degrees).
    pub sun_radius: f32,
    pub overcast: f32,
    pub visible: bool,
}
impl Default for Sky {
    fn default() -> Self {
        Self {
            elevation: 45.,
            azimuth: 0.,
            turbidity: 2.,
            ground_albedo: Vec3::splat(0.2),
            intensity: 1.,
            sun_intensity: 1.,
            sun_radius: 0.266,
            overcast: 0.,
            visible: true,
        }
    }
}
impl Sky {
    pub fn preset(name: &str) -> Option<Self> {
        Some(match name {
            "clear-noon" => Self {
                elevation: 65.,
                ..Self::default()
            },
            "golden-hour" => Self {
                elevation: 5.,
                azimuth: -65.,
                turbidity: 3.,
                ..Self::default()
            },
            "overcast" => Self {
                elevation: 35.,
                overcast: 1.,
                sun_intensity: 0.,
                ..Self::default()
            },
            "blue-hour" => Self {
                elevation: -5.,
                sun_intensity: 0.,
                ..Self::default()
            },
            "night" => Self {
                elevation: -18.,
                sun_intensity: 0.,
                ..Self::default()
            },
            _ => return None,
        })
    }
    pub fn direction(&self) -> Vec3 {
        let (e, a) = (self.elevation.to_radians(), self.azimuth.to_radians());
        v3(a.sin() * e.cos(), e.sin(), a.cos() * e.cos())
    }
    pub fn sun(&self) -> Option<GpuLight> {
        if self.elevation <= -0.8 || self.sun_intensity <= 0. {
            return None;
        }
        let d = self.direction();
        let tr = sun_transmittance(v3(0., EARTH + 2., 0.), d, self.turbidity);
        let omega = 2. * PI * (1. - self.sun_radius.to_radians().cos());
        Some(GpuLight::sun(
            d,
            self.sun_radius.to_radians(),
            tr * (20. * self.intensity * self.sun_intensity * (1. - self.overcast)
                / omega.max(1e-8)),
        ))
    }
    /// A ground observer's single-scattering Rayleigh/Mie sky, integrated in a
    /// spherical atmosphere. A bounded diffuse closure approximates higher orders;
    /// it is not the full Bruneton multiple-scattering algorithm.
    pub fn radiance(&self, d: Vec3) -> Vec3 {
        if d.y >= 0. {
            return self.sky_radiance(d);
        }
        self.with_ground(d, self.ground_radiance())
    }
    // Cosine-weighted hemisphere quadrature: mean radiance is irradiance / pi.
    // The sun is separate from the baked sky, just as it is in path transport.
    fn ground_radiance(&self) -> Vec3 {
        let mut diffuse = Vec3::ZERO;
        for i in 0..8 {
            let y = ((i as f32 + 0.5) / 8.).sqrt();
            let r = (1. - y * y).sqrt();
            for j in 0..16 {
                let a = TAU * (j as f32 + 0.5) / 16.;
                diffuse = diffuse + self.sky_radiance(v3(r * a.sin(), y, r * a.cos())) / 128.;
            }
        }
        if let Some(sun) = self.sun() {
            let radius = self.sun_radius.to_radians();
            diffuse = diffuse
                + v3(sun.radiance[0], sun.radiance[1], sun.radiance[2])
                    * (radius.sin().powi(2) * self.direction().y.max(0.));
        }
        mul3(self.ground_albedo, diffuse)
    }
    fn with_ground(&self, d: Vec3, ground: Vec3) -> Vec3 {
        if d.y >= 0. {
            return self.sky_radiance(d);
        }
        // An infinite matte ground is a background, not geometry. Increasing
        // optical distance toward the horizon gives aerial perspective; the
        // tangent sky is the haze's in-scattered radiance and joins continuously.
        let horizon = self.sky_radiance(v3(d.x, 0., d.z).normalize());
        self.below_horizon(d, ground, horizon)
    }
    fn below_horizon(&self, d: Vec3, ground: Vec3, horizon: Vec3) -> Vec3 {
        let distance = 200. / (-d.y).max(1e-6);
        let tr = exp3(v3(-0.00012, -0.00018, -0.0003) * (distance * self.turbidity.max(1.) / 2.));
        mul3(ground, tr) + mul3(horizon, Vec3::splat(1.) - tr)
    }
    fn sky_radiance(&self, d: Vec3) -> Vec3 {
        let ro = v3(0., EARTH + 2., 0.);
        let sun = self.direction();
        let distance = atmosphere_exit(ro, d);
        let ds = distance / 24.;
        let mu = d.dot(sun);
        let pr = 3. * (1. + mu * mu) / (16. * PI);
        let pm = hg(mu, 0.76);
        let br = v3(5.8e-6, 13.5e-6, 33.1e-6);
        let bm = 2e-6 * self.turbidity.max(1.);
        let mut odr = 0.;
        let mut odm = 0.;
        let mut out = Vec3::ZERO;
        for i in 0..24 {
            let p = ro + d * ((i as f32 + 0.5) * ds);
            let h = (p.length() - EARTH).max(0.);
            let dr = (-h / 8000.).exp();
            let dm = (-h / 1200.).exp();
            odr += dr * ds * 0.5;
            odm += dm * ds * 0.5;
            let eye_tr = exp3(-(br * odr + Vec3::splat(bm * 1.1 * odm)));
            let sun_tr = sun_transmittance(p, sun, self.turbidity);
            out = out
                + mul3(
                    mul3(eye_tr, sun_tr),
                    br * (dr * pr) + Vec3::splat(bm * dm * pm),
                ) * ds
                    * 20.;
            odr += dr * ds * 0.5;
            odm += dm * ds * 0.5;
        }
        let day = ((sun.y + 0.12) / 0.25).clamp(0., 1.);
        let diffuse =
            v3(0.018, 0.035, 0.075) * day * (1. + self.ground_albedo.dot(Vec3::splat(1. / 3.)));
        let night = v3(0.0002, 0.00035, 0.0008);
        let clear = out + diffuse + night;
        // CIE-style overcast luminance distribution, an artistic cloud closure.
        let cloud = Vec3::splat((0.15 + 0.6 * day) * (1. + 2. * d.y) / 3.);
        (clear * (1. - self.overcast) + cloud * self.overcast) * self.intensity
    }
    pub fn bake(&self, width: u32, height: u32) -> EnvironmentMap {
        let ground = self.ground_radiance();
        let len = (width as usize).checked_mul(height as usize).expect("sky dimensions overflow");
        let mut pixels = vec![Vec3::ZERO; len];
        let fill = |start: usize, rows: &mut [Vec3]| {
            // Ground texels at a given longitude see the same horizon.
            // Keep the original normalization and only reuse identical rays.
            let mut horizon = std::collections::HashMap::new();
            for (offset, pixel) in rows.iter_mut().enumerate() {
                let index = start + offset;
                let y = index / width as usize;
                let x = index % width as usize;
                let theta = PI * (y as f32 + 0.5) / height as f32;
                let phi = TAU * (x as f32 + 0.5) / width as f32;
                let d = v3(theta.sin() * phi.sin(), theta.cos(), theta.sin() * phi.cos());
                *pixel = if d.y >= 0. {
                    self.sky_radiance(d)
                } else {
                    let h = v3(d.x, 0., d.z).normalize();
                    let key = (h.x.to_bits(), h.z.to_bits());
                    if horizon.len() >= 1024 { horizon.clear(); }
                    let color = *horizon.entry(key).or_insert_with(|| self.sky_radiance(h));
                    self.below_horizon(d, ground, color)
                };
            }
        };
        let workers = if pixels.len() < 4096 || cfg!(target_family = "wasm") {
            1
        } else {
            std::thread::available_parallelism().map_or(1, |n| n.get().min(4))
        };
        if workers == 1 {
            fill(0, &mut pixels);
        } else {
            // Give each worker both sky and ground. The horizon cache makes
            // the lower hemisphere much cheaper than the upper one.
            let half = pixels.len() / 2;
            let (upper, lower) = pixels.split_at_mut(half);
            let chunk = lower.len().div_ceil(workers);
            std::thread::scope(|scope| {
                let bands = upper.chunks_mut(chunk).zip(lower.chunks_mut(chunk));
                for (i, (sky, floor)) in bands.enumerate() {
                    let mut render = move || {
                        fill(i * chunk, sky);
                        fill(half + i * chunk, floor);
                    };
                    if i + 1 == workers {
                        render();
                    } else {
                        scope.spawn(render);
                    }
                }
            });
        }
        EnvironmentMap {
            width,
            height,
            pixels,
            visible: self.visible,
            ..EnvironmentMap::default()
        }
    }
}
const EARTH: f32 = 6_360_000.;
fn atmosphere_exit(ro: Vec3, d: Vec3) -> f32 {
    let b = ro.dot(d);
    let c = ro.dot(ro) - (EARTH + 80_000.).powi(2);
    (-b + (b * b - c).max(0.).sqrt()).max(0.)
}
fn sun_transmittance(p: Vec3, d: Vec3, turbidity: f32) -> Vec3 {
    let b = p.dot(d);
    let c = p.dot(p) - EARTH * EARTH;
    if b < 0. && b * b > c {
        return Vec3::ZERO;
    }
    let ds = atmosphere_exit(p, d) / 12.;
    let mut r = 0.;
    let mut m = 0.;
    for i in 0..12 {
        let h = ((p + d * ((i as f32 + 0.5) * ds)).length() - EARTH).max(0.);
        r += (-h / 8000.).exp() * ds;
        m += (-h / 1200.).exp() * ds;
    }
    exp3(-(v3(5.8e-6, 13.5e-6, 33.1e-6) * r + Vec3::splat(2e-6 * turbidity.max(1.) * 1.1 * m)))
}
fn exp3(v: Vec3) -> Vec3 {
    v3(v.x.exp(), v.y.exp(), v.z.exp())
}
fn mul3(a: Vec3, b: Vec3) -> Vec3 {
    v3(a.x * b.x, a.y * b.y, a.z * b.z)
}
pub fn hg(cos_theta: f32, g: f32) -> f32 {
    (1. - g * g) / (4. * PI * (1. + g * g - 2. * g * cos_theta).max(1e-8).powf(1.5))
}

/// Only a checked environment can create one. Sharing the read-only buffer
/// cannot introduce negative or non-finite pixels after validation.
#[derive(Clone, Debug)]
pub struct SharedPixels(std::sync::Arc<[Vec3]>);

impl SharedPixels {
    pub fn as_arc(&self) -> &std::sync::Arc<[Vec3]> {
        &self.0
    }
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(default)]
pub struct EnvironmentMap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<Vec3>,
    /// Validated immutable pixel storage shared across frames. When present and
    /// `pixels` is empty, cloning, validation, and identity checks are O(1).
    #[serde(skip)]
    pub shared_pixels: Option<SharedPixels>,
    pub rotation: f32,
    pub intensity: f32,
    pub visible: bool,
    /// The [`World::programs`] row of a sky painted as a program, or 0. The
    /// pixels then stand for it in the light it gives.
    #[serde(skip)]
    pub program: u32,
}
// The backing store is a runtime detail. Keep the existing wire format even
// when the native viewer has moved the pixels out of the inline vector.
impl serde::Serialize for EnvironmentMap {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut map = serializer.serialize_struct("EnvironmentMap", 6)?;
        map.serialize_field("width", &self.width)?;
        map.serialize_field("height", &self.height)?;
        map.serialize_field("pixels", self.pixel_slice())?;
        map.serialize_field("rotation", &self.rotation)?;
        map.serialize_field("intensity", &self.intensity)?;
        map.serialize_field("visible", &self.visible)?;
        map.end()
    }
}
impl Default for EnvironmentMap {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            pixels: vec![],
            shared_pixels: None,
            rotation: 0.,
            intensity: 1.,
            visible: true,
            program: 0,
        }
    }
}
impl EnvironmentMap {
    /// Dynamic row of the six-row world header. These controls leave the
    /// pixel array and its normalized sampling distribution unchanged.
    pub fn packed_controls(&self) -> [f32; 4] {
        [self.rotation.to_radians(), self.intensity, if self.visible { 1. + self.program as f32 } else { 0. }, 6.]
    }

    /// Active linear HDR pixel slice (inline `pixels` if populated, else `shared_pixels`).
    pub fn pixel_slice(&self) -> &[Vec3] {
        if !self.pixels.is_empty() {
            &self.pixels
        } else {
            self.shared_pixels.as_ref().map_or(&[], |pixels| &pixels.0)
        }
    }
    /// Validate once and move pixels into immutable shared storage so repeated
    /// frames clone and validate in O(1) without copying megabytes of HDR data.
    pub fn into_shared(mut self) -> Result<Self, String> {
        self.validate()?;
        if !self.pixels.is_empty() {
            let pixels = std::mem::take(&mut self.pixels);
            self.shared_pixels = Some(SharedPixels(std::sync::Arc::from(pixels)));
        }
        Ok(self)
    }
    /// HDR/RGBE, EXR and grayscale/PNG sources use the same linear float contract.
    pub fn load(path: impl AsRef<std::path::Path>) -> Result<Self, String> {
        Self::load_with_dimensions(path).map(|(map, _)| map)
    }
    /// Admission retains source dimensions even when the lighting map is capped.
    pub fn load_with_dimensions(
        path: impl AsRef<std::path::Path>,
    ) -> Result<(Self, [u32; 2]), String> {
        let decoded = image::ImageReader::open(path)
            .map_err(|e| e.to_string())?
            .with_guessed_format()
            .map_err(|e| e.to_string())?
            .decode()
            .map_err(|e| e.to_string())?;
        let dimensions = [decoded.width(), decoded.height()];
        let floating = matches!(
            decoded,
            image::DynamicImage::ImageRgb32F(_) | image::DynamicImage::ImageRgba32F(_)
        );
        let mut image = decoded.into_rgb32f();
        if !floating {
            for p in image.pixels_mut() {
                for value in &mut p.0 {
                    *value = if *value <= 0.04045 {
                        *value / 12.92
                    } else {
                        ((*value + 0.055) / 1.055).powf(2.4)
                    };
                }
            }
        }
        // Bound both the HDR pixels and their CDF on a 16 GB machine. The
        // prepared packet also contains geometry and instance rows.
        let scale = (2048. / image.width() as f32)
            .min(1024. / image.height() as f32)
            .min(1.);
        let image = if scale < 1. {
            image::imageops::resize(
                &image,
                (image.width() as f32 * scale).round().max(1.) as u32,
                (image.height() as f32 * scale).round().max(1.) as u32,
                image::imageops::FilterType::Triangle,
            )
        } else {
            image
        };
        let (width, height) = image.dimensions();
        let map = Self {
            width,
            height,
            pixels: image.pixels().map(|p| v3(p[0], p[1], p[2])).collect(),
            ..Self::default()
        };
        map.validate()?;
        Ok((map, dimensions))
    }
    pub fn validate(&self) -> Result<(), String> {
        let pixels = self.pixel_slice();
        if self.width == 0
            || self.height == 0
            || self.width > 2048
            || self.height > 1024
            || pixels.len() != self.width as usize * self.height as usize
        {
            return Err(
                "environment map must contain width × height pixels, at most 2048 × 1024".into(),
            );
        }
        if !self.rotation.is_finite() || !self.intensity.is_finite() || self.intensity < 0. {
            return Err("environment pixels and intensity must be finite and nonnegative".into());
        }
        // Pixels in `shared_pixels` were validated once on `into_shared()` and
        // are immutable; only inline `pixels` need per-element validation.
        if !self.pixels.is_empty()
            && self
                .pixels
                .iter()
                .any(|p| p.to_array().iter().any(|v| !v.is_finite() || *v < 0.))
        {
            return Err("environment pixels and intensity must be finite and nonnegative".into());
        }
        Ok(())
    }
    pub fn solid_angle(&self, i: usize) -> f64 {
        let y = i / self.width as usize;
        let a = std::f64::consts::PI * y as f64 / self.height as f64;
        let b = std::f64::consts::PI * (y + 1) as f64 / self.height as f64;
        std::f64::consts::TAU / self.width as f64 * (a.cos() - b.cos())
    }
    /// CDF and O(1) Vose alias table are accumulated in f64; a small uniform
    /// mixture preserves support in very dark texels. Sampling is uniform in
    /// solid angle within each texel.
    pub fn distribution(&self) -> Vec<[f32; 4]> {
        let mut out = Vec::with_capacity(self.pixel_slice().len());
        self.append_distribution_into(&mut out);
        out
    }

    /// Append the CDF and Vose alias table directly into `out`, reusing a
    /// single f64 weight buffer and a dual-ended u32 worklist instead of
    /// allocating seven full-resolution temporary vectors (~120 MB saved for a
    /// 2048x1024 HDRI) with bit-identical f32 output.
    pub(crate) fn append_distribution_into(&self, out: &mut Vec<[f32; 4]>) {
        let pixels = self.pixel_slice();
        let n = pixels.len();
        if n == 0 {
            return;
        }
        debug_assert!(u32::try_from(n).is_ok());
        let mut weights: Vec<f64> = pixels
            .iter()
            .enumerate()
            .map(|(i, p)| p.dot(v3(0.2126, 0.7152, 0.0722)) as f64 * self.solid_angle(i))
            .collect();
        let energy = weights.iter().sum::<f64>();
        for (i, w) in weights.iter_mut().enumerate() {
            let sa = self.solid_angle(i);
            *w = if energy > 0. {
                0.99 * *w / energy + 0.01 * sa / (4. * std::f64::consts::PI)
            } else {
                sa / (4. * std::f64::consts::PI)
            };
        }
        let total = weights.iter().sum::<f64>().max(1e-30);
        let base = out.len();
        out.reserve(n);
        let mut cdf = 0.;
        for (i, &w) in weights.iter().enumerate() {
            cdf += w / total;
            out.push([
                (if i + 1 == n { 1. } else { cdf }) as f32,
                (w / total / self.solid_angle(i)) as f32,
                1.0,
                (i + 1) as f32,
            ]);
        }
        // Convert weights in-place to scaled probabilities and partition into
        // a single dual-ended LIFO worklist: small grows from 0 upward, large
        // grows from n downward. Pop order matches two separate Vec stacks.
        for w in &mut weights {
            *w = (*w / total) * n as f64;
        }
        let mut work = vec![0u32; n];
        let mut small_len = 0usize;
        let mut large_start = n;
        for (i, &s) in weights.iter().enumerate() {
            if s < 1.0 {
                work[small_len] = i as u32;
                small_len += 1;
            } else {
                large_start -= 1;
                work[large_start] = i as u32;
            }
        }
        while small_len > 0 && large_start < n {
            small_len -= 1;
            let s = work[small_len] as usize;
            let l = work[large_start] as usize;
            large_start += 1;
            out[base + s][2] = weights[s].clamp(0.0, 1.0) as f32;
            out[base + s][3] = (l + 1) as f32;
            weights[l] = (weights[l] + weights[s]) - 1.0;
            if weights[l] < 1.0 {
                work[small_len] = l as u32;
                small_len += 1;
            } else {
                large_start -= 1;
                work[large_start] = l as u32;
            }
        }
    }
}
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Atmosphere {
    /// Extinction per scene unit at base_height. Zero disables global fog.
    pub density: f32,
    pub color: Vec3,
    pub anisotropy: f32,
    pub base_height: f32,
    pub height_falloff: f32,
    /// Radius of the finite camera-centered global atmosphere, in scene units.
    /// All continuation and shadow rays use this same boundary. Local volumes
    /// retain their own bounds and are not truncated by this radius.
    pub distance: f32,
}
impl Default for Atmosphere {
    fn default() -> Self {
        Self {
            density: 0.,
            color: Vec3::splat(0.9),
            anisotropy: 0.,
            base_height: 0.,
            height_falloff: 0.,
            distance: 10000.,
        }
    }
}
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeShape {
    Box,
    Sphere,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Volume {
    pub shape: VolumeShape,
    pub center: Vec3,
    /// Box half extents; for spheres, size.x is the radius.
    pub size: Vec3,
    pub density: f32,
    /// Single-scattering albedo (0..1).
    pub color: Vec3,
    pub anisotropy: f32,
}
/// Optional heterogeneous density & emission parameters for a local [`Volume`].
#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct VolumeNoise {
    /// World-space frequency of 3-octave 3D fBm density modulation (`0` = homogeneous).
    pub noise_scale: f32,
    /// Modulation depth in `[0, 1]`. Peak density remains bounded by `Volume::density`.
    pub noise_amp: f32,
    /// Smooth radial/box boundary feathering in `[0, 1]` (`0` = hard bounds).
    pub edge_softness: f32,
    /// Volumetric blackbody/glow emission multiplier scaled by local density and `color`.
    pub emission: f32,
}
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AdaptiveSampling {
    pub enabled: bool,
    pub min_samples: u32,
    pub relative_error: f32,
    pub absolute_error: f32,
}
impl Default for AdaptiveSampling {
    fn default() -> Self {
        Self {
            enabled: false,
            min_samples: 64,
            relative_error: 0.025,
            absolute_error: 0.001,
        }
    }
}
/// Split GPU representation of [`World::pack`] that borrows HDRI pixels
/// instead of duplicating `[Vec3]` into a separate `[f32; 4]` vector (~32 MB
/// saved for a 2048x1024 HDRI during scene upload).
pub struct PackedWorldParts<'a> {
    pub header: [[f32; 4]; 6],
    /// Borrowed HDRI pixels (`World::hdri`), or empty when using `baked_pixels`.
    pub borrowed_pixels: &'a [Vec3],
    /// Owned pixels baked from `World::sky` (empty when `World::hdri` is used).
    pub baked_pixels: Vec<Vec3>,
    /// Packed `[distribution..., volumes..., light_cdf..., light_tree...]` rows.
    pub tail: Vec<[f32; 4]>,
}

impl<'a> PackedWorldParts<'a> {
    pub fn pixels(&self) -> &[Vec3] {
        if !self.borrowed_pixels.is_empty() {
            self.borrowed_pixels
        } else {
            &self.baked_pixels
        }
    }

    pub fn total_vec4s(&self) -> usize {
        6 + self.pixels().len() + self.tail.len()
    }
}

impl World {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(m) = &self.hdri {
            m.validate()?;
        }
        if let Some(s) = self.sky {
            if [
                s.elevation,
                s.azimuth,
                s.turbidity,
                s.intensity,
                s.sun_intensity,
                s.sun_radius,
                s.overcast,
            ]
            .iter()
            .any(|x| !x.is_finite())
                || !(-90. ..=90.).contains(&s.elevation)
                || !(1. ..=10.).contains(&s.turbidity)
                || !(0.05..=10.).contains(&s.sun_radius)
                || s.intensity < 0.
                || s.sun_intensity < 0.
                || !color_valid(s.ground_albedo)
                || !(0. ..=1.).contains(&s.overcast)
            {
                return Err("invalid sky parameters".into());
            }
        }
        let a = self.atmosphere;
        if self.volumes.len() > 32
            || !a.density.is_finite()
            || a.density < 0.
            || !a.height_falloff.is_finite()
            || a.height_falloff < 0.
            || !a.distance.is_finite()
            || a.distance <= 0.
            || !a.base_height.is_finite()
            || !a.anisotropy.is_finite()
            || a.anisotropy.abs() > 0.95
            || !color_valid(a.color)
        {
            return Err("invalid atmosphere (maximum 32 local volumes)".into());
        }
        for (i, v) in self.volumes.iter().enumerate() {
            if !v.density.is_finite()
                || v.density < 0.
                || !v.anisotropy.is_finite()
                || v.anisotropy.abs() > 0.95
                || !color_valid(v.color)
                || v.size.to_array().iter().any(|x| !x.is_finite() || *x <= 0.)
                || v.center.to_array().iter().any(|x| !x.is_finite())
            {
                return Err("invalid fog volume".into());
            }
            if self.volume_grids.get(i).and_then(Option::as_ref).is_some_and(|g| !matches!(v.shape, VolumeShape::Box) || !g.valid()) {
                return Err("invalid volume grid".into());
            }
            if let Some(n) = self.volume_noise.get(i) {
                if !n.noise_scale.is_finite()
                    || n.noise_scale < 0.
                    || !n.noise_amp.is_finite()
                    || !(0. ..=1.).contains(&n.noise_amp)
                    || !n.edge_softness.is_finite()
                    || !(0. ..=1.).contains(&n.edge_softness)
                    || !n.emission.is_finite()
                    || n.emission < 0.
                {
                    return Err("invalid volume noise parameters".into());
                }
            }
        }
        if self.adaptive.min_samples < 4
            || !self.adaptive.relative_error.is_finite()
            || self.adaptive.relative_error < 0.
            || !self.adaptive.absolute_error.is_finite()
            || self.adaptive.absolute_error < 0.
        {
            return Err("invalid adaptive sampling".into());
        }
        Ok(())
    }
    pub fn sun(&self) -> Option<GpuLight> {
        self.sky.as_ref().and_then(Sky::sun)
    }
    /// Trailer version 1. Offsets are relative to the trailer, measured in vec4s.
    /// Header: magic/version/mapW/mapH; map rotation/intensity/visible/mapOffset;
    /// fog color/density; g/base/falloff/distance; volumesOffset/count/lightCDF/0;
    /// adaptive enabled/min/relative/absolute. Then pixels, CDF, volumes, lights.
    pub fn pack(&self, lights: &[GpuLight]) -> Vec<[f32; 4]> {
        let parts = self.pack_parts(lights);
        let mut data = Vec::with_capacity(parts.total_vec4s());
        data.extend_from_slice(&parts.header);
        data.extend(parts.pixels().iter().map(|p| p.to4(0.)));
        data.extend_from_slice(&parts.tail);
        data
    }

    /// Streamable variant of [`Self::pack`] that avoids copying HDRI pixels into
    /// a transient 32 MB `[f32; 4]` buffer on the CPU. Reassembling
    /// `[header, pixels.map(|p| p.to4(0.)), tail]` is bit-identical to [`Self::pack`].
    pub fn pack_parts(&self, lights: &[GpuLight]) -> PackedWorldParts<'_> {
        let baked = if self.hdri.is_none() {
            self.sky.map(|s| s.bake(128, 64))
        } else {
            None
        };
        let map = self.hdri.as_ref().or(baked.as_ref());
        let a = self.atmosphere;
        let map_len = map.map_or(0, |m| m.pixel_slice().len());
        let mut header = [[0.; 4]; 6];
        header[0] = [
            735_031.,
            1.,
            map.map_or(0., |m| m.width as f32),
            map.map_or(0., |m| m.height as f32),
        ];
        header[1] = map.map_or([0., 1., 0., 6.], EnvironmentMap::packed_controls);
        header[2] = a.color.to4(a.density);
        header[3] = [a.anisotropy, a.base_height, a.height_falloff, a.distance];
        let s = self.adaptive;
        header[5] = [
            u32::from(s.enabled) as f32,
            s.min_samples as f32,
            s.relative_error,
            s.absolute_error,
        ];
        let tail_base = 6 + map_len;
        let has_links = !lights.is_empty() && self.light_link_masks.iter().any(|&m| (m & 0x00ff_ffff) != 0);
        let mat_group_count = if has_links { self.material_light_groups.len() } else { 0 };
        let link_rows = if has_links {
            1 + lights.len().div_ceil(4) + mat_group_count.div_ceil(4)
        } else {
            0
        };
        let tail_cap = map_len + self.volumes.len() * 4 + self.programs.len() + link_rows + light_distribution_rows(lights.len());
        let mut tail = Vec::with_capacity(tail_cap);
        if let Some(m) = map {
            m.append_distribution_into(&mut tail);
        }
        header[4] = [(tail_base + tail.len()) as f32, self.volumes.len() as f32, 0., 0.];
        // From the volumes' first row, as an upload may move them all.
        let mut grid_at = self.volumes.len() * 4 + self.programs.len();
        for (i, v) in self.volumes.iter().enumerate() {
            let mut n = self.volume_noise.get(i).copied().unwrap_or_default();
            let grid = self.volume_grids.get(i).and_then(Option::as_ref);
            if let Some(g) = grid {
                // Where the cells start, how many each way (a minus: tinted).
                let depth = g.dims[2] as f32;
                n.noise_scale = grid_at as f32;
                n.noise_amp = (g.dims[0] | g.dims[1] << 10) as f32;
                n.edge_softness = if g.color.is_empty() { depth } else { -depth };
                grid_at += g.rows();
            }
            tail.extend([
                v.center.to4(match v.shape {
                    VolumeShape::Box if grid.is_some() => 2.,
                    VolumeShape::Box => 0.,
                    VolumeShape::Sphere => 1.,
                }),
                v.size.to4(v.density),
                v.color.to4(v.anisotropy),
                [n.noise_scale, n.noise_amp, n.edge_softness, n.emission],
            ]);
        }
        tail.extend_from_slice(&self.programs);
        for g in self.volume_grids.iter().take(self.volumes.len()).flatten() {
            tail.extend(g.blocks().chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]));
            if g.color.is_empty() {
                tail.extend(g.density.chunks(4).map(|c| std::array::from_fn(|k| c.get(k).copied().unwrap_or(0.))));
            } else {
                tail.extend(g.density.iter().zip(&g.color).map(|(d, c)| c.to4(*d)));
            }
        }
        if has_links {
            header[0][1] = (1 + tail_base + tail.len()) as f32;
            tail.push([lights.len() as f32, mat_group_count as f32, 0., 0.]);
            for chunk in (0..lights.len()).step_by(4) {
                let mut row = [0.; 4];
                for lane in 0..4 {
                    let li = chunk + lane;
                    if li < lights.len() {
                        row[lane] = (self.light_link_masks.get(li).copied().unwrap_or(0) & 0x00ff_ffff) as f32;
                    }
                }
                tail.push(row);
            }
            for chunk in (0..mat_group_count).step_by(4) {
                let mut row = [0.; 4];
                for lane in 0..4 {
                    let mi = chunk + lane;
                    if mi < mat_group_count {
                        row[lane] = (self.material_light_groups[mi] & 0x00ff_ffff) as f32;
                    }
                }
                tail.push(row);
            }
        }
        let cdf_tail_idx = tail.len();
        header[4][2] = (tail_base + cdf_tail_idx) as f32;
        if let Some(tree_base) = append_light_distribution(&mut tail, lights, tail_base) {
            header[4][3] = tree_base as f32;
        }
        let borrowed_pixels = self.hdri.as_ref().map_or(&[][..], EnvironmentMap::pixel_slice);
        let baked_pixels = baked.map_or_else(Vec::new, |m| m.pixels);
        PackedWorldParts {
            header,
            borrowed_pixels,
            baked_pixels,
            tail,
        }
    }
}
fn color_valid(p: Vec3) -> bool {
    p.to_array()
        .iter()
        .all(|v| v.is_finite() && (0. ..=1.).contains(v))
}
/// CDF entries, three rows per node in the optional binary light tree, and
/// the tables that follow it (light_table.rs).
pub fn light_distribution_rows(count: usize) -> usize {
    count + if count > 8 { (2 * count - 1) * 3 + crate::light_table::rows(count) } else { 0 }
}

pub fn light_power(l: &GpuLight) -> f64 {
    let lum =
        (l.radiance[0] * 0.2126 + l.radiance[1] * 0.7152 + l.radiance[2] * 0.0722).max(0.) as f64;
    let area = match l.pos[3] as u32 {
        0 => l.u[3].abs(),
        3 => TAU * (1. - l.u[0]),
        _ => 4. * PI * l.u[0] * l.u[0],
    };
    lum * area as f64
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sharing_environment_pixels_preserves_wire_data_and_validation() {
        let map = EnvironmentMap {
            width: 1, height: 1, pixels: vec![v3(4., 1., 0.5)], ..Default::default()
        };
        let wire = serde_json::to_string(&map).unwrap();
        let mut shared = map.into_shared().unwrap();
        let copy = shared.clone();
        assert_eq!(shared.pixel_slice().as_ptr(), copy.pixel_slice().as_ptr());
        assert_eq!(serde_json::to_string(&shared).unwrap(), wire);
        let restored: EnvironmentMap = serde_json::from_str(&wire).unwrap();
        assert_eq!(restored.pixel_slice(), shared.pixel_slice());
        shared.pixels.push(v3(-1., 0., 0.));
        assert!(shared.validate().is_err());
        assert!(copy.validate().is_ok());
    }

    #[test]
    fn retained_image_paths_decode_by_content_and_keep_linear_hdr_values() {
        let root = std::env::temp_dir().join(format!("pm-studio-env-image-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let png = root.join("retained-ldr.bin");
        image::RgbImage::from_pixel(1, 1, image::Rgb([128, 128, 128]))
            .save_with_format(&png, image::ImageFormat::Png)
            .unwrap();
        let map = EnvironmentMap::load(&png).unwrap();
        assert!(
            (map.pixels[0].x - 0.2158605).abs() < 0.00001,
            "sRGB PNG must become linear radiance"
        );
        let hdr = root.join("retained-hdr.bin");
        std::fs::write(
            &hdr,
            b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 1\n\x80\x40\x20\x83",
        )
        .unwrap();
        let map = EnvironmentMap::load(&hdr).unwrap();
        assert_eq!(
            map.pixels[0],
            v3(4., 2., 1.),
            "floating HDR must keep energy above one"
        );
        let large = root.join("large.bin");
        image::RgbImage::from_pixel(2050, 2, image::Rgb([0, 0, 0]))
            .save_with_format(&large, image::ImageFormat::Png)
            .unwrap();
        let (map, dimensions) = EnvironmentMap::load_with_dimensions(&large).unwrap();
        assert_eq!(dimensions, [2050, 2]);
        assert_eq!(map.width, 2048);
    }
    #[test]
    fn sky_is_finite_nonnegative_and_sun_is_small() {
        for name in [
            "clear-noon",
            "golden-hour",
            "overcast",
            "blue-hour",
            "night",
        ] {
            let s = Sky::preset(name).unwrap();
            let map = s.bake(32, 16);
            map.validate().unwrap();
            if let Some(l) = s.sun() {
                assert!(l.u[0] > 0.9999);
                assert!(l.radiance.iter().all(|x| x.is_finite()));
            }
            assert!(map.pixels.iter().any(|p| p.length() > 0.));
        }
        let s = Sky::default();
        let c = s.radiance(Vec3::Y);
        assert!(c.z > c.x, "Rayleigh sky must be blue: {c:?}");
    }
    #[test]
    fn baked_sky_matches_independent_rays_across_the_horizon() {
        for (width, height, elevation) in [(128, 64, 14.), (127, 63, -2.), (7, 5, 65.)] {
            let sky = Sky { elevation, azimuth: -79., overcast: 0.31, ..Default::default() };
            let baked = sky.bake(width, height);
            let ground = sky.ground_radiance();
            assert_eq!(baked.pixels.len(), (width * height) as usize);
            for y in 0..height {
                let theta = PI * (y as f32 + 0.5) / height as f32;
                for x in 0..width {
                    let phi = TAU * (x as f32 + 0.5) / width as f32;
                    let dir = v3(theta.sin() * phi.sin(), theta.cos(), theta.sin() * phi.cos());
                    let reference = sky.with_ground(dir, ground);
                    let actual = baked.pixels[(y * width + x) as usize];
                    assert_eq!(actual.to_array().map(f32::to_bits),
                               reference.to_array().map(f32::to_bits), "pixel {x},{y}");
                }
            }
        }
        assert!(Sky::default().bake(0, 8).pixels.is_empty());
    }
    #[test]
    fn sky_ground_energy_horizon_and_portable_parity() {
        let s = Sky::default();
        let p = s.bake(8, 4).pixels[24];
        // Same texel checked in environment.test.ts, allowing f32 atmosphere math.
        assert!(
            (p - v3(0.88669, 0.85869, 0.76560)).length() < 0.005,
            "{p:?}"
        );
        let no_sun = Sky {
            sun_intensity: 0.,
            ..s
        }
        .bake(8, 4)
        .pixels[24];
        assert!(p.x > no_sun.x * 5.);
        let cloud = Sky {
            overcast: 1.,
            sun_intensity: 0.,
            ..s
        }
        .bake(8, 4)
        .pixels[24];
        assert!((cloud.x - 0.12032).abs() < 0.0001);
        let colored = Sky {
            ground_albedo: v3(0.6, 0.1, 0.02),
            ..s
        }
        .bake(8, 4)
        .pixels[24];
        assert!(colored.x / colored.z > 10.);
        let doubled = Sky { intensity: 2., ..s }.bake(8, 4).pixels[24];
        assert!((doubled - p * 2.).length() < 1e-5);
        let above = s.radiance(v3(1., 0.00001, 0.).normalize());
        let below = s.radiance(v3(1., -0.00001, 0.).normalize());
        assert!(
            (above - below).length() < 0.005,
            "horizon {above:?} {below:?}"
        );
        let night = Sky {
            elevation: -20.,
            sun_intensity: 0.,
            ..s
        }
        .bake(8, 4)
        .pixels[24];
        assert!(night.x < p.x / 100.);
    }
    #[test]
    fn changing_sun_disc_size_keeps_integrated_power() {
        let a = Sky {
            sun_radius: 0.1,
            ..Default::default()
        }
        .sun()
        .unwrap();
        let b = Sky {
            sun_radius: 1.,
            ..Default::default()
        }
        .sun()
        .unwrap();
        assert!((light_power(&a) / light_power(&b) - 1.).abs() < 1e-4);
    }
    #[test]
    fn map_pdf_integrates_to_one_including_poles() {
        let mut m = EnvironmentMap {
            width: 16,
            height: 8,
            pixels: vec![Vec3::splat(1.); 128],
            ..Default::default()
        };
        m.pixels[7] = Vec3::splat(10000.);
        let d = m.distribution();
        let integral: f64 = d
            .iter()
            .enumerate()
            .map(|(i, p)| p[1] as f64 * m.solid_angle(i))
            .sum();
        assert!((integral - 1.).abs() < 1e-6);
        assert_eq!(d.last().unwrap()[0], 1.);
        assert!(
            (m.pixels
                .iter()
                .enumerate()
                .map(|(i, _)| m.solid_angle(i))
                .sum::<f64>()
                - 4. * std::f64::consts::PI)
                .abs()
                < 1e-12
        );
    }
    #[test]
    fn hg_normalizes_and_has_expected_forward_mean() {
        for g in [-0.8, 0., 0.8] {
            let n = 100000;
            let mut sum = 0.;
            let mut mean = 0.;
            for i in 0..n {
                let mu = -1. + 2. * (i as f32 + 0.5) / n as f32;
                let p = hg(mu, g) * 4. * PI / n as f32;
                sum += p;
                mean += p * mu;
            }
            assert!((sum - 1.).abs() < 0.001);
            assert!((mean - g).abs() < 0.001);
        }
    }
    #[test]
    fn light_distribution_preserves_power_ratios() {
        let a = GpuLight::sphere(Vec3::ZERO, 1., Vec3::splat(1.));
        let b = GpuLight::sphere(Vec3::ZERO, 1., Vec3::splat(9.));
        let p = World::default().pack(&[a, b]);
        let at = p[4][2] as usize;
        assert!((p[at][1] - 0.1).abs() < 1e-5);
        assert_eq!(p[at + 1][0], 1.);
    }
    #[test]
    fn old_world_defaults_roundtrip_and_rejects_invalid_data() {
        let w: World = serde_json::from_str("{}").unwrap();
        w.validate().unwrap();
        assert_eq!(w.pack(&[])[0][0], 735031.);
        let mut w = w;
        w.atmosphere.density = -1.;
        assert!(w.validate().is_err());
    }

    #[test]
    fn in_place_distribution_and_pack_parts_are_bit_identical() {
        let mut pixels = Vec::with_capacity(32 * 16);
        for y in 0..16 {
            for x in 0..32 {
                let r = ((x * 13 + y * 7) % 29) as f32 * 0.25;
                let g = if x == 5 && y == 3 { 400.0 } else { (y as f32 + 0.5) * 0.1 };
                let b = ((x ^ y) as f32) * 0.05;
                pixels.push(v3(r, g, b));
            }
        }
        let hdri = EnvironmentMap {
            width: 32,
            height: 16,
            pixels,
            rotation: 17.5,
            intensity: 1.75,
            visible: true,
            ..Default::default()
        };
        // Reference Vose alias table with separate stacks.
        let raw: Vec<f64> = hdri
            .pixels
            .iter()
            .enumerate()
            .map(|(i, p)| p.dot(v3(0.2126, 0.7152, 0.0722)) as f64 * hdri.solid_angle(i))
            .collect();
        let energy = raw.iter().sum::<f64>();
        let weights: Vec<f64> = raw
            .iter()
            .enumerate()
            .map(|(i, w)| 0.99 * w / energy + 0.01 * hdri.solid_angle(i) / (4. * std::f64::consts::PI))
            .collect();
        let total = weights.iter().sum::<f64>().max(1e-30);
        let n = weights.len();
        let mut scaled: Vec<f64> = weights.iter().map(|w| (*w / total) * n as f64).collect();
        let mut prob = vec![1.0f64; n];
        let mut alias: Vec<usize> = (0..n).collect();
        let (mut small, mut large) = (Vec::with_capacity(n), Vec::with_capacity(n));
        for (i, &s) in scaled.iter().enumerate() {
            if s < 1.0 { small.push(i); } else { large.push(i); }
        }
        while let (Some(s), Some(l)) = (small.pop(), large.pop()) {
            prob[s] = scaled[s];
            alias[s] = l;
            scaled[l] = (scaled[l] + scaled[s]) - 1.0;
            if scaled[l] < 1.0 { small.push(l); } else { large.push(l); }
        }
        let mut cdf = 0.;
        let expected: Vec<[f32; 4]> = weights
            .iter()
            .enumerate()
            .map(|(i, w)| {
                cdf += w / total;
                [
                    (if i + 1 == n { 1. } else { cdf }) as f32,
                    (w / total / hdri.solid_angle(i)) as f32,
                    prob[i].clamp(0.0, 1.0) as f32,
                    (alias[i] + 1) as f32,
                ]
            })
            .collect();
        let actual = hdri.distribution();
        assert_eq!(actual.len(), expected.len());
        for (i, (a, e)) in actual.iter().zip(&expected).enumerate() {
            for c in 0..4 {
                assert_eq!(a[c].to_bits(), e[c].to_bits(), "mismatch at texel {i} lane {c}");
            }
        }

        // Verify World::pack_parts reassembled matches World::pack bit-for-bit
        // including >8 lights (spatial light tree) and local fog volumes.
        let lights: Vec<GpuLight> = (0..12)
            .map(|i| GpuLight::sphere(v3(i as f32, 2.0, -(i as f32)), 0.5, Vec3::splat(i as f32 + 1.0)))
            .collect();
        let world = World {
            hdri: Some(hdri),
            volumes: vec![Volume {
                shape: VolumeShape::Box,
                center: v3(0., 1., 0.),
                size: v3(2., 2., 2.),
                density: 0.25,
                color: v3(0.8, 0.7, 0.6),
                anisotropy: 0.3,
            }],
            ..Default::default()
        };
        // A light-only edit writes the same suffix at both sides of the
        // tree threshold, including when volumes precede the light rows.
        for count in [0, 1, 8, 9, 12] {
            let lights = &lights[..count];
            let full = world.pack(lights);
            let start = full[4][2] as usize;
            let mut rows = Vec::new();
            let tree = append_light_distribution(&mut rows, lights, start);
            assert_eq!(tree.unwrap_or_default() as f32, full[4][3]);
            assert_eq!(rows.len(), light_distribution_rows(count));
            assert_eq!(rows, full[start..]);
        }
        let packed = world.pack(&lights);
        let parts = world.pack_parts(&lights);
        assert_eq!(parts.total_vec4s(), packed.len());
        assert!(parts.baked_pixels.is_empty());
        let mut reassembled = Vec::with_capacity(parts.total_vec4s());
        reassembled.extend_from_slice(&parts.header);
        reassembled.extend(parts.pixels().iter().map(|p| p.to4(0.)));
        reassembled.extend_from_slice(&parts.tail);
        assert_eq!(reassembled.len(), packed.len());
        for (i, (a, b)) in reassembled.iter().zip(&packed).enumerate() {
            for c in 0..4 {
                assert_eq!(a[c].to_bits(), b[c].to_bits(), "world pack mismatch row {i} lane {c}");
            }
        }
    }
}

/// Validate optional GPU trailers before accepting untrusted binary uploads.
pub fn validate_packed(data: &[[f32; 4]], light_count: usize) -> Result<(), String> {
    if data.is_empty() {
        return Ok(());
    }
    if data.len() < 6
        || data[0][0] != 735031.
        || !data[0][1].is_finite()
        || data[0][1].fract() != 0.
        || data[0][1] < 1.
    {
        return Err("invalid environment trailer header".into());
    }
    let integer = |v: f32, max: usize| -> Result<usize, String> {
        if !v.is_finite() || v < 0. || v.fract() != 0. || v > max as f32 {
            Err("invalid environment trailer offset/count".into())
        } else {
            Ok(v as usize)
        }
    };
    let w = integer(data[0][2], 2048)?;
    let h = integer(data[0][3], 1024)?;
    if (w == 0) != (h == 0) {
        return Err("invalid environment dimensions".into());
    }
    let pixels = w * h;
    let volumes = integer(data[4][1], 32)?;
    let volume_rows = 6 + pixels * 2;
    let mut volumes_end = volume_rows + volumes * 4;
    for i in 0..volumes {
        let at = volume_rows + i * 4;
        if data.get(at).is_some_and(|row| row[3] == 2.) {
            let row = *data.get(at + 3).ok_or("invalid volume grid")?;
            let (xy, z) = (integer(row[1], (1 << 20) - 1)?, integer(row[2].abs(), 1023)?);
            let cells = (xy & 1023) * (xy >> 10) * z;
            if cells == 0 || cells > VolumeGrid::MAX_CELLS || row[0] != (volumes_end - volume_rows) as f32 {
                return Err("invalid volume grid".into());
            }
            volumes_end += VolumeGrid::BLOCK_ROWS + if row[2] < 0. { cells } else { cells.div_ceil(4) };
        }
    }
    let link_rows = if data[0][1] > 1. {
        if light_count == 0
            || data[0][1] != (1 + volumes_end) as f32
            || volumes_end >= data.len()
        {
            return Err("invalid light link offset".into());
        }
        let ctrl = data[volumes_end];
        if ctrl[0] != light_count as f32 {
            return Err("invalid light link count".into());
        }
        let mat_groups = integer(ctrl[1], 1_048_576)?;
        1 + light_count.div_ceil(4) + mat_groups.div_ceil(4)
    } else {
        0
    };
    let cdf_base = volumes_end + link_rows;
    if data[1][3] != 6.
        || data[4][0] != (6 + pixels * 2) as f32
        || data[4][2] != cdf_base as f32
        || data.len()
            != cdf_base
                + if data[4][3] > 0. { light_distribution_rows(light_count) } else { light_count }
    {
        return Err("invalid environment trailer ranges".into());
    }
    if data.iter().flatten().any(|x| !x.is_finite())
        || data[2][3] < 0.
        || data[3][2] < 0.
        || data[3][3] <= 0.
        || data[3][0].abs() > 0.95
        || !color_valid(v3(data[2][0], data[2][1], data[2][2]))
    {
        return Err("invalid environment trailer values".into());
    }
    for (base, count) in [(6 + pixels, pixels), (data[4][2] as usize, light_count)] {
        let mut previous = 0.;
        for i in 0..count {
            let p = data[base + i];
            if p[0] < previous || p[0] > 1. || p[1] < 0. {
                return Err("invalid environment CDF".into());
            }
            previous = p[0];
        }
        if count > 0 && previous != 1. {
            return Err("environment CDF must end at one".into());
        }
    }
    if data[4][3] > 0. {
        if light_count <= 8 || data[4][3] != (cdf_base + light_count) as f32 {
            return Err("invalid light tree offset".into());
        }
        let base = data[4][3] as usize;
        let nodes = light_count * 2 - 1;
        for i in 0..nodes {
            let a = data[base + i * 3];
            let b = data[base + i * 3 + 1];
            let c = data[base + i * 3 + 2];
            let parent = integer(c[2], nodes - 1)?;
            if (i == 0 && parent != 0) || (i > 0 && parent >= i) {
                return Err("cyclic light tree parent".into());
            }
            if c[0] < 0. || c[1] < 0. {
                return Err("negative light tree power".into());
            }
            if integer(c[3], nodes)? <= i {
                return Err("cyclic light tree walk".into());
            }
            if b[3] < 0. {
                integer(a[3], light_count - 1)?;
            } else {
                let l = integer(a[3], nodes - 1)?;
                let r = integer(b[3], nodes - 1)?;
                if l <= i || r <= i {
                    return Err("cyclic light tree".into());
                }
            }
        }
        crate::light_table::validate(&data[base + nodes * 3..], light_count)?;
    }
    for i in 0..volumes {
        let at = data[4][0] as usize + i * 4;
        if data[at + 1][3] < 0.
            || data[at + 1][..3].iter().any(|x| *x <= 0.)
            || data[at + 2][3].abs() > 0.95
            || !color_valid(v3(data[at + 2][0], data[at + 2][1], data[at + 2][2]))
            || data[at + 3][0] < 0.
            || data[at][3] != 2.
                && (!(0. ..=1.).contains(&data[at + 3][1]) || !(0. ..=1.).contains(&data[at + 3][2]))
            || data[at + 3][3] < 0.
        {
            return Err("invalid packed volume".into());
        }
    }
    Ok(())
}

/// The light CDF, optional tree and tables are the last rows of every packed world.
/// Node links are relative to the tree, so the same routine can also emit
/// just the replacement rows when all environment data is already resident.
pub(crate) fn append_light_distribution(
    tail: &mut Vec<[f32; 4]>,
    lights: &[GpuLight],
    tail_base: usize,
) -> Option<usize> {
    let cdf_tail_idx = tail.len();
    let weights: Vec<f64> = lights.iter().map(|l| light_power(l).max(1e-12)).collect();
    let sum = weights.iter().sum::<f64>().max(1e-30);
    let mut cdf = 0.;
    for (i, w) in weights.iter().enumerate() {
        cdf += w / sum;
        tail.push([
            if i + 1 == weights.len() {
                1.
            } else {
                cdf as f32
            },
            (w / sum) as f32,
            0.,
            0.,
        ]);
    }
    append_light_tree_into(tail, lights, tail_base, cdf_tail_idx)
}

/// Balanced spatial light hierarchy. Each node stores bounds, finite/infinite
/// power, parent and the node after its branch. Leaf indices in the CDF allow
/// O(log N) reverse PMF lookup.
fn append_light_tree_into(
    data: &mut Vec<[f32; 4]>,
    lights: &[GpuLight],
    trailer_offset: usize,
    cdf: usize,
) -> Option<usize> {
    if lights.len() <= 8 {
        return None;
    }
    let base = data.len();
    fn bounds(l: &GpuLight) -> (Vec3, Vec3) {
        let p = v3(l.pos[0], l.pos[1], l.pos[2]);
        if l.pos[3] == 3. {
            return (Vec3::ZERO, Vec3::ZERO);
        }
        let r = if l.pos[3] == 0. {
            v3(
                l.u[0].abs() + l.v[0].abs(),
                l.u[1].abs() + l.v[1].abs(),
                l.u[2].abs() + l.v[2].abs(),
            )
        } else {
            Vec3::splat(l.u[0])
        };
        (p - r, p + r)
    }
    /// The way a panel shines, in 24 bits that a float holds exactly: an
    /// octahedron unfolded on a square, 1 to 4095 along each side. Zero for
    /// every other lamp, and for a panel without an area.
    fn facing(l: &GpuLight) -> f32 {
        let n = v3(l.u[0], l.u[1], l.u[2]).cross(v3(l.v[0], l.v[1], l.v[2]));
        let size = n.x.abs() + n.y.abs() + n.z.abs();
        if l.pos[3] != 0. || !(size > 1e-30 && size.is_finite()) {
            return 0.;
        }
        let (mut x, mut y) = (n.x / size, n.y / size);
        if n.z < 0. {
            (x, y) = ((1. - y.abs()).copysign(x), (1. - x.abs()).copysign(y));
        }
        let step = |a: f32| (a * 2047.).round() + 2048.;
        step(y) * 4096. + step(x)
    }
    fn build(
        data: &mut Vec<[f32; 4]>,
        lights: &[GpuLight],
        indices: &mut [usize],
        base: usize,
        cdf: usize,
        parent: usize,
    ) -> usize {
        let index = (data.len() - base) / 3;
        data.extend([[0.; 4]; 3]);
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        let mut finite = 0.;
        let mut infinite = 0.;
        for &i in indices.iter() {
            let (a, b) = bounds(&lights[i]);
            lo = lo.min(a);
            hi = hi.max(b);
            let p = light_power(&lights[i]).max(1e-12);
            if lights[i].pos[3] == 3. {
                infinite += p;
            } else {
                finite += p;
            }
        }
        let (left, right) = if indices.len() == 1 {
            data[cdf + indices[0]][2] = index as f32;
            (indices[0] as f32, -1. - facing(&lights[indices[0]]))
        } else {
            let extent = hi - lo;
            let axis = if extent.x >= extent.y && extent.x >= extent.z {
                0
            } else if extent.y >= extent.z {
                1
            } else {
                2
            };
            indices.sort_unstable_by(|&a, &b| {
                lights[a].pos[axis]
                    .total_cmp(&lights[b].pos[axis])
                    .then(a.cmp(&b))
            });
            let mid = indices.len() / 2;
            let (a, b) = indices.split_at_mut(mid);
            let left = build(data, lights, a, base, cdf, index);
            let right = build(data, lights, b, base, cdf, index);
            (left as f32, right as f32)
        };
        let at = base + index * 3;
        data[at] = lo.to4(left);
        data[at + 1] = hi.to4(right);
        // A left child follows its parent, so a walk down needs no stack: it
        // goes to the next node, or past all of a branch it does not want.
        let past = index + 2 * indices.len() - 1;
        data[at + 2] = [finite as f32, infinite as f32, parent as f32, past as f32];
        index
    }
    build(
        data,
        lights,
        &mut (0..lights.len()).collect::<Vec<_>>(),
        base,
        cdf,
        0,
    );
    crate::light_table::append(data, lights);
    Some(trailer_offset + base)
}

/// True only for a validated optional trailer carrying nonzero extinction.
pub fn packed_has_media(data: &[[f32; 4]], lights: usize, instances: usize) -> bool {
    let base = lights * 4 + instances * 9;
    if data.len() < base + 6 || data[base][0] != 735031. {
        return false;
    }
    if data[base + 2][3] > 0. {
        return true;
    }
    let offset = data[base + 4][0] as usize;
    let count = data[base + 4][1] as usize;
    (0..count.min(32)).any(|i| {
        data.get(base + offset + i * 4 + 1)
            .is_some_and(|v| v[3] > 0.)
    })
}
