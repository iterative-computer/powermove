//! Export policy derived from evaluated transport, never from a preset or file name.
use crate::scene::{Prepared, Scene};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Features {
    pub volume: bool,
    /// Smoke that lights its surroundings (fire).
    pub glowing_volume: bool,
    pub subsurface: bool,
    pub fiber: bool,
    pub transmission: bool,
    pub dispersion: bool,
    pub detailed: bool,
    pub environment: bool,
    pub instanced: bool,
    pub many_lights: bool,
    pub local_lighting: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Path {
    /// Maintain ordered, variance-controlled paths. Required for multi-event scattering.
    Adaptive,
    /// Native pixel footprint, followed by guided neural reconstruction.
    Native,
    /// Motion vectors and a persistent temporal scaler.
    Temporal,
}

impl Features {
    pub fn inspect(scene: &Scene, p: &Prepared) -> Self {
        let world = &scene.world;
        let mut f = Self {
            volume: world.atmosphere.density > 0. || world.volumes.iter().any(|v| v.density > 0.),
            glowing_volume: world
                .volumes
                .iter()
                .zip(&world.volume_noise)
                .any(|(v, n)| v.density > 0. && n.emission > 0.),
            environment: world.sky.is_some() || world.hdri.is_some(),
            instanced: p
                .instancing
                .as_ref()
                .is_some_and(|i| i.placements.len() > i.geometries.len()),
            many_lights: p.lights.len() > 8,
            local_lighting: !scene.shadow_catcher && p.lights.len() >= 4,
            ..Self::default()
        };
        for m in &p.materials {
            let transmits = m.max_transmission() > 0.;
            f.transmission |= transmits;
            f.dispersion |= transmits && m.layers[2] > 0.;
            f.subsurface |= m.emit[3] > 0.;
            // Brushed metal alone isn't fiber. The layered sheen must be active.
            f.fiber |= m.layers[0] > 0. && m.extra[3].abs() > 0.01;
            f.detailed |= m.maps[1] >= 0.
                || m.layers[1] > 0.
                || m.layers[3] > 0.
                || m.policy[3] == 4.
                || m.policy[3] == 5.;
        }
        f
    }

    /// Only denoised Draft/Production are eligible. Authored Final, reference,
    /// orthographic and unfiltered exports must retain the caller's estimator.
    ///
    /// `video`: consecutive frames that share reprojected history. A few
    /// paths a pixel then resolve haze, subsurface and fibers as well as the
    /// adaptive path does, many times faster. Light from glowing smoke is only
    /// found by chance, and colour-splitting glass needs every wavelength.
    pub fn choose(self, draft: bool, native: bool, temporal: bool, video: bool) -> Path {
        let scatters = self.volume || self.subsurface || self.fiber;
        if !draft && (self.dispersion || self.glowing_volume || (scatters && !video)) {
            return Path::Adaptive;
        }
        if native && !draft {
            return Path::Native;
        }
        if temporal {
            return Path::Temporal;
        }
        Path::Adaptive
    }

    /// A native single layer can switch to motion reconstruction after
    /// its first frame if moving highlights and thin detail are safe.
    pub fn motion_safe(self) -> bool {
        !(self.detailed
            || self.transmission
            || self.volume
            || self.fiber
            || self.subsurface
            || self.dispersion)
    }
    /// Keep a native reconstruction for small frames and sky-lit interiors.
    /// At one path per pixel, temporal filtering loses thin window frames
    /// and hard sunlight even when reprojection is valid.
    pub fn temporal_motion(self, width: u32, height: u32) -> bool {
        self.motion_safe() && !self.environment && !self.local_lighting && width.min(height) >= 360
    }

    pub fn native_scale(self, ceiling: u32) -> u32 {
        if self.transmission && ceiling >= 64 {
            2
        } else {
            1
        }
    }

    /// A native frame already takes several samples per pixel. With a
    /// small local light rig, tracing fresh bounces is cheaper than merging
    /// reservoirs and avoids carrying indirect-light errors across a pan.
    /// Keep reuse for large rigs, instancing and single-sample motion.
    pub fn cache_indirect(self, path: Path, moving: bool) -> bool {
        let large = self.instanced || self.many_lights;
        let reuse = match path {
            Path::Adaptive => false,
            Path::Native => moving && large,
            Path::Temporal => large || self.local_lighting,
        };
        reuse && !self.environment
            && self.motion_safe()
            && std::env::var_os("STUDIO_NO_RESTIR_GI").is_none()
    }

    /// Extra work is bounded by the authored quality ceiling.
    pub fn floor(self, requested: u32, ceiling: u32) -> u32 {
        let n = if self.dispersion {
            24
        } else if self.volume || self.subsurface {
            16
        } else if self.fiber || self.transmission {
            12
        } else {
            1
        };
        requested.max(n).min(ceiling)
    }

    pub fn temporal_samples(self, draft: bool) -> u32 {
        if !draft
            && (self.detailed
                || self.many_lights
                || self.volume
                || self.subsurface
                || self.fiber
                || self.dispersion)
        {
            2
        } else {
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserve_small_frames_and_sunlit_interiors() {
        let simple = Features::default();
        assert!(!simple.temporal_motion(160, 90));
        assert!(simple.temporal_motion(1280, 720));
        let lit = Features {
            environment: true,
            ..simple
        };
        assert!(!lit.temporal_motion(1920, 1080));
        let mixed = Features {
            local_lighting: true,
            ..lit
        };
        assert!(!mixed.cache_indirect(Path::Native, true));
        assert!(!mixed.cache_indirect(Path::Temporal, true));
        let indoor = Features {
            local_lighting: true,
            ..simple
        };
        assert!(!indoor.temporal_motion(1920, 1080));
        assert!(!indoor.cache_indirect(Path::Native, false));
        assert!(!indoor.cache_indirect(Path::Native, true));
        let enabled = std::env::var_os("STUDIO_NO_RESTIR_GI").is_none();
        assert_eq!(indoor.cache_indirect(Path::Temporal, true), enabled);
        for large in [
            Features { many_lights: true, ..indoor },
            Features { instanced: true, ..indoor },
        ] {
            assert_eq!(large.cache_indirect(Path::Native, true), enabled);
            assert!(!large.cache_indirect(Path::Native, false));
            assert!(!large.cache_indirect(Path::Adaptive, true));
        }
    }
    #[test]
    fn classify_evaluated_materials_and_keep_scattering_at_full_resolution() {
        let mut s = crate::scene::preset("hero", "blue", 0.).unwrap();
        let mut p = s.prepare_for_rt();
        let choose =
            |scene: &Scene, p: &Prepared| Features::inspect(scene, p).choose(false, true, true, false);
        assert_eq!(choose(&s, &p), Path::Native);
        p.materials[0].spec[3] = 1.;
        p.materials[0].base[3] = 0.;
        p.materials[0].layers[2] = 0.7;
        assert_eq!(choose(&s, &p), Path::Adaptive);
        assert_eq!(Features::inspect(&s, &p).floor(4, 8), 8);
        p.materials[0].layers[2] = 0.;
        p.materials[0].emit[3] = 0.2;
        assert_eq!(choose(&s, &p), Path::Adaptive);
        p.materials[0].emit[3] = 0.;
        p.materials[0].layers[0] = 0.5;
        p.materials[0].extra[3] = -0.8;
        assert_eq!(choose(&s, &p), Path::Adaptive);
        p.materials[0].layers[0] = 0.;
        s.world.atmosphere.density = 0.1;
        assert_eq!(choose(&s, &p), Path::Adaptive);
        let video =
            |scene: &Scene, p: &Prepared| Features::inspect(scene, p).choose(false, true, true, true);
        assert_eq!(video(&s, &p), Path::Native);
        s.world.volumes.push(crate::environment::Volume {
            shape: crate::environment::VolumeShape::Sphere,
            center: crate::math::v3(0., 1., 0.),
            size: crate::math::Vec3::splat(0.5),
            density: 1.,
            color: crate::math::Vec3::splat(1.),
            anisotropy: 0.,
        });
        s.world.volume_noise.push(crate::environment::VolumeNoise {
            noise_scale: 0.,
            noise_amp: 0.,
            edge_softness: 0.,
            emission: 0.,
        });
        assert_eq!(video(&s, &p), Path::Native);
        s.world.volume_noise[0].emission = 2.;
        assert_eq!(video(&s, &p), Path::Adaptive);
        assert_eq!(
            Features::inspect(&s, &p).choose(true, false, true, false),
            Path::Temporal
        );
        assert_eq!(
            Features::default().choose(false, false, false, false),
            Path::Adaptive
        );
    }
}
