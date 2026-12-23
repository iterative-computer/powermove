//! Drop the caustic map from a moving shot while nobody can see it.
//!
//! Emitting photons and gathering them at every visible surface can cost more
//! than tracing the picture. Most large scenes contain something that could
//! focus light, yet few show a focus. Every so often, one frame measures how
//! far the map moved the displayed picture. Until the next measurement, the
//! frames leave it out when the answer is "less than one step of an 8-bit
//! display". Camera paths then carry that light themselves, so a focus that
//! drifts into view is noisy for a moment but never missing.
use super::Renderer;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

/// The largest change in any 16 × 16 block that still counts as invisible,
/// in steps of an 8-bit display.
const INVISIBLE: f32 = 1.;

/// How often to look, and whether to look at the same frames every time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cadence {
    /// Every 16 frames. Two exports of one shot take the same decisions.
    Export,
    /// Every 32 frames, applying each answer as soon as the GPU has it.
    Playback,
}
impl Cadence {
    fn period(self) -> u32 {
        match self {
            Self::Export => 16,
            Self::Playback => 32,
        }
    }
}

/// Looking again with every photon stalls one frame in sixteen for longer than
/// three others take. This fraction of them finds a focus just as well: grain
/// can only raise the measured change. The whole map returns before the light
/// counts as visible.
pub(super) const GLANCE: u32 = 8;

/// An exported frame may still be on the GPU when the next one begins.
const ANSWER_DELAY: u32 = 2;

struct Pending {
    asked: u32,
    state: Arc<AtomicU8>,
    submission: wgpu::SubmissionIndex,
}
const READY: u8 = 1;
const FAILED: u8 = 2;

struct Pass {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    dims: wgpu::Buffer,
    answer: wgpu::Buffer,
    readback: wgpu::Buffer,
}

#[derive(Default)]
pub(super) struct Watch {
    pass: Option<Pass>,
    pending: Option<Pending>,
    /// Frames since the shot began.
    age: u32,
    invisible: bool,
    probing: bool,
    /// Only between begin and finish, so stills never inherit a verdict.
    active: bool,
    #[cfg(test)]
    last: f32,
    /// Whether each watched frame used the map.
    #[cfg(test)]
    maps: Vec<bool>,
}

impl Watch {
    pub(super) fn muted(&self) -> bool {
        self.active && self.invisible && !self.probing
    }
    /// Looking again at a shot whose map was invisible so far.
    pub(super) fn glancing(&self) -> bool {
        self.active && self.invisible && self.probing
    }
    /// The trace writes its measurements while this lane is positive.
    pub(super) fn probe_flag(&self) -> f32 {
        f32::from(u8::from(self.active && self.probing))
    }
}

impl Renderer {
    pub(super) fn begin_caustic_watch(&mut self, cut: bool) {
        let cadence = self.watch_caustics.filter(|_| {
            // The catcher's focus is composited apart from the traced light.
            self.uses_photons(false) && self.precompute_caustics
                && self.uses_hardware_rt() && !self.has_shadow_catcher()
                // Without the map a native trace lights the floor straight
                // through glass. An answer comes frames after the glass, so
                // its shadow would change shape in the middle of a shot.
                && self.trace_mode() != 3
        });
        let Some(cadence) = cadence else {
            self.end_caustic_watch();
            return;
        };
        if cut {
            self.forget_caustic_watch();
        } else {
            self.caustic_watch.age += 1;
            self.read_caustic_watch(cadence);
        }
        let watch = &mut self.caustic_watch;
        watch.active = true;
        // Keep looking until the first answer is on its way.
        watch.probing = watch.age % cadence.period() == 0 && watch.pending.is_none();
        if watch.probing {
            self.ensure_full_ebuf();
        }
    }

    /// Nothing about the last shot applies to the next picture.
    pub(super) fn end_caustic_watch(&mut self) {
        self.forget_caustic_watch();
        self.caustic_watch.active = false;
    }

    fn forget_caustic_watch(&mut self) {
        let watch = &mut self.caustic_watch;
        if watch.pending.take().is_some() && let Some(pass) = &watch.pass {
            pass.readback.unmap();
        }
        watch.age = 0;
        watch.invisible = false;
        watch.probing = false;
    }

