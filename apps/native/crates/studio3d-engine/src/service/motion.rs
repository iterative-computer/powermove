//! Motion vectors index the previous TLAS slots. Only consecutive compatible
//! frames can use that history, even if a document keeps the same revision.
use super::*;
use crate::math::Vec3;
use crate::scene::{GpuLight, GpuMaterial};
use pm_protocol::common::TICKS_PER_SECOND;
use std::ops::Range;

pub(super) struct Motion {
    pub stable: Range<usize>,
    pub lights: Vec<GpuLight>,
    pub illumination: Illumination,
    pub materials: Vec<GpuMaterial>,
    pub exposure: f32,
    pub eye: Vec3,
    pub forward: Vec3,
    pub up: Vec3,
    pub radius: f32,
    pub focus: Option<f32>,
    pub focus_blur_px: f32,
    pub tan_half_fov: f32,
    pub transforms: Vec<[f32; 12]>,
}

pub(super) struct Export {
    pub motion: Motion,
    pub quality: crate::extract::FinalQuality,
    pub samples: u32,
    pub flip: bool,
    pub temporal: bool,
    /// Sticky within a shot, so stopping a light doesn't change the noise floor.
    pub animated_lighting: bool,
    pub step: Option<i64>,
    /// Immutable export textures, shared with the compositor for exact holds.
    pub held: Option<(Vec<LayerTexture>, u32)>,
}

// A small continuous softbox move can reuse denoised image detail. A light
// cut, a flash, or a changed emitter profile requires a fresh reconstruction.
// Bound translation by the smaller half extent and rotation by the change
// in each edge vector. Test both axes so long thin strips stay conservative.
#[cfg(test)]
fn light_follows(a: &GpuLight, b: &GpuLight, radius: f32) -> bool {
    if bytemuck::bytes_of(a) == bytemuck::bytes_of(b) {
        return true;
    }
    if (a.u[3] < 0.) != (b.u[3] < 0.) { return false; }
    if a.pos[3] != 0. || b.pos[3] != 0. || a.radiance != b.radiance || a.v[3] != b.v[3] {
        return false;
    }
    let xyz = |p: [f32; 4]| crate::math::v3(p[0], p[1], p[2]);
    let travel = (xyz(a.pos) - xyz(b.pos)).length();
    [(a.u, b.u), (a.v, b.v)].into_iter().all(|(u, v)| {
        let (u, v) = (xyz(u), xyz(v));
        let size = u.length().min(v.length());
        size > 0. && travel <= (0.25 * size).max(SMALL_STEP * radius)
            && (u.length() - v.length()).abs() <= 1e-4 * size
            && (u - v).length() <= 0.05 * size
    })
}

/// A lamp far smaller than the scene, such as a headlight, outruns its own
/// size while driving. It still only lights nearby surfaces, so a step of this
/// fraction of the scene radius is motion rather than a cut.
const SMALL_STEP: f32 = 0.02;

/// Reprojection tracks surfaces, not changes in illumination. A flash
/// larger than one stop or a strong hue switch can leave a colored trail.
/// Scale the RGB difference by the brightest channel across both frames
/// so noise in a nearly black channel doesn't restart a smooth fade.
fn radiance_cut(a: Vec3, b: Vec3) -> bool {
    let peak = a.max(b);
    let d = a - b;
    d.x.abs().max(d.y.abs()).max(d.z.abs()) > 0.5 * peak.x.max(peak.y).max(peak.z)
}

#[derive(Clone, Copy)]
enum PreviewSky {
    Procedural(crate::environment::Sky),
    Gradient([Vec3; 3]),
    Image { generation: u64, rotation: f32, intensity: f32, visible: bool },
}

impl Default for PreviewSky {
    fn default() -> Self { Self::Gradient([Vec3::ZERO; 3]) }
}

// The gradient, fill and exposure are camera uniforms. Image-based skies
// can also change direction and brightness while their pixels stay resident.
#[derive(Clone, Copy, Default)]
pub(super) struct Illumination {
    sky: PreviewSky,
    shadows: bool,
    ambient: Vec3,
    exposure: f32,
}

impl Illumination {
    pub(super) fn from_input(input: &SceneInput, generation: u64) -> Self {
        let scene = &input.scene;
        let (zenith, horizon) = scene.environment;
        let sky = if let Some(map) = &scene.world.hdri {
            PreviewSky::Image {
                generation,
                rotation: map.rotation,
                intensity: map.intensity,
                visible: map.visible,
            }
        } else if let Some(sky) = scene.world.sky {
            PreviewSky::Procedural(sky)
        } else {
            PreviewSky::Gradient([zenith, horizon, input.view.ground.unwrap_or(horizon)])
        };
        Self {
            sky,
            shadows: input.view.shadows,
            ambient: input.view.ambient,
            exposure: scene.exposure,
        }
    }

