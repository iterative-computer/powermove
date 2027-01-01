//! Programs a picture would wait for, made on threads of their own. Vulkan's
//! drivers take seconds over one. A picture that gives way to newer input does
//! so meanwhile; the program is made on, and the next picture takes it.
use super::{Rt, TraceKernel};
use std::{collections::HashMap, thread::JoinHandle};

/// Puts a made program where it is kept.
type Keep = Box<dyn FnOnce(&mut Rt) + Send>;

/// A program by what it is kept under in [`Rt`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Program {
    Trace((u32, u32, u32)),
    Split((u32, u32, u32)),
    OpaqueNative(u32),
    Resampled((bool, u32, u32, u32, u32)),
    Photons(Option<u32>, bool),
}
pub(super) type Ahead = (Program, JoinHandle<Keep>);

/// The thread's name: who tells the person what 3D waits for leaves these out,
/// and counts [`wait_for`].
pub const THREAD: &str = "pm-studio-pipeline";

/// Waits until `there`: false when the picture gives way first.
pub(super) fn wait_for(cancelled: &dyn Fn() -> bool, mut there: impl FnMut() -> bool) -> bool {
    if there() {
        return true;
    }
    wgpu::watched(Some("trace programs"), || {
        while !there() {
            if cancelled() {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        true
    })
}

/// Keeps a made program; `most` of its kind are kept.
pub(super) fn insert<K: Eq + std::hash::Hash, P>(kept: &mut HashMap<K, P>, most: usize, key: K, made: P) {
    if kept.len() >= most {
        kept.clear();
    }
    kept.insert(key, made);
}

impl super::Renderer {
    /// Whether the programs [`Self::prepare_trace`] needs are there: false when
    /// the picture gives way first. A view in motion keeps to the programs of
    /// its first picture, and Metal makes one quickly enough to wait for it.
    pub(super) fn trace_programs_come(
        &mut self, mode_opt: u32, photons: bool, bounces: u32, path_guiding: bool, cancelled: &dyn Fn() -> bool,
    ) -> bool {
        if cfg!(target_os = "macos") || self.live || !self.uses_hardware_rt() {
            return true;
        }
        let kernel = self.choose_trace(mode_opt, photons, bounces, path_guiding);
        let wanted = self.programs_of(&kernel, photons);
        wait_for(cancelled, || self.programs_come(&wanted))
    }

    fn programs_of(&mut self, kernel: &TraceKernel, photons: bool) -> Vec<Program> {
        let (mode, caps2) = (kernel.mode_opt, kernel.caps2);
        let mut wanted = Vec::new();
        if kernel.uses_reservoirs() {
            self.ensure_resampled_source();
            wanted.push(Program::Resampled(kernel.reservoir_key()));
        } else if kernel.opaque_native {
            wanted.push(Program::OpaqueNative(self.effective_scene_caps2(3) & super::SPEC2_MIRRORS));
        } else if let Some(mask) = kernel.aniso_split {
            self.ensure_aniso_split_base();
            wanted.push(Program::Split((mask, caps2, mode)));
        } else if let Some(mask) = kernel.mask {
            wanted.push(Program::Trace((mask, caps2, mode)));
            if mode == 3 && self.glow_aim.splits() {
                wanted.push(Program::Trace((mask, caps2 & !super::SPEC2_GLOWS, mode)));
            }
        }
        if photons {
            let mask = if mode == 2 { kernel.mask } else { None };
            wanted.push(Program::Photons(mask, self.photon_replay.is_some()));
        }
        wanted
    }

    /// Takes what has been made, and has the rest of `wanted` made.
    fn programs_come(&mut self, wanted: &[Program]) -> bool {
        let Some(rt) = self.rt.as_mut() else { return true };
        for (_, job) in rt.ahead.extract_if(.., |(_, job)| job.is_finished()).collect::<Vec<_>>() {
            // One that failed is made again by the picture, which then tells why.
            let Ok(keep) = job.join() else { return true };
            keep(rt);
        }
        wanted.iter().fold(true, |there, program| {
            there & (rt.holds(program) || !rt.make_ahead(&self.device, *program))
        })
    }
}

impl Rt {
    fn holds(&self, program: &Program) -> bool {
        match program {
            Program::Trace((mask, caps2, mode)) => self.find_specialized_trace(*mask, *caps2, *mode).is_some(),
            Program::Split(key) => self.aniso_split.as_ref().is_none_or(|split| split.pipelines.contains_key(key)),
            Program::OpaqueNative(caps2) => self.opaque_native[usize::from(*caps2 != 0)].is_some(),
            Program::Resampled(key) => self.resampled.contains_key(key),
            Program::Photons(mask, _) => self.find_specialized_photons(*mask).is_some(),
        }
    }

    /// Whether `program` is being made: false where the picture has to.
    fn make_ahead(&mut self, device: &wgpu::Device, program: Program) -> bool {
        if self.ahead.iter().any(|(ahead, _)| *ahead == program) {
            return true;
        }
        type R = super::Renderer;
        let (device, pl, module) = (device.clone(), self.pl.clone(), self.module.clone());
        let make: Box<dyn FnOnce() -> Keep + Send> = match program {
            Program::Trace(key) => Box::new(move || {
                let made = R::compile_specialized(&device, &pl, &module, key.0, key.1, key.2);
                Box::new(move |rt| insert(&mut rt.trace_specialized, 24, key, made))
            }),
            Program::Split(key) => {
                let Some(split) = &self.aniso_split else { return false };
                let (pl, module) = (split.pl.clone(), split.module.clone());
                Box::new(move || {
                    let made = R::compile_aniso_split_pair(&device, &pl, &module, key.0, key.1, key.2);
                    Box::new(move |rt| if let Some(split) = &mut rt.aniso_split {
                        insert(&mut split.pipelines, 16, key, made);
                    })
                })
            }
            Program::OpaqueNative(caps2) => Box::new(move || {
                let made = R::compile_opaque_native(&device, &pl, &module, caps2);
                Box::new(move |rt| rt.opaque_native[usize::from(caps2 != 0)] = Some(made))
            }),
            Program::Resampled(key) => {
                let Some((module, pl)) = self.resampled_src.clone() else { return false };
                Box::new(move || {
                    let made = R::compile_resampled(&device, &pl, &module, key);
                    Box::new(move |rt| insert(&mut rt.resampled, 16, key, made))
                })
            }
            Program::Photons(mask, replay) => Box::new(move || {
                let made = R::compile_photons(&device, &pl, &module, mask, replay);
                Box::new(move |rt| insert(&mut rt.photons, 8, mask, made))
            }),
        };
        let job = std::thread::Builder::new().name(THREAD.into()).spawn(make);
        job.map(|job| self.ahead.push((program, job))).is_ok()
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    #[test]
    fn a_picture_gives_way_while_its_programs_are_made() {
        let scene = crate::scene::preset("hero", "starlight", 0.).unwrap();
        let prepared = scene.prepare();
        let renderer = || super::super::Renderer::new(64, 40).ok().filter(|r| r.hardware_rt);
        let (Some(mut r), Some(mut other)) = (renderer(), renderer()) else { return };
        for r in [&mut r, &mut other] {
            r.set_scene(&scene, &prepared);
            r.resampled_gi = false;
        }
        r.trace_interruptible(8, 4, true, 64, &|| true);
        assert_eq!(r.samples, 0, "it waited for its programs");
        r.trace_with_progress(8, 4, true, 64, &|_, _| false);
        assert_eq!(r.samples, 0, "a refining picture waited for its programs");
        assert!(!r.rt.as_ref().unwrap().ahead.is_empty());
        // The next one takes them, and draws what one draws that never gave way.
        r.trace(8, 4, true, 64);
        assert!(r.rt.as_ref().unwrap().ahead.is_empty());
        other.trace(8, 4, true, 64);
        assert!(r.linear_beauty() == other.linear_beauty());
    }
}