    fn read_caustic_watch(&mut self, cadence: Cadence) {
        let watch = &mut self.caustic_watch;
        let Some(pending) = &watch.pending else { return };
        match cadence {
            Cadence::Export => {
                if watch.age - pending.asked < ANSWER_DELAY { return }
                let _ = self.device.poll(wgpu::PollType::Wait {
                    submission_index: Some(pending.submission.clone()),
                    timeout: None,
                });
            }
            Cadence::Playback => { let _ = self.device.poll(wgpu::PollType::Poll); }
        }
        let state = pending.state.load(Ordering::Acquire);
        if state == 0 { return }
        let pass = watch.pass.as_ref().unwrap();
        // Without an answer, keep the map.
        let mut change = f32::INFINITY;
        if state == READY && let Ok(data) = pass.readback.slice(..).get_mapped_range() {
            change = bytemuck::cast_slice::<u8, u32>(&data)[0] as f32 / 256.;
        }
        if state == READY { pass.readback.unmap(); }
        watch.pending = None;
        let returns = watch.invisible && change >= INVISIBLE;
        watch.invisible = change < INVISIBLE;
        #[cfg(test)]
        { watch.last = change; }
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!("STUDIO_CAUSTIC_WATCH change={change:.2}");
        }
        if returns {
            self.photons_emitted = 0.;
        }
    }

    pub(super) fn finish_caustic_watch(&mut self) {
        #[cfg(test)]
        {
            let used = !self.caustic_watch.muted();
            self.caustic_watch.maps.push(used);
        }
        if !std::mem::take(&mut self.caustic_watch.active) || !self.caustic_watch.probing {
            return;
        }
        let device = &self.device;
        let pass = self.caustic_watch.pass.get_or_insert_with(|| Pass::new(device));
        self.queue.write_buffer(&pass.dims, 0, bytemuck::cast_slice(&[self.width, self.height, 0, 0]));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("caustic watch"),
            layout: &pass.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: pass.dims.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.ebuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: pass.answer.as_entire_binding() },
            ],
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.clear_buffer(&pass.answer, 0, None);
        {
            let mut compute = enc.begin_compute_pass(&super::named_pass("studio caustic watch"));
            compute.set_pipeline(&pass.pipeline);
            compute.set_bind_group(0, &group, &[]);
            compute.dispatch_workgroups(self.width.div_ceil(128), self.height.div_ceil(128), 1);
        }
        enc.copy_buffer_to_buffer(&pass.answer, 0, &pass.readback, 0, 4);
        let submission = self.queue.submit([enc.finish()]);
        let state = Arc::new(AtomicU8::new(0));
        let done = state.clone();
        pass.readback.slice(..).map_async(wgpu::MapMode::Read, move |result| {
            done.store(if result.is_ok() { READY } else { FAILED }, Ordering::Release);
        });
        let asked = self.caustic_watch.age;
        self.caustic_watch.pending = Some(Pending { asked, state, submission });
    }
}

impl Pass {
    fn new(device: &wgpu::Device) -> Self {
        let entry = |binding: u32, ty: wgpu::BufferBindingType| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("caustic watch"),
            entries: &[
                entry(0, wgpu::BufferBindingType::Uniform),
                entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
                entry(2, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("caustic-watch.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/caustic-watch.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("caustic watch"),
            layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("caustic watch"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            })),
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let buffer = |label, size, usage| device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label), size, usage, mapped_at_creation: false,
        });
        use wgpu::BufferUsages as U;
        Self {
            dims: buffer("caustic watch size", 16, U::UNIFORM | U::COPY_DST),
            answer: buffer("caustic watch answer", 4, U::STORAGE | U::COPY_DST | U::COPY_SRC),
            readback: buffer("caustic watch readback", 4, U::MAP_READ | U::COPY_DST),
            pipeline,
            layout,
        }
    }
}

#[cfg(all(test, feature = "metalfx", target_os = "macos"))]
mod tests {
    use super::*;
    use crate::{
        environment::World,
        math::{Vec3, v3},
        mesh::{Mesh, sphere},
        scatter::Instance,
        scene::{Camera, GpuLight, Material, Object, Scene},
    };

