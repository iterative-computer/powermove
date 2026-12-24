//! Pipelines for the other view of a playing scene, built before it is opened.
//!
//! A frame through a lens is traced by other pipelines than one without: a lens
//! sees a different point of a glowing surface with every path, so no pass can
//! add its light afterwards. Viewport has no lens. The first switch from Camera
//! in a scene with a lens and something that glows used to stop playback for
//! seconds, until Metal had compiled them. So did a cut to a shot with a lens.
use super::{LensPass, MetalFX};
use crate::gpu::{Renderer, SPEC_GLOW, TraceKernel, glow};
use std::thread::JoinHandle;

/// The mode of playing frames in trace.wgsl.
const MODE: u32 = 2;
/// Playing frames before the build starts. The first ones may still need
/// pipelines of their own, and a short look at a scene needs no others.
const AFTER: u32 = 16;

type Pipe = wgpu::ComputePipeline;

#[derive(Default)]
pub(in crate::gpu) struct OtherLens {
    frames: u32,
    job: Option<(bool, JoinHandle<Built>)>,
}

#[derive(Clone, Copy)]
enum Trace {
    Plain,
    /// Brushed metal in a pass of its own.
    Split,
    Reservoirs(u32),
}

/// What the other view lacks. The masks are those its frames will ask for.
#[derive(Clone, Copy)]
struct Wanted {
    mask: u32,
    caps2: u32,
    trace: Option<Trace>,
    glow: bool,
    guides: Option<u32>,
    lens: bool,
}

struct Built {
    wanted: Wanted,
    trace: Vec<Pipe>,
    glow: Option<Pipe>,
    guides: Option<(Pipe, Option<Pipe>)>,
    lens: Option<LensPass>,
}

impl Renderer {
    /// Take over what was built, before a frame picks its pipelines. A frame of
    /// the view it was built for waits for the rest of it.
    pub(in crate::gpu) fn take_other_lens(&mut self) {
        let lens = self.base.cam_pos[3] > 0.;
        let Some((_, job)) = self.other_lens.job.take_if(|(of, job)| *of == lens || job.is_finished()) else { return };
        // A failed build is made again by the frame that needs it.
        let Ok(built) = job.join() else { return };
        let Wanted { mask, caps2, trace, guides, .. } = built.wanted;
        if let Some(rt) = self.rt.as_mut() {
            let mut pipes = built.trace.into_iter();
            match trace {
                Some(Trace::Plain) => rt.trace_specialized.extend(pipes.next().map(|p| ((mask, caps2, MODE), p))),
                Some(Trace::Split) => {
                    if let (Some(split), Some(a), Some(b)) = (rt.aniso_split.as_mut(), pipes.next(), pipes.next()) {
                        split.pipelines.insert((mask, caps2, MODE), (a, b));
                    }
                }
                Some(Trace::Reservoirs(flags)) => {
                    rt.resampled.extend(pipes.next().map(|p| ((false, mask, caps2, MODE, flags), p)));
                }
                None => {}
            }
        }
        self.glow.keep_add(mask, built.glow);
        if let Some(fx) = self.metalfx.as_mut() {
            fx.guides_specialized.extend(guides.zip(built.guides).map(|(guides, pipes)| ((guides, MODE), pipes)));
            if fx.lens.is_none() {
                fx.lens = built.lens;
            }
        }
    }