    pub(super) fn changed(self, prev: Self) -> bool {
        if self.shadows != prev.shadows
            || self.exposure != prev.exposure
            || self.ambient != prev.ambient
        {
            return true;
        }
        use PreviewSky::*;
        match (self.sky, prev.sky) {
            (Gradient(a), Gradient(b)) => a != b,
            (
                Image { generation: ga, rotation: ra, intensity: ia, visible: va },
                Image { generation: gb, rotation: rb, intensity: ib, visible: vb },
            ) => ga != gb || ra != rb || ia != ib || va != vb,
            (Procedural(a), Procedural(b)) => {
                a.elevation != b.elevation
                    || a.azimuth != b.azimuth
                    || a.turbidity != b.turbidity
                    || a.ground_albedo != b.ground_albedo
                    || a.intensity != b.intensity
                    || a.sun_intensity != b.sun_intensity
                    || a.sun_radius != b.sun_radius
                    || a.overcast != b.overcast
                    || a.visible != b.visible
            }
            _ => true,
        }
    }

    pub(super) fn follows(self, prev: Self) -> bool {
        if self.shadows != prev.shadows
            || (self.exposure - prev.exposure).abs() > 0.5 * self.exposure.max(prev.exposure)
            || radiance_cut(self.ambient, prev.ambient)
        {
            return false;
        }
        use PreviewSky::*;
        match (self.sky, prev.sky) {
            (Gradient(a), Gradient(b)) => !a.into_iter().zip(b).any(|(x, y)| radiance_cut(x, y)),
            // The solar disk is a separate light. Even when it is disabled,
            // the sky and reflected ground can change underneath a shot.
            (Procedural(a), Procedural(b)) => {
                a.visible == b.visible
                    && (a.intensity - b.intensity).abs() <= 0.5 * a.intensity.max(b.intensity)
                    && (a.overcast - b.overcast).abs() <= 0.5
                    && !radiance_cut(a.ground_albedo, b.ground_albedo)
                    && a.direction().dot(b.direction()) >= 0.94
            }
            (
                Image { generation, rotation, intensity, visible },
                Image { generation: g, rotation: r, intensity: i, visible: v },
            ) => {
                generation == g && visible == v
                    && (intensity - i).abs() <= 0.5 * intensity.max(i)
                    && (rotation - r).to_radians().cos() >= 0.94
            }
            _ => false,
        }
    }
}

// At fixed radiance, resizing a source can still cause a flash. Compare
// relative emitted power within each kind, dropping constant factors.
// A spotlight's smoothstep integrates to half its penumbra in cosine space.
fn emitting_extent(light: &GpuLight) -> f32 {
    match light.pos[3] as u32 {
        1 => light.u[0] * light.u[0],
        2 => {
            let outer = 1. - light.v[3];
            let inner = 1. - light.radiance[3];
            light.u[0] * light.u[0] * (outer + inner).max(0.)
        }
        3 => 1. - light.u[0], // solid angle of the solar disk, divided by 2π
        _ => light.u[3].abs(), // signed panel area
    }
}

// A change of source layer is equivalent to uploading new screen pixels.
// Clear the old image without adding extra warmup passes to flipbooks.
pub(super) fn screen_changed(
    old: &[GpuMaterial],
    new: &[GpuMaterial],
    maps: &crate::extract::TextureMaps,
    exposure: f32,
) -> bool {
    let layer = |m: &GpuMaterial| {
        if m.imported[5][3] > 0.5 {
            m.physical_maps[1].info[0]
        } else {
            m.maps[1]
        }
    };
    old.iter().zip(new).any(|(a, b)| {
        let (i, j) = (layer(a), layer(b));
        if i == j
            || !a.emit[..3]
                .iter()
                .chain(&b.emit[..3])
                .any(|x| *x * exposure > 1. / (12.92 * 255.))
        {
            return false;
        }
        if i < 0. || j < 0. {
            return true;
        }
        match (maps.layers.get(i as usize), maps.layers.get(j as usize)) {
            (Some(a), Some(b)) => !std::sync::Arc::ptr_eq(a, b) && a != b,
            _ => true,
        }
    })
}