    /// A glass ball above a matte floor in sunlight, seen from overhead.
    fn lens() -> Scene {
        let floor = Mesh {
            positions: vec![v3(-8., 0., -8.), v3(8., 0., -8.), v3(8., 0., 8.), v3(-8., 0., 8.)],
            normals: vec![Vec3::Y; 4],
            uvs: vec![[0.; 2]; 4],
            indices: vec![[0, 2, 1], [0, 3, 2]],
            ..Default::default()
        };
        let sun = 0.00465f32;
        Scene {
            meters_per_unit: 1.,
            world: World::default(),
            objects: vec![
                Object { mesh: floor, material: 0 },
                Object { mesh: sphere(Vec3::ZERO, 0.2, 48, 96), material: 1 },
            ],
            instances: vec![
                Instance::default(),
                Instance { object: 1, position: v3(0., 0.3, 0.), ..Default::default() },
            ],
            materials: vec![
                Material { specular: 0., ..Material::dielectric(Vec3::splat(0.7), 1.) },
                Material::glass(Vec3::splat(1.), 0.),
            ],
            camera: Camera::lens(v3(0.9, 1.2, 0.), Vec3::ZERO, 24., 0.),
            lights: vec![],
            extra_lights: vec![GpuLight::sun(
                Vec3::Y,
                sun,
                Vec3::splat(0.5 / (std::f32::consts::PI * sun.sin().powi(2))),
            )],
            environment: (Vec3::ZERO, Vec3::ZERO),
            backdrop: Vec3::ZERO,
            exposure: 1.,
            shadow_catcher: false,
            layers: None,
            scatters: vec![],
            terrains: vec![],
            displacements: vec![],
        }
    }

    #[test]
    fn only_a_focus_in_view_keeps_the_map() {
        let mut r = Renderer::new(192, 108).unwrap();
        let mut scene = lens();
        r.set_precomputed_caustics(true);
        r.watch_caustics = Some(Cadence::Export);
        r.set_scene(&scene, &scene.prepare());
        if !r.uses_hardware_rt() || !r.metalfx_enabled { return; }
        assert!(r.uses_photons(false));
        let shot = |r: &mut Renderer| {
            r.caustic_watch.maps.clear();
            for i in 0..20 {
                r.render_instant_metalfx_texture(192, 108, 1, 4, 1, i == 0, false, false).unwrap();
            }
            (std::mem::take(&mut r.caustic_watch.maps), r.caustic_watch.last)
        };
        let (maps, change) = shot(&mut r);
        assert!(change > 10., "the focus moved the picture by {change}");
        assert!(maps.iter().all(|&used| used));

        scene.camera = Camera::lens(v3(4.9, 1.2, 4.), v3(4., 0., 4.), 24., 0.);
        r.set_camera(&scene);
        let (maps, change) = shot(&mut r);
        assert!(change < INVISIBLE, "an empty floor moved by {change}");
        for (frame, used) in maps.into_iter().enumerate() {
            // The first answer arrives on the third frame. Look again at 16.
            assert_eq!(used, matches!(frame, 0 | 1 | 16), "frame {frame}");
        }

        // A still taken next is drawn in full.
        r.trace_instant_neural(1, 4, 64, true);
        assert!(!r.caustic_watch.muted());
    }

    /// Glass that comes into view has the shadow it keeps from its first frame.
    #[cfg(feature = "oidn")]
    #[test]
    fn a_native_video_keeps_the_map_for_glass_still_out_of_view() {
        use crate::oidn::Quality;
        let mut r = Renderer::new(192, 108).unwrap();
        if !r.has_hardware_rt() || !r.has_zero_copy_oidn() { return; }
        let mut away = lens();
        away.camera = Camera::lens(v3(4.9, 1.2, 4.), v3(4., 0., 4.), 24., 0.);
        r.set_precomputed_caustics(true);
        r.watch_caustics = Some(Cadence::Export);
        r.export_temporal = true;
        r.set_scene(&away, &away.prepare());
        assert!(r.uses_photons(false));
        for frame in 0..8 {
            if frame == 6 { r.set_camera(&lens()); }
            r.seed_salt = frame + 1;
            r.render_instant_cycles_texture(1, 4, Quality::Balanced, false).unwrap();
        }
        assert_eq!(r.caustic_watch.maps, [true; 8]);
    }
}
