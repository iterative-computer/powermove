//! Worker-owned GPU backend seam. Native document evaluation and Studio
//! integration live outside the renderer; the compositor owns ordinary blending.
pub use pm_model::Document;
use pm_gpu::TargetPool;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneRequest {
    pub composition: String,
    pub revision: u64,
    pub ticks: i64,
    pub width: u32,
    pub height: u32,
}
/// World-space surface in the exact scene/camera used for this request.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceHit {
    pub layer: String,
    pub instance: u32,
    pub point: [f32; 3],
    pub normal: [f32; 3],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denoise {
    None,
    Guided,
    Oidn,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Fast,
    QualityLive,
    /// Timeline playback can warm temporal history once at the start of a shot.
    QualityPlayback,
    QualityRefine {
        samples: u32,
    },
    Final {
        samples: u32,
        salt: u32,
        denoise: Denoise,
    },
}
/// A frozen document/resources source. Creation and rendering run on a worker.
pub trait Source: Send + Sync + std::any::Any {
    fn final_samples(&self, request: &SceneRequest) -> Result<u32, String>;
    fn create(
        &self,
        device: wgpu::Device,
        queue: wgpu::Queue,
        width: u32,
        height: u32,
    ) -> Result<Box<dyn Backend>, String>;
}
/// A sparse viewer overlay, never part of the rendered image.
#[derive(Clone, Debug)]
pub struct FocusGrid {
    pub width: u32,
    pub height: u32,
    pub points: Vec<[f32; 4]>,
}
pub trait Backend: Send {
    fn focus_grid(&mut self, _request: &SceneRequest) -> Option<FocusGrid> { None }
    fn layer_failures(&self) -> &[crate::LayerFailure] { &[] }
    fn pick_surface(&mut self, _request: &SceneRequest, _tier: Tier, _x: f32, _y: f32) -> Result<Option<SurfaceHit>, String> {
        Ok(None)
    }
    /// Retain GPU resources when a new immutable document source replaces one.
    fn update_source(&mut self, _source: &dyn std::any::Any) -> bool {
        false
    }
    fn begin_frame(&mut self);
    fn prewarm(&mut self, _document: &pm_model::Document, _request: &SceneRequest, _tier: Tier) {}
    fn counters(&self) -> Counters;
    /// Premultiplied display-sRGB pixels in compositor (bottom-up) row order.
    fn render(
        &mut self,
        layer: &str,
        request: &SceneRequest,
        tier: Tier,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<wgpu::Texture, String>;
    /// Optional combined render for a contiguous group of unmodified Studio
    /// layers. Returning `Ok(None)` falls back to rendering each layer alone.
    fn render_layers(
        &mut self,
        _layers: &[&str],
        _request: &SceneRequest,
        _tier: Tier,
        _encoder: &mut wgpu::CommandEncoder,
    ) -> Result<Option<wgpu::Texture>, String> {
        Ok(None)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub revision: u64,
    pub preview: Tier,
    pub seed: u32,
    pub denoise: Denoise,
}
impl Settings {
    /// Keep the sampling pattern stable across video frames. Subframes
    /// inside one exposure still need distinct draws, even on a hold.
    pub(crate) fn for_shutter(mut self, ordinal: u32) -> Self {
        self.seed = self.seed.wrapping_add(ordinal);
        self
    }

    // Ticks select scene state, never the Monte Carlo sequence.
    fn export_tier(self, samples: u32, shutters: u32) -> Tier {
        Tier::Final {
            samples: samples.div_ceil(shutters.max(1)).max(4),
            salt: self.seed,
            denoise: self.denoise,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            revision: 0,
            preview: Tier::QualityLive,
            seed: 1,
            denoise: Denoise::Guided,
        }
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    pub samples: u32,
    pub traces: u64,
    pub geometry_uploads: u64,
    pub scene_updates: u64,
    pub blas_builds: u64,
}
pub(crate) struct Pass {
    source: Arc<dyn Source>,
    backend: Option<Box<dyn Backend>>,
}
impl Pass {
    pub fn focus_grid(&mut self, request: &SceneRequest) -> Option<FocusGrid> {
        self.backend.as_mut()?.focus_grid(request)
    }
    pub fn layer_failures(&self) -> &[crate::LayerFailure] {
        self.backend.as_ref().map_or(&[],|backend|backend.layer_failures())
    }
    pub fn pick_surface(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, request: &SceneRequest, tier: Tier, x:f32, y:f32) -> Result<Option<SurfaceHit>, String> {
        if self.backend.is_none() {
            self.backend = Some(self.source.create(device.clone(), queue.clone(), request.width, request.height)?);
        }
        self.backend.as_mut().unwrap().pick_surface(request,tier,x,y)
    }
    pub fn new(source: Arc<dyn Source>) -> Self {
        Self {
            source,
            backend: None,
        }
    }
    pub fn replace_source(&mut self, source: Arc<dyn Source>) {
        if self
            .backend
            .as_mut()
            .is_some_and(|b| !b.update_source(source.as_ref()))
        {
            self.backend = None;
        }
        self.source = source;
    }
    pub fn begin_frame(&mut self) {
        if let Some(backend) = &mut self.backend {
            backend.begin_frame();
        }
    }
    pub fn prewarm(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        document: &pm_model::Document,
        request: &SceneRequest,
        tier: Tier,
    ) {
        if self.backend.is_none()
            && let Ok(backend) = self.source.create(
                device.clone(),
                queue.clone(),
                request.width.max(1),
                request.height.max(1),
            )
        {
            self.backend = Some(backend);
        }
        if let Some(backend) = &mut self.backend {
            backend.prewarm(document, request, tier);
        }
    }
    pub fn counters(&self) -> Counters {
        self.backend
            .as_ref()
            .map_or_else(Counters::default, |b| b.counters())
    }
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pool: &mut TargetPool,
        layer: &str,
        request: &SceneRequest,
        settings: Settings,
        final_output: bool,
        shutters: u32,
    ) -> Result<super::Rendered3d, super::Error3d> {
        let tier = if final_output {
            let samples = self.source.final_samples(request)?;
            if samples == 0 {
                return Err("Studio sample count must be positive".into());
            }
            settings.export_tier(samples, shutters)
        } else {
            settings.preview
        };
        if self.backend.is_none() {
            self.backend = Some(self.source.create(
                device.clone(),
                queue.clone(),
                request.width,
                request.height,
            )?);
        }
        let texture = self
            .backend
            .as_mut()
            .unwrap()
            .render(layer, request, tier, encoder)?;
        let color = pool.take(
            device,
            texture.width(),
            texture.height(),
            texture.format(),
            pm_gpu::target::working_usage(),
        );
        encoder.copy_texture_to_texture(
            texture.as_image_copy(),
            color.texture.as_image_copy(),
            texture.size(),
        );
        Ok(super::Rendered3d {
            color,
            depth: None,
            color_space: super::OutputColor3d::Encoded,
        })
    }
    #[allow(clippy::too_many_arguments)]
    pub fn render_layers(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pool: &mut TargetPool,
        layers: &[&str],
        request: &SceneRequest,
        settings: Settings,
        final_output: bool,
        shutters: u32,
    ) -> Result<Option<super::Rendered3d>, super::Error3d> {
        let tier = if final_output {
            let samples = self.source.final_samples(request)?;
            if samples == 0 {
                return Err("Studio sample count must be positive".into());
            }
            settings.export_tier(samples, shutters)
        } else {
            settings.preview
        };
        if self.backend.is_none() {
            self.backend = Some(self.source.create(
                device.clone(),
                queue.clone(),
                request.width,
                request.height,
            )?);
        }
        let Some(texture) = self
            .backend
            .as_mut()
            .unwrap()
            .render_layers(layers, request, tier, encoder)?
        else {
            return Ok(None);
        };
        let color = pool.take(
            device,
            texture.width(),
            texture.height(),
            texture.format(),
            pm_gpu::target::working_usage(),
        );
        encoder.copy_texture_to_texture(
            texture.as_image_copy(),
            color.texture.as_image_copy(),
            texture.size(),
        );
        Ok(Some(super::Rendered3d {
            color,
            depth: None,
            color_space: super::OutputColor3d::Encoded,
        }))
    }
}

#[test]
fn studio_export_sampling_repeats_per_exposure_but_separates_shutter_samples() {
    let settings = Settings { seed: u32::MAX, ..Settings::default() };
    let exposure = || (0..3)
        .map(|i| settings.for_shutter(i).export_tier(32, 3))
        .collect::<Vec<_>>();
    let first = exposure();
    assert_eq!(first, exposure());
    for (tier, salt) in first.into_iter().zip([u32::MAX, 0, 1]) {
        assert_eq!(tier, Tier::Final { samples: 11, salt, denoise: settings.denoise });
    }
    assert_eq!(settings.export_tier(4, 1), settings.for_shutter(0).export_tier(4, 4));
}