// A surface can remain perfectly aligned while a different object
// changes its shadow or reflection. Motion vectors cannot correct this.
pub(super) fn reflection_cut(old: &[GpuMaterial], new: &[GpuMaterial], exposure: f32) -> bool {
    old.len() != new.len() || old.iter().zip(new).any(|(a, b)| {
        // Shadow casting and receiving can switch independently of the
        // global shadow setting. Even an unlit object can block light.
        let shadow_bits = 1 | 2;
        let coverage = |m: &GpuMaterial| if m.extra[2] < m.policy[2] { 0. } else { m.extra[2] };
        if (a.policy[1] as u32 ^ b.policy[1] as u32) & shadow_bits != 0
            || (coverage(a) - coverage(b)).abs() > 0.5
        {
            return true;
        }
        // A bright screen can change the reflection on a different object.
        // Skip changes below the first sRGB level and compare RGB only.
        // The fourth component is a subsurface parameter.
        if a.emit != b.emit {
            let rgb = |v: [f32; 4]| crate::math::v3(v[0], v[1], v[2]);
            let (before, after) = (rgb(a.emit), rgb(b.emit));
            let peak = before.max(after);
            if peak.x.max(peak.y).max(peak.z) * exposure > 1. / (12.92 * 255.)
                && radiance_cut(before, after)
            {
                return true;
            }
        }
        let unlit = (a.policy[1] as u32 & b.policy[1] as u32 & 8) != 0;
        if unlit { return false; }
        // A metal's base color tints its reflection. Dielectric specular
        // strength and the outer coat can independently reveal a reflection.
        let metal = a.base[3].max(b.base[3]);
        let coat = a.spec[1].max(b.spec[1]);
        (a.base[3] - b.base[3]).abs() > 0.5
            || (a.spec[0] - b.spec[0]).abs() > 0.5
            || (a.spec[1] - b.spec[1]).abs() > 0.5
            || (coat > 0.5 && (a.spec[2] - b.spec[2]).abs() > 0.5)
            || (metal < 0.5 && (a.extra[1] - b.extra[1]).abs() > 0.5)
            || (metal > 0.5 && (0..3).any(|c| (a.base[c] - b.base[c]).abs() > 0.5))
    })
}

/// Lights whose uploaded values differ. Empty if the rig itself changed.
pub(super) fn changed_lights(old: &[GpuLight], new: &[GpuLight]) -> Vec<bool> {
    if old.len() != new.len() || old.iter().zip(new).any(|(a, b)| a.pos[3] != b.pos[3]) {
        return Vec::new();
    }
    old.iter().zip(new).map(|(a, b)| bytemuck::bytes_of(a) != bytemuck::bytes_of(b)).collect()
}

pub(super) fn light_cut(old: &[GpuLight], new: &[GpuLight], radius: f32) -> bool {
    old.len() != new.len() || old.iter().zip(new).any(|(a, b)| {
        if bytemuck::bytes_of(a) == bytemuck::bytes_of(b) { return false; }
        if a.pos[3] != b.pos[3] || (a.u[3] < 0.) != (b.u[3] < 0.) { return true; }
        let xyz = |p: [f32; 4]| crate::math::v3(p[0], p[1], p[2]);
        let (old_color, new_color) = (xyz(a.radiance), xyz(b.radiance));
        if radiance_cut(old_color, new_color) { return true; }
        if old_color == Vec3::ZERO && new_color == Vec3::ZERO { return false; }
        let (before, after) = (emitting_extent(a), emitting_extent(b));
        if before != after && radiance_cut(old_color * before, new_color * after) {
            return true;
        }
        // Sun positions and spot axes are unit directions. Use the same
        // angular and scene-scale cut limits as for camera motion.
        if a.pos[3] == 3. { return xyz(a.pos).dot(xyz(b.pos)) < 0.94; }
        let travel = (xyz(a.pos) - xyz(b.pos)).length();
        if a.pos[3] == 1. || a.pos[3] == 2. {
            // A change in range or falloff can extinguish a receiver even
            // when the light's position and emitted radiance are unchanged.
            if a.u[1] != b.u[1] || a.u[2] != b.u[2] { return true; }
            // A tiny bulb can move many diameters during a smooth pan.
            return travel > (2. * a.u[0].max(b.u[0])).max(0.4 * radius)
                || (a.pos[3] == 2. && xyz(a.v).dot(xyz(b.v)) < 0.94);
        }
        // A panel that moved beyond its half diagonal or turned its back
        // can relocate the entire reflection in one frame. Ignore roll.
        let diagonal = |l: &GpuLight| (xyz(l.u) + xyz(l.v)).length();
        let normal = |l: &GpuLight| xyz(l.u).cross(xyz(l.v));
        travel > diagonal(a).max(diagonal(b)).max(SMALL_STEP * radius)
            || normal(a).dot(normal(b)) < 0.
    })
}

/// Reprojection covers a zoom as long as most of the frame was visible before.
pub(super) fn zoom_follows(a: f32, b: f32) -> bool {
    (0.8..=1.25).contains(&(a / b))
}

