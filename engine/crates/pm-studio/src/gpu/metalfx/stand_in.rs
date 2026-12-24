//! Keeping a moving picture moving while Metal compiles.
//!
//! Mist, a glowing thing or glass coming into view can ask for pipelines that
//! were not needed before, and those take seconds. A picture someone scrubs or
//! plays through is traced with the nearest ones already here meanwhile. It
//! may lack the new thing's haze or its cleaner light for that long. A picture
//! at rest and an export always wait for their own.
use super::MetalFX;
use crate::gpu::{
    CAP_ENVIRONMENT_MAP, CAP_HIDDEN_PRIMARY, CAP_HIDDEN_SECONDARY, CAP_TEXTURE_COLOR_ALPHA, Renderer,
    SPEC_ENV_TEX, SPEC_GLOW, SPEC_INSTANCE_COLOR, SPEC_LIGHT_TREE, SPEC_MAPPED_EMISSION, SPEC_SHADOW_CATCHER, SPEC_VERTEX_COLOR,
    SPEC2_BEAD_BLAST, SPEC2_FILTERED_SHADOWS, SPEC2_HAIR, SPEC2_HETERO_VOL, SPEC2_LIGHT_LINKS, SPEC2_LOOKS,
    SPEC2_TRANSFORMED_INSTANCES, TraceKernel, glow,
};
use std::thread::JoinHandle;

/// The mode of moving frames in trace.wgsl.
const MODE: u32 = 2;
/// These say what is bound or how it is read, so they must be the same.
const SAME: u32 = CAP_ENVIRONMENT_MAP | SPEC_ENV_TEX | SPEC_SHADOW_CATCHER | SPEC_INSTANCE_COLOR | SPEC_MAPPED_EMISSION;
/// Without these a stand-in would show what is hidden, or whole cards where
/// their pictures are cut out. A plain see-through thing may be solid so long.
const NEEDED: u32 = CAP_HIDDEN_PRIMARY | CAP_HIDDEN_SECONDARY | CAP_TEXTURE_COLOR_ALPHA | SPEC_VERTEX_COLOR | SPEC_LIGHT_TREE;
/// The shader checks for these again as it runs, so one too many is harmless.
const SPARE2: u32 = SPEC2_HAIR | SPEC2_BEAD_BLAST | SPEC2_HETERO_VOL | SPEC2_LIGHT_LINKS | SPEC2_FILTERED_SHADOWS
    | SPEC2_TRANSFORMED_INSTANCES | SPEC2_LOOKS;

/// The pipelines of one moving frame.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Set {
    trace: u32,
    caps2: u32,
    /// The mask its glow pass was made for.
    glow: u32,
    guides: u32,
}

struct Built {
    set: Set,
    trace: Option<wgpu::ComputePipeline>,
    glow: Option<wgpu::ComputePipeline>,
    guides: Option<(wgpu::ComputePipeline, Option<wgpu::ComputePipeline>)>,
}

#[derive(Default)]
pub(in crate::gpu) struct StandIn {
    known: Vec<Set>,
    job: Option<(Set, JoinHandle<Built>)>,
    now: Option<Set>,
}

impl StandIn {
    /// The guides that belong to the stand-in this frame was traced with.
    pub(in crate::gpu) fn guides(&self) -> Option<u32> {
        self.now.map(|set| set.guides)
    }

    fn nearest(&self, mask: u32, caps2: u32) -> Option<Set> {
        let fits = |s: &&Set| {
            (s.trace ^ mask) & SAME == 0
                && mask & NEEDED & !s.trace == 0
                // The lists of glowing triangles are only there when asked for.
                && s.trace & !mask & SPEC_GLOW == 0
                && s.caps2 & !caps2 & !SPARE2 == 0
                && caps2 & !s.caps2 & SPEC2_TRANSFORMED_INSTANCES == 0
        };
        self.known.iter().filter(fits).copied().min_by_key(|s| {
            ((mask & !s.trace).count_ones() + (caps2 & !s.caps2).count_ones(), (s.trace & !mask).count_ones())
        })
    }
}

impl Renderer {
    /// Whether a moving frame can do without pipelines of its own for now.
    pub(in crate::gpu) fn has_stand_in(&self, mask: u32, caps2: u32) -> bool {
        self.moving && self.stand_in.nearest(mask, caps2).is_some()
    }

    fn wanted_set(&self, mask: u32, caps2: u32) -> Option<Set> {
        let guides = self.guide_cap_mask(self.specialized_cap_mask(false)?, MODE);
        Some(Set { trace: mask, caps2, glow: mask, guides })
    }

    /// Remember what a frame was traced with.
    pub(in crate::gpu) fn know_pipelines(&mut self, kernel: &TraceKernel, mask: Option<u32>) {
        if !kernel.use_rt || kernel.uses_reservoirs() || kernel.aniso_split.is_some() || !self.resolves_guides() {
            return;
        }
        let Some((trace, mask)) = kernel.mask.zip(mask) else { return };
        let Some(set) = self.wanted_set(mask, kernel.caps2).map(|set| Set { trace, ..set }) else { return };
        if !self.stand_in.known.contains(&set) {
            if self.stand_in.known.len() >= 12 {
                self.stand_in.known.remove(0);
            }
            self.stand_in.known.push(set);
        }
    }

    fn resolves_guides(&self) -> bool {
        self.metalfx.is_some()
    }

