//! Motion vectors index the previous TLAS slots. Only consecutive compatible
//! frames can use that history, even if a document keeps the same revision.
use super::*;
use crate::math::Vec3;
use crate::scene::GpuLight;
use pm_protocol::common::TICKS_PER_SECOND;
use std::ops::Range;

pub(super) struct Motion {
    pub stable: Range<usize>,
    pub lights: Vec<GpuLight>,
    pub eye: Vec3,
    pub forward: Vec3,
    pub up: Vec3,
    pub radius: f32,
    pub focus: Option<f32>,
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
fn light_follows(a: &GpuLight, b: &GpuLight) -> bool {
    if bytemuck::bytes_of(a) == bytemuck::bytes_of(b) {
        return true;
    }
    if a.pos[3] != 0. || b.pos[3] != 0. || a.radiance != b.radiance || a.v[3] != b.v[3] {
        return false;
    }
    let xyz = |p: [f32; 4]| crate::math::v3(p[0], p[1], p[2]);
    let travel = (xyz(a.pos) - xyz(b.pos)).length();
    [(a.u, b.u), (a.v, b.v)].into_iter().all(|(u, v)| {
        let (u, v) = (xyz(u), xyz(v));
        let size = u.length().min(v.length());
        size > 0. && travel <= 0.25 * size
            && (u.length() - v.length()).abs() <= 1e-4 * size
            && (u - v).length() <= 0.05 * size
    })
}

impl Motion {
    /// A short jump or a large rotation can expose a completely different set
    /// of surfaces. Preserve bounded motion, but never interpolate cuts.
    pub fn continues(&self, old: &Self) -> bool {
        let limit = self.radius.min(old.radius) * 0.4;
        (self.eye - old.eye).length() <= limit
            && self.forward.dot(old.forward) >= 0.94
            && self.up.dot(old.up) >= 0.94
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
            || self.motion.lights.len() != next.motion.lights.len()
            || !self.motion.lights.iter().zip(&next.motion.lights).all(|(a, b)| {
                if self.temporal {
                    light_follows(a, b)
                } else {
                    bytemuck::bytes_of(a) == bytemuck::bytes_of(b)
                }
            })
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
                eye: Vec3::ZERO,
                forward: v3(0., 0., -1.),
                up: Vec3::Y,
                radius: 1.,
                focus: None,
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
        assert!(light_follows(&original, &pan));
        for change in [
            GpuLight { pos: [1., 3., 3., 0.], ..pan },
            GpuLight { u: [0., 0., 1., 2.], ..pan },
            GpuLight { v: [0., 0.49, 0., 0.], ..pan },
            GpuLight { radiance: [3., 4., 4., 0.], ..pan },
            GpuLight::sphere(v3(1., 2., 3.), 0.1, Vec3::Y),
        ] {
            assert!(!light_follows(&original, &change));
        }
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
        let mut focus_off = frame();
        focus_off.motion.focus = None;
        assert!(with_focus.next_step(&a, &b, &focus_off, &[1, 2, 3], k).is_none());
    }
}