impl Motion {
    /// A short jump or a large rotation can expose a completely different set
    /// of surfaces. Preserve bounded motion, but never interpolate cuts.
    pub fn continues(&self, old: &Self) -> bool {
        let limit = self.radius.min(old.radius) * 0.4;
        (self.eye - old.eye).length() <= limit
            && self.forward.dot(old.forward) >= 0.94
            && self.up.dot(old.up) >= 0.94
            && focus_follows(self.focus_blur_px, old.focus_blur_px)
            && zoom_follows(self.tan_half_fov, old.tan_half_fov)
            && self.illumination.follows(old.illumination)
            && !reflection_cut(&old.materials, &self.materials, self.exposure)
            && match (self.focus, old.focus) {
                (Some(a), Some(b)) => (a - b).abs() <= limit.max(a.abs().max(b.abs()) * 0.25),
                (None, None) => true,
                _ => false,
            }
            && self.transforms.len() == old.transforms.len()
            && self.transforms.iter().zip(&old.transforms).all(|(a, b)| {
                for i in 0..3 {
                    if (a[i * 4 + 3] - b[i * 4 + 3]).abs() > limit {
                        return false;
                    }
                    let axis = |m: &[f32; 12]| crate::math::v3(m[i], m[i + 4], m[i + 8]);
                    let (u, v) = (axis(a), axis(b));
                    if (u - v).length() > 0.5 * u.length().min(v.length()) {
                        return false;
                    }
                }
                true
            })
    }
}
impl Export {
    /// Motion vectors describe surfaces, not a shadow sliding across them.
    /// Use the existing six-path temporal sample block for moving softboxes.
    /// Keep draft and small authored sample ceilings intact.
    pub fn lighting_samples(&self, base: u32) -> u32 {
        if self.animated_lighting && !self.quality.fast_denoise {
            base.max(6.min(self.quality.max_samples).min(self.samples))
        } else {
            base
        }
    }