    /// Pick the pipelines of a moving frame whose own are not here yet, and
    /// have those built. False when it has all of them, or must wait.
    pub(in crate::gpu) fn trace_with_stand_in(&mut self, kernel: &mut TraceKernel) -> bool {
        let stood_in = self.stand_in.now.take().is_some();
        let plain = kernel.use_rt && !kernel.uses_reservoirs() && kernel.aniso_split.is_none();
        let wanted = kernel.mask.filter(|_| plain).and_then(|mask| self.wanted_set(mask, kernel.caps2));
        // A frame that cannot do without waits for what is on its way to it.
        let done = |(set, job): &mut (Set, JoinHandle<Built>), wait: bool| job.is_finished() || wait && Some(*set) == wanted;
        let wait = !self.moving;
        if let Some((_, job)) = self.stand_in.job.take_if(|job| done(job, wait)) {
            // A failed build is made again by the frame that needs it.
            if let Ok(built) = job.join() {
                self.keep_built(built);
            }
        }
        let (Some(want), Some(rt), Some(fx)) = (wanted, self.rt.as_ref(), self.metalfx.as_ref()) else { return false };
        let trace = rt.find_specialized_trace(want.trace, want.caps2, MODE).is_none();
        let glow = want.glow & SPEC_GLOW != 0 && !self.glow.has_add(want.glow);
        let guides = fx.find_guide_pipeline(want.guides, MODE).is_none();
        if !self.moving || !(trace || glow || guides) {
            // What the stand-in got wrong must not linger in the next frames.
            self.history_valid &= !stood_in;
            return false;
        }
        let ready = |s: &Set| {
            rt.trace_specialized.contains_key(&(s.trace, s.caps2, MODE))
                && (s.glow & SPEC_GLOW == 0 || self.glow.has_add(s.glow))
                && fx.find_guide_pipeline(s.guides, MODE).is_some()
        };
        let Some(set) = self.stand_in.nearest(want.trace, want.caps2).filter(ready) else { return false };
        if self.stand_in.job.is_none() {
            let device = self.device.clone();
            let (module, pl) = (rt.module.clone(), rt.pl.clone());
            let (guide_module, guide_pl) = (fx.guide_module.clone(), fx.guide_pl.clone());
            let job = std::thread::Builder::new().name("pm-studio-pipelines".into()).spawn(move || {
                let device = &device;
                std::thread::scope(|scope| {
                    let trace = trace.then(|| {
                        scope.spawn(|| Self::compile_specialized(device, &pl, &module, want.trace, want.caps2, MODE))
                    });
                    Built {
                        set: want,
                        glow: glow.then(|| glow::add_pipeline(device, &pl, &module, want.glow)),
                        guides: guides.then(|| MetalFX::compile_guides(device, &guide_pl, &guide_module, want.guides, MODE)),
                        trace: trace.and_then(|job| job.join().ok()),
                    }
                })
            });
            let Ok(job) = job else { return false };
            self.stand_in.job = Some((want, job));
        }
        kernel.mask = Some(set.trace);
        kernel.caps2 = set.caps2;
        kernel.glow_add = self.ensure_glow_add(Some(set.glow));
        self.stand_in.now = Some(set);
        true
    }

    fn keep_built(&mut self, built: Built) {
        let Built { set, trace, glow, guides } = built;
        if let Some(rt) = self.rt.as_mut() {
            rt.trace_specialized.extend(trace.map(|p| ((set.trace, set.caps2, MODE), p)));
        }
        self.glow.keep_add(set.glow, glow);
        if let Some(fx) = self.metalfx.as_mut() {
            fx.guides_specialized.extend(guides.map(|p| ((set.guides, MODE), p)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environment::Volume;
    use crate::math::v3;

    fn street(hazy: bool) -> crate::scene::Scene {
        let mut scene = glow::tests::street();
        if hazy {
            scene.world.volumes.push(Volume { center: v3(0., 1., 0.), size: v3(3., 2., 3.), shape: crate::environment::VolumeShape::Box, density: 0.2, color: v3(0.8, 0.8, 0.8), anisotropy: 0. });
        }
        scene
    }

    /// Haze comes into a moving picture: the next frame does not wait for its
    /// pipelines, and once they are there the frames are what they would be.
    #[test]
    fn a_moving_picture_does_not_wait_for_pipelines() {
        let play = |moving: bool| {
            let mut r = Renderer::new(192, 108).unwrap();
            let show = |r: &mut Renderer, hazy| {
                let scene = street(hazy);
                r.set_scene(&scene, &scene.prepare());
            };
            let frame = |r: &mut Renderer, afresh| {
                r.render_instant_metalfx_texture(192, 108, 1, 3, 1, afresh, false, false).unwrap();
            };
            r.moving = moving;
            // Pictures that share light between pixels have pipelines apart.
            (r.resampled_lighting, r.resampled_gi) = (false, false);
            show(&mut r, false);
            if !r.uses_hardware_rt() || !r.metalfx_enabled { return None; }
            // The first pictures have nothing to fall back on.
            frame(&mut r, true);
            frame(&mut r, true);
            assert!(r.stand_in.now.is_none() && r.stand_in.job.is_none());
            assert_eq!(r.stand_in.known.len(), 1);
            show(&mut r, true);
            frame(&mut r, true);
            assert_eq!(r.stand_in.now.is_some(), moving);
            assert_eq!(r.stand_in.job.is_some(), moving);
            // At rest it waits for what is on its way instead.
            r.moving = false;
            frame(&mut r, false);
            assert!(r.stand_in.now.is_none() && r.stand_in.job.is_none());
            // Nothing of the stand-in's picture is blended into this one.
            assert_eq!(r.timings.metalfx_history_available, !moving);
            show(&mut r, true);
            frame(&mut r, true);
            Some((r.stand_in.known.len(), r.radiance()))
        };
        let Some((sets, drawn)) = play(true) else { return };
        let (same, plain) = play(false).unwrap();
        assert_eq!((sets, same), (2, 2));
        assert!(drawn == plain, "another picture");
    }
}