    /// Start on what the other view of this scene lacks.
    pub(in crate::gpu) fn build_other_lens(&mut self, kernel: &TraceKernel, photons: bool) {
        if !self.other_lens_ahead {
            self.other_lens.frames = 0;
            return;
        }
        self.other_lens.frames = self.other_lens.frames.saturating_add(1);
        if self.other_lens.frames < AFTER || self.other_lens.job.is_some() || !kernel.use_rt {
            return;
        }
        let aperture = self.base.cam_pos[3];
        let lens = aperture <= 0.;
        self.base.cam_pos[3] = f32::from(lens);
        let masks = self.trace_mask(photons, MODE).zip(self.specialized_cap_mask(false));
        let (caps2, guides) = (self.effective_scene_caps2(MODE), masks.map(|(_, mask)| self.guide_cap_mask(mask, MODE)));
        self.base.cam_pos[3] = aperture;
        let (Some((mask, _)), Some(guides), Some(rt), Some(fx)) = (masks, guides, &self.rt, &self.metalfx) else { return };

        let trace = if kernel.uses_reservoirs() {
            let (.., flags) = kernel.reservoir_key();
            (!rt.resampled.contains_key(&(false, mask, caps2, MODE, flags))).then_some(Trace::Reservoirs(flags))
        } else if self.use_aniso_split(Some(mask)).is_some() {
            let split = rt.aniso_split.as_ref();
            split.is_some_and(|s| !s.pipelines.contains_key(&(mask, caps2, MODE))).then_some(Trace::Split)
        } else {
            rt.find_specialized_trace(mask, caps2, MODE).is_none().then_some(Trace::Plain)
        };
        let wanted = Wanted {
            mask,
            caps2,
            trace,
            glow: mask & SPEC_GLOW != 0 && !self.glow.has_add(mask),
            guides: fx.find_guide_pipeline(guides, MODE).is_none().then_some(guides),
            lens: lens && fx.lens.is_none(),
        };
        if trace.is_none() && !wanted.glow && wanted.guides.is_none() && !wanted.lens {
            return;
        }
        let device = self.device.clone();
        let plain = (rt.module.clone(), rt.pl.clone());
        let split = rt.aniso_split.as_ref().map(|s| (s.module.clone(), s.pl.clone()));
        let reservoirs = rt.resampled_src.clone();
        let guide = (fx.guide_module.clone(), fx.guide_pl.clone());
        let job = std::thread::Builder::new().name("pm-studio-other-view".into()).spawn(move || {
            let (device, rt) = (&device, &plain);
            std::thread::scope(|scope| {
                // Half the work each.
                let trace = scope.spawn(|| match (wanted.trace, &split, &reservoirs) {
                    (Some(Trace::Plain), ..) => vec![Self::compile_specialized(device, &rt.1, &rt.0, mask, caps2, MODE)],
                    (Some(Trace::Split), Some((module, pl)), _) => {
                        let (a, b) = Self::compile_aniso_split_pair(device, pl, module, mask, caps2, MODE);
                        vec![a, b]
                    }
                    (Some(Trace::Reservoirs(flags)), _, Some((module, pl))) => {
                        vec![Self::compile_resampled(device, pl, module, (false, mask, caps2, MODE, flags))]
                    }
                    _ => vec![],
                });
                Built {
                    wanted,
                    glow: wanted.glow.then(|| glow::add_pipeline(device, &rt.1, &rt.0, mask)),
                    guides: wanted.guides.map(|mask| MetalFX::compile_guides(device, &guide.1, &guide.0, mask, MODE)),
                    lens: wanted.lens.then(|| LensPass::new(device)),
                    trace: trace.join().unwrap_or_default(),
                }
            })
        });
        self.other_lens.job = job.ok().map(|job| (lens, job));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::v3;
    use crate::scene::Camera;

    /// How many pipelines a playing frame may pick from.
    fn known(r: &Renderer) -> [usize; 4] {
        let (rt, fx) = (r.rt.as_ref().unwrap(), r.metalfx.as_ref().unwrap());
        [rt.trace_specialized.len() + rt.resampled.len(), r.glow.adds(), fx.guides_specialized.len(), usize::from(fx.lens.is_some())]
    }

    #[test]
    fn the_first_switch_of_view_compiles_nothing() {
        let shot = |f_stop| {
            let mut scene = glow::tests::street();
            scene.camera = Camera::lens(v3(0., 1.6, 6.), v3(0., 0., 0.), 35., f_stop);
            scene
        };
        for (from, to) in [(1.4, 0.), (0., 1.4)] {
            let play = |ahead: bool| {
                let mut r = Renderer::new(192, 108).unwrap();
                let scene = shot(from);
                r.set_scene(&scene, &scene.prepare());
                if !r.uses_hardware_rt() || !r.metalfx_enabled { return None; }
                r.other_lens_ahead = ahead;
                let frame = |r: &mut Renderer, first| {
                    r.render_instant_metalfx_texture(192, 108, 1, 3, 1, first, false, false).unwrap();
                };
                for i in 0..AFTER { frame(&mut r, i == 0); }
                assert_eq!(r.other_lens.job.is_some(), ahead);
                r.set_camera(&shot(to));
                r.take_other_lens();
                let before = known(&r);
                frame(&mut r, true);
                Some((before, known(&r), r.radiance()))
            };
            let Some((before, after, drawn)) = play(true) else { return };
            assert_eq!(before, after, "f/{from} to f/{to}");
            let (without, then, plain) = play(false).unwrap();
            assert_ne!(without, then, "both views share their pipelines: nothing was tested");
            assert_eq!(after, then);
            assert!(drawn == plain, "f/{from} to f/{to}: another picture");
        }
    }
}