    pub fn next_step(
        &self,
        previous: &SceneRequest,
        request: &SceneRequest,
        next: &Self,
        old_key: &[u8],
        key: &[u8],
    ) -> Option<i64> {
        let dt = request.ticks.checked_sub(previous.ticks)?;
        // Allow up to 1/8 second between frames. Once cadence is established,
        // tolerate a tick of rounding but reject skips and changes in cadence.
        if !(1..=TICKS_PER_SECOND / 8).contains(&dt)
            || self.step.is_some_and(|step| step.abs_diff(dt) > 1)
            || request.composition != previous.composition
            || request.revision != previous.revision
            || request.width != previous.width
            || request.height != previous.height
            || self.quality != next.quality
            || self.samples != next.samples
            || self.flip != next.flip
            || old_key.get(self.motion.stable.clone())? != key.get(next.motion.stable.clone())?
            || light_cut(&self.motion.lights, &next.motion.lights, next.motion.radius)
            || !next.motion.continues(&self.motion)
        {
            return None;
        }
        Some(dt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::v3;
    fn frame() -> Export {
        Export {
            motion: Motion {
                stable: 1..3,
                lights: vec![],
                illumination: Illumination::default(),
                materials: vec![],
                exposure: 1.,
                eye: Vec3::ZERO,
                forward: v3(0., 0., -1.),
                up: Vec3::Y,
                radius: 1.,
                focus: None,
                focus_blur_px: 0.,
                tan_half_fov: 0.4,
                transforms: vec![[1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.]],
            },
            quality: crate::extract::FinalQuality {
                sampling: Default::default(),
                min_samples: 4,
                max_samples: 32,
                noise_threshold: 0.1,
                max_bounces: 6,
                caustics: true,
                denoise: true,
                fast_denoise: false,
                half_resolution_guides: true,
                custom: false,
            },
            samples: 32,
            flip: false,
            temporal: true,
            animated_lighting: false,
            step: Some(TICKS_PER_SECOND / 30),
            held: None,
        }
    }
    #[test]
    fn smooth_environment_and_exposure_changes_keep_preview_history() {
        let blue = v3(0.04, 0.12, 0.9);
        let red = v3(0.9, 0.12, 0.04);
        use PreviewSky::Gradient;
        let a = Illumination { sky: Gradient([blue; 3]), exposure: 1., ambient: blue, shadows: true };
        let smooth = Illumination {
            sky: Gradient([blue, blue * 0.9, blue]),
            ambient: blue * 1.1,
            exposure: 0.95,
            ..a
        };
        assert!(smooth.follows(a));
        for cut in [
            Illumination { shadows: false, ..a },
            Illumination { exposure: 4., ..a },
            Illumination { ambient: red, ..a },
            Illumination { sky: PreviewSky::Procedural(Default::default()), ..a },
            Illumination { sky: Gradient([red, blue, blue]), ..a },
            Illumination { sky: Gradient([blue, red, blue]), ..a },
            Illumination { sky: Gradient([blue, blue, red]), ..a },
        ] {
            assert!(!cut.follows(a) && !a.follows(cut));
        }
    }

    #[test]
    fn sky_changes_without_an_explicit_sun_can_still_cut() {
        use crate::environment::Sky;
        let sky = Sky { sun_intensity: 0., azimuth: 359., ..Sky::default() };
        let view = |s| Illumination { sky: PreviewSky::Procedural(s), ..Default::default() };
        let smooth = Sky { azimuth: 2., intensity: 0.98, overcast: 0.02, ..sky };
        assert!(view(smooth).follows(view(sky)));
        for cut in [
            Sky { azimuth: 155., ..sky },
            Sky { overcast: 1., ..sky },
            Sky { intensity: 0.2, ..sky },
            Sky { ground_albedo: v3(0.9, 0.1, 0.), ..sky },
            Sky { visible: !sky.visible, ..sky },
        ] {
            assert!(!view(cut).follows(view(sky)));
        }
    }

    #[test]
    fn sky_rotation_wraps_but_image_replacements_and_flashes_cut() {
        let map = |generation, rotation, intensity, visible| Illumination {
            sky: PreviewSky::Image { generation, rotation, intensity, visible },
            ..Default::default()
        };
        let a = map(2, 359., 1., true);
        assert!(map(2, 1., 1.1, true).follows(a));
        assert!(!map(3, 1., 1., true).follows(a));
        assert!(!map(2, 90., 1., true).follows(a));
        assert!(!map(2, 359., 4., true).follows(a));
        assert!(!map(2, 359., 1., false).follows(a));
    }

    #[test]
    fn visibility_cuts_distinguish_alpha_tests_from_gradual_fades() {
        let mut a: GpuMaterial = bytemuck::Zeroable::zeroed();
        a.extra[2] = 0.8;
        a.policy[1] = 15.;
        let mut b = a;
        b.extra[2] = 0.78;
        assert!(!reflection_cut(&[a], &[b], 1.));
        b.policy[2] = 0.79;
        assert!(reflection_cut(&[a], &[b], 1.));
        assert!(reflection_cut(&[b], &[a], 1.));
        b = a;
        b.policy[1] = 14.;
        assert!(reflection_cut(&[a], &[b], 1.));
    }

    #[test]
    fn reflection_changes_preserve_gradual_animation_and_unlit_surfaces() {
        let mut a: GpuMaterial = bytemuck::Zeroable::zeroed();
        a.spec[0] = 0.08;
        let mut b = a;
        b.spec[0] = 0.11;
        b.base[3] = 0.05;
        assert!(!reflection_cut(&[a], &[b], 1.));
        b.spec[0] = 0.85;
        assert!(reflection_cut(&[a], &[b], 1.));
        b.spec[0] = a.spec[0];
        b.base[3] = 1.;
        assert!(reflection_cut(&[b], &[a], 1.));
        a.policy[1] = 8.;
        b.policy[1] = 8.;
        assert!(!reflection_cut(&[a], &[b], 1.));
    }

    #[test]
    fn switching_resident_emissive_maps_checks_the_active_source() {
        use std::sync::Arc;
        let maps = crate::extract::TextureMaps {
            width: 1,
            height: 1,
            layers: vec![
                Arc::new(vec![255, 0, 0, 255]),
                Arc::new(vec![0, 0, 255, 255]),
                Arc::new(vec![255, 0, 0, 255]),
            ],
        };
        let mut a: GpuMaterial = bytemuck::Zeroable::zeroed();
        a.emit[0] = 1.;
        let mut b = a;
        b.maps[1] = 1.;
        assert!(screen_changed(&[a], &[b], &maps, 1.));
        b.maps[1] = 2.;
        assert!(!screen_changed(&[a], &[b], &maps, 1.));
        a.imported[5][3] = 1.;
        b.imported[5][3] = 1.;
        b.maps[1] = 1.;
        assert!(!screen_changed(&[a], &[b], &maps, 1.));
        b.physical_maps[1].info[0] = 1.;
        assert!(screen_changed(&[a], &[b], &maps, 1.));
        assert!(!screen_changed(&[a], &[b], &maps, 0.));
    }

    #[test]
    fn abrupt_reflection_edits_only_cut_active_lobes() {
        let a: GpuMaterial = bytemuck::Zeroable::zeroed();
        let mut b = a;
        b.spec[2] = 0.9;
        assert!(!reflection_cut(&[a], &[b], 1.));
        b.spec[1] = 1.;
        assert!(reflection_cut(&[a], &[b], 1.));
        let mut coated = b;
        coated.spec[2] = 0.1;
        assert!(reflection_cut(&[coated], &[b], 1.));
        let mut shiny = a;
        shiny.extra[1] = 1.;
        assert!(reflection_cut(&[a], &[shiny], 1.));
        let mut metal = a;
        metal.base[3] = 1.;
        let mut tinted = metal;
        tinted.extra[1] = 1.;
        tinted.base[2] = 0.1;
        assert!(!reflection_cut(&[metal], &[tinted], 1.));
        tinted.base[2] = 0.95;
        assert!(reflection_cut(&[metal], &[tinted], 1.));
    }

    #[test]
    fn emission_cuts_follow_visible_color_even_on_unlit_sources() {
        let mut a: GpuMaterial = bytemuck::Zeroable::zeroed();
        a.policy[1] = 8.;
        let mut b = a;
        b.emit = [0., 0., 0., 1.];
        assert!(!reflection_cut(&[a], &[b], 1.));
        b.emit[0] = 0.0002;
        assert!(!reflection_cut(&[a], &[b], 1.));
        assert!(reflection_cut(&[a], &[b], 4.));
        a.emit[0] = 4.;
        b.emit[0] = 3.9;
        assert!(!reflection_cut(&[a], &[b], 1.));
        b.emit = [0., 0., 4., 0.];
        assert!(reflection_cut(&[a], &[b], 1.));
    }

    #[test]
    fn sun_and_spot_cuts_use_direction_not_position() {
        let sun = |axis| GpuLight::sun(axis, 0.05, Vec3::splat(1.));
        let spot = |axis| GpuLight::spot(Vec3::ZERO, 0.2, axis, 0.9, 0.95, Vec3::splat(1.));
        for make in [sun as fn(Vec3) -> GpuLight, spot] {
            let a = [make(v3(0., 0., 1.))];
            assert!(!light_cut(&a, &[make(v3(0.05, 0., 1.))], 1.));
            assert!(light_cut(&a, &[make(v3(1., 0., 0.))], 1.));
        }
    }

    #[test]
    fn switching_shadows_invalidates_both_preview_and_export() {
        let white = Vec3::splat(1.);
        for lamp in [
            GpuLight {
                pos: [0., 1., 2., 0.],
                u: [1., 0., 0., 4.],
                v: [0., 1., 0., 0.],
                radiance: [1., 1., 1., 0.],
            },
            GpuLight::sphere(Vec3::ZERO, 0.1, white),
            GpuLight::spot(Vec3::ZERO, 0.1, Vec3::Y, 0.9, 0.95, white),
            GpuLight::sun(Vec3::Y, 0.02, white),
        ] {
            let off = lamp.without_shadows();
            assert!(light_cut(&[lamp], &[off], 1.));
            assert!(light_cut(&[off], &[lamp], 1.));
            assert!(!light_follows(&lamp, &off, 1.));
        }
    }

    #[test]
    fn changing_range_or_falloff_discards_local_light_history() {
        let white = Vec3::splat(1.);
        for lamp in [
            GpuLight::sphere(Vec3::ZERO, 0.1, white),
            GpuLight::spot(Vec3::ZERO, 0.1, Vec3::Y, 0.9, 0.95, white),
        ] {
            assert!(!light_cut(&[lamp], &[lamp], 1.));
            for (index, value) in [(1, 0.25), (2, 0.)] {
                let mut modified = lamp;
                modified.u[index] = value;
                assert!(light_cut(&[lamp], &[modified], 1.));
                assert!(light_cut(&[modified], &[lamp], 1.));
                assert!(!light_follows(&lamp, &modified, 1.));
            }
        }
    }

    #[test]
    fn small_bulbs_can_move_several_diameters_without_cutting() {
        let bulb = |x| GpuLight::sphere(v3(x, 0., 0.), 0.01, Vec3::splat(1.));
        assert!(!light_cut(&[bulb(0.)], &[bulb(0.2)], 1.));
        assert!(light_cut(&[bulb(0.)], &[bulb(2.)], 1.));
    }

    #[test]
    fn preview_separates_flashes_from_continuous_light_changes() {
        let light = |r, b| GpuLight::sphere(Vec3::ZERO, 0.5, v3(r, 0., b));
        let blue = [light(0., 10.)];
        assert!(!light_cut(&blue, &[light(0.01, 10.)], 1.));
        assert!(!light_cut(&blue, &[light(0., 5.)], 1.));
        assert!(light_cut(&blue, &[light(0., 4.)], 1.));
        assert!(light_cut(&blue, &[light(10., 0.)], 1.));
        assert!(light_cut(&blue, &[], 1.));
        let sun = GpuLight::sun(v3(0., 1., 0.), 0.05, v3(0., 0., 10.));
        assert!(light_cut(&blue, &[sun], 1.));
    }

    #[test]
    fn preview_rejects_abrupt_changes_in_emitting_area_and_spot_angle() {
        let lights = |s: f32| {
            let white = Vec3::splat(1.);
            [
                GpuLight::sphere(Vec3::ZERO, s, white),
                GpuLight::sun(Vec3::Y, s, white),
                GpuLight::spot(Vec3::ZERO, 0.1, Vec3::Y, s.cos(), (0.8 * s).cos(), white),
                GpuLight {
                    pos: [0., 1., 2., 0.],
                    u: [s, 0., 0., 4. * s * s],
                    v: [0., s, 0., 0.],
                    radiance: [1., 1., 1., 0.],
                },
            ]
        };
        let start = lights(0.5);
        let close = lights(0.49);
        let small = lights(0.1);
        for i in 0..start.len() {
            assert!(!light_cut(&[start[i]], &[close[i]], 1.));
            assert!(light_cut(&[start[i]], &[small[i]], 1.));
            assert!(light_cut(&[small[i]], &[start[i]], 1.));
        }
    }

    #[test]
    fn preview_keeps_panel_motion_except_jumps_and_reversals() {
        let panel = GpuLight {
            pos: [0., 1., 2., 0.],
            u: [1., 0., 0., 4.],
            v: [0., 1., 0., 0.],
            radiance: [1., 1., 1., 0.],
        };
        let mut next = panel;
        next.pos[0] += 0.4;
        assert!(!light_cut(&[panel], &[next], 1.));
        next.pos[0] += 3.;
        assert!(light_cut(&[panel], &[next], 1.));
        next = panel;
        next.v[1] = -1.;
        assert!(light_cut(&[panel], &[next], 1.));
        next.u[0] = -1.;
        assert!(!light_cut(&[panel], &[next], 1.));
    }

    #[test]
    fn export_keeps_history_through_a_gradual_zoom() {
        let old = frame();
        let mut next = frame();
        next.motion.tan_half_fov *= 1.01;
        assert!(next.motion.continues(&old.motion));
        next.motion.tan_half_fov = old.motion.tan_half_fov * 1.4;
        assert!(!next.motion.continues(&old.motion));
    }

    #[test]
    fn driving_headlights_keep_history_in_a_large_scene() {
        let lamp = GpuLight {
            pos: [0., 0.6, 0., 0.],
            u: [0.1, 0., 0., 0.04],
            v: [0., 0.1, 0., 0.],
            radiance: [40., 40., 36., 0.],
        };
        let mut next = lamp;
        next.pos[2] = 0.5;
        assert!(!light_cut(&[lamp], &[next], 200.));
        assert!(light_cut(&[lamp], &[next], 1.));
        next.pos[2] = 5.;
        assert!(light_cut(&[lamp], &[next], 200.));
    }

    #[test]
    fn changed_lights_marks_only_edits_within_the_same_rig() {
        let lamp = GpuLight {
            pos: [0., 1., 0., 0.],
            u: [1., 0., 0., 4.],
            v: [0., 1., 0., 0.],
            radiance: [1., 1., 1., 0.],
        };
        let mut moved = lamp;
        moved.pos[0] = 0.1;
        assert_eq!(changed_lights(&[lamp, lamp], &[lamp, moved]), [false, true]);
        assert_eq!(changed_lights(&[lamp], &[lamp]), [false]);
        // A different count or kind of light is a new rig, not motion.
        assert!(changed_lights(&[lamp], &[lamp, lamp]).is_empty());
        moved.pos[3] = 1.;
        assert!(changed_lights(&[lamp], &[moved]).is_empty());
    }

    #[test]
    fn moving_light_budget_respects_draft_and_authored_limits() {
        let mut shot = frame();
        assert_eq!(shot.lighting_samples(2), 2);
        shot.animated_lighting = true;
        assert_eq!(shot.lighting_samples(2), 6);
        shot.quality.max_samples = 4;
        assert_eq!(shot.lighting_samples(2), 4);
        shot.samples = 3;
        assert_eq!(shot.lighting_samples(2), 3);
        shot.quality.fast_denoise = true;
        assert_eq!(shot.lighting_samples(1), 1);
    }

    #[test]
    fn only_small_softbox_pose_changes_keep_image_history() {
        let original = GpuLight {
            pos: [1., 2., 3., 0.],
            u: [1., 0., 0., 2.],
            v: [0., 0.5, 0., 0.],
            radiance: [4., 4., 4., 0.],
        };
        let mut pan = original;
        pan.pos[1] += 0.08;
        pan.u[0] = 0.02_f32.cos();
        pan.u[2] = 0.02_f32.sin();
        assert!(light_follows(&original, &pan, 1.));
        for change in [
            GpuLight { pos: [1., 3., 3., 0.], ..pan },
            GpuLight { u: [0., 0., 1., 2.], ..pan },
            GpuLight { v: [0., 0.49, 0., 0.], ..pan },
            GpuLight { radiance: [3., 4., 4., 0.], ..pan },
            GpuLight::sphere(v3(1., 2., 3.), 0.1, Vec3::Y),
        ] {
            assert!(!light_follows(&original, &change, 1.));
        }
        // The same step is a cut on a desk and ordinary driving in a city.
        let mut lamp = original;
        (lamp.u, lamp.v) = ([0.1, 0., 0., 0.04], [0., 0.1, 0., 0.]);
        let mut next = lamp;
        next.pos[2] += 0.5;
        assert!(!light_follows(&lamp, &next, 1.));
        assert!(light_follows(&lamp, &next, 200.));
    }

    #[test]
    fn real_frame_rates_start_history_and_reject_skips() {
        let a = SceneRequest {
            composition: "shot".into(), revision: 2, ticks: 0, width: 1920, height: 1080,
        };
        let key = &[0, 1, 2];
        let check = |f: &Export, dt| {
            let b = SceneRequest { ticks: dt, ..a.clone() };
            f.next_step(&a, &b, &frame(), key, key)
        };
        let mut first = frame();
        first.step = None;
        for fps in [8, 24, 25, 30, 50, 60, 120] {
            let dt = TICKS_PER_SECOND / fps;
            let mut next = frame();
            next.step = check(&first, dt);
            assert_eq!(next.step, Some(dt));
            assert_eq!(check(&next, dt * 2), None);
        }
        assert_eq!(check(&first, TICKS_PER_SECOND / 8 + 1), None);
        let dt = TICKS_PER_SECOND * 1001 / 30000;
        first.step = Some(dt);
        assert_eq!(check(&first, dt + 1), Some(dt + 1));
        assert_eq!(check(&first, dt + 2), None);
    }

    #[test]
    fn motion_is_distinct_from_discontinuous_and_resource_edits() {
        let a = SceneRequest {
            composition: "clip".into(),
            revision: 2,
            ticks: 0,
            width: 256,
            height: 144,
        };
        let b = SceneRequest {
            ticks: TICKS_PER_SECOND / 30,
            ..a.clone()
        };
        let check = |q: &SceneRequest, f: &Export, k: &[u8]| {
            frame().next_step(&a, q, f, &[1, 2, 3], k).is_some()
        };
        let k = &[4, 2, 3];
        let mut next = frame();
        next.motion.transforms[0][3] = 0.01;
        next.motion.eye.x = 0.02;
        assert!(check(&b, &next, k));
        assert!(!check(&b, &next, &[1, 2, 4]));
        for ticks in [-1, 0, 2 * TICKS_PER_SECOND / 30, i64::MAX] {
            assert!(!check(&SceneRequest { ticks, ..b.clone() }, &next, k));
        }
        next.motion.up = -Vec3::Y;
        assert!(!check(&b, &next, k));
        next = frame();
        next.motion.transforms[0][3] = 1.;
        assert!(!check(&b, &next, k));
        next = frame();
        next.quality.max_bounces = 5;
        assert!(!check(&b, &next, k));
        let mut with_focus = frame();
        with_focus.motion.focus = Some(15.002411);
        let mut jittered = frame();
        jittered.motion.focus = Some(15.002412);
        assert!(with_focus.next_step(&a, &b, &jittered, &[1, 2, 3], k).is_some());
        let mut focus_jump = frame();
        focus_jump.motion.focus = Some(30.0);
        assert!(with_focus.next_step(&a, &b, &focus_jump, &[1, 2, 3], k).is_none());
        // A large backdrop can dwarf a sharp rack focus in the foreground.
        with_focus.motion.radius = 1_000.;
        focus_jump.motion.radius = 1_000.;
        with_focus.motion.focus_blur_px = 16.;
        focus_jump.motion.focus_blur_px = 8.;
        assert!(!focus_jump.motion.continues(&with_focus.motion));
        let mut focus_off = frame();
        focus_off.motion.focus = None;
        assert!(with_focus.next_step(&a, &b, &focus_off, &[1, 2, 3], k).is_none());
    }

    #[test]
    fn smooth_animated_lights_and_ambient_enter_temporal_motion_while_flashes_cut() {
        let a = SceneRequest {
            composition: "sunrise".into(),
            revision: 1,
            ticks: 0,
            width: 1920,
            height: 1080,
        };
        let b = SceneRequest {
            ticks: TICKS_PER_SECOND / 30,
            ..a.clone()
        };
        let sun_a = GpuLight {
            pos: [0., 5., 10., 0.],
            u: [1., 0., 0., 4.],
            v: [0., 1., 0., 0.],
            radiance: [10., 8., 6., 0.],
        };
        let mut sun_b = sun_a;
        sun_b.pos[1] += 0.1;
        sun_b.radiance = [11., 9., 7., 0.];
        let mut first = frame();
        first.temporal = false;
        first.step = None;
        first.motion.lights = vec![sun_a];
        first.motion.illumination = Illumination {
            ambient: v3(0.10, 0.12, 0.16),
            exposure: 1.,
            shadows: true,
            ..Default::default()
        };
        let mut second = frame();
        second.temporal = false;
        second.motion.lights = vec![sun_b];
        second.motion.illumination = Illumination {
            ambient: v3(0.11, 0.13, 0.17),
            exposure: 1.,
            shadows: true,
            ..Default::default()
        };
        assert_eq!(
            first.next_step(&a, &b, &second, &[1, 2, 3], &[4, 2, 3]),
            Some(TICKS_PER_SECOND / 30)
        );
        // Abrupt light flash or ambient cut still resets history.
        let mut flash = frame();
        flash.motion.lights = vec![GpuLight { radiance: [40., 8., 6., 0.], ..sun_a }];
        flash.motion.illumination = first.motion.illumination;
        assert!(first.next_step(&a, &b, &flash, &[1, 2, 3], &[4, 2, 3]).is_none());
        let mut ambient_cut = frame();
        ambient_cut.motion.lights = vec![sun_a];
        ambient_cut.motion.illumination = Illumination {
            ambient: v3(0.80, 0.12, 0.16),
            ..first.motion.illumination
        };
        assert!(first.next_step(&a, &b, &ambient_cut, &[1, 2, 3], &[4, 2, 3]).is_none());
    }
}
