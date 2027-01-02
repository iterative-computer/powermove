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
    /// Set for a motion-blur sample of a scene where only some layers blur.
    pub still: Option<Arc<Still>>,
}
/// The part of a motion-blur sample that does not blur: every layer but
/// `moving`, with the camera, lights and world, stays at `ticks` (the frame's
/// own time). `moving` is placed where the sample's camera would see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Still {
    pub ticks: i64,
    pub moving: Vec<String>,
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
    /// Moving frames of this size are likely next, after a picture at rest or
    /// `moving` ones of another size: get what they need ready, without
    /// waiting for it. Whether it is.
    fn expect_motion(&mut self, _width: u32, _height: u32, _moving: bool) -> bool { true }
    /// Playback will soon reach `requests`, in this order: the first frames of
    /// shots that bring models of their own. Load them on another thread,
    /// reading from `source`, and get the first that takes long ready as a
    /// whole, to go on with it when its frame comes.
    fn expect_shots(&mut self, _source: &dyn std::any::Any, _requests: &[SceneRequest], _tier: Tier) {}
    /// Whether [`Self::expect_shots`] has anything to do for these now.
    fn needs_shots(&mut self, _requests: &[SceneRequest]) -> bool { false }
    /// Let go of the shots that are ready but not on screen.
    fn release_shots(&mut self) {}
    /// Whether [`Self::release_shots`] has anything to let go of.
    fn holds_shots(&self) -> bool { false }
    /// Nothing is drawn for now: let go of what only the next traced frame
    /// needs, and keep what would make it late.
    fn release_at_rest(&mut self) {}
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
    /// Asks for everything [`Self::render`] would draw `request` from, its text
    /// above all, without tracing it. The layers that can't be drawn.
    fn lay_out(&mut self, _request: &SceneRequest, _tier: Tier) -> Result<Vec<crate::LayerFailure>, String> {
        Ok(vec![])
    }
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
    /// One picture of `layers` over the moments of a motion-blur exposure.
    /// `Ok(None)` leaves each to be rendered and averaged on its own.
    fn render_exposure(
        &mut self,
        _layers: &[&str],
        _requests: &[SceneRequest],
        _tier: Tier,
    ) -> Result<Option<wgpu::Texture>, String> {
        Ok(None)
    }
    /// Whether `layers` are one picture of the traced scene, so that a whole
    /// stack can be exposed at once for motion blur.
    fn joins(&mut self, _layers: &[&str], _request: &SceneRequest, _tier: Tier) -> bool {
        false
    }
    /// What the pictures of a frame are, each of these layers, from the bottom.
    /// Without motion blur (`moves`) only [`Picture::Sky`] makes a difference.
    fn pictures(&mut self, pictures: &[Vec<&str>], _request: &SceneRequest, _tier: Tier, _moves: bool) -> Vec<Picture> {
        vec![Picture::Divided; pictures.len()]
    }
    /// From now on [`Picture::Sky`] comes whole, or divided again.
    fn show_whole_sky(&mut self, _whole: bool) {}
}
/// How one of several pictures of a traced scene goes with the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    /// They share one trace: a pixel is in the picture whose layer it shows.
    Divided,
    /// It has what lies behind another layer, too.
    Whole,
    /// The sky, drawn over layers that stand before it. It is divided, unless
    /// [`Backend::show_whole_sky`]: then whoever draws it takes out what they
    /// cover.
    Sky,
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
    pub fn expect_motion(&mut self, width: u32, height: u32, moving: bool) -> bool {
        self.backend.as_mut().is_none_or(|b| b.expect_motion(width, height, moving))
    }
    pub fn needs_shots(&mut self, requests: &[SceneRequest]) -> bool {
        // Without a backend nothing in 3D was drawn yet.
        self.backend.as_mut().map_or(!requests.is_empty(), |b| b.needs_shots(requests))
    }
    pub fn expect_shots(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, source: &dyn Source, requests: &[SceneRequest], tier: Tier) -> Result<(), String> {
        if let Some(first) = requests.first() {
            self.backend(device, queue, first)?.expect_shots(source, requests, tier);
        }
        Ok(())
    }
    pub fn release_shots(&mut self) {
        if let Some(backend) = &mut self.backend {
            backend.release_shots();
        }
    }
    pub fn holds_shots(&self) -> bool {
        self.backend.as_ref().is_some_and(|b| b.holds_shots())
    }
    pub fn release_at_rest(&mut self) {
        if let Some(backend) = &mut self.backend {
            backend.release_at_rest();
        }
    }
    pub fn layer_failures(&self) -> &[crate::LayerFailure] {
        self.backend.as_ref().map_or(&[],|backend|backend.layer_failures())
    }
    pub fn pick_surface(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, request: &SceneRequest, tier: Tier, x:f32, y:f32) -> Result<Option<SurfaceHit>, String> {
        self.backend(device, queue, request)?.pick_surface(request,tier,x,y)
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
    fn backend(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        request: &SceneRequest,
    ) -> Result<&mut Box<dyn Backend>, String> {
        if self.backend.is_none() {
            self.backend = Some(self.source.create(
                device.clone(),
                queue.clone(),
                request.width,
                request.height,
            )?);
        }
        Ok(self.backend.as_mut().unwrap())
    }
    fn tier(
        &self,
        request: &SceneRequest,
        settings: Settings,
        final_output: bool,
        shutters: u32,
    ) -> Result<Tier, String> {
        if !final_output {
            return Ok(settings.preview);
        }
        let samples = self.source.final_samples(request)?;
        if samples == 0 {
            return Err("Studio sample count must be positive".into());
        }
        Ok(settings.export_tier(samples, shutters))
    }
    pub fn begin_frame(&mut self) {
        if let Some(backend) = &mut self.backend {
            backend.begin_frame();
        }
    }
    pub fn counters(&self) -> Counters {
        self.backend
            .as_ref()
            .map_or_else(Counters::default, |b| b.counters())
    }
    /// See [`Backend::lay_out`].
    pub fn lay_out(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        request: &SceneRequest,
        settings: Settings,
    ) -> Result<Vec<crate::LayerFailure>, String> {
        let tier = self.tier(request, settings, true, 1)?;
        self.backend(device, queue, request)?.lay_out(request, tier)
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
        let tier = self.tier(request, settings, final_output, shutters)?;
        let texture = self
            .backend(device, queue, request)?
            .render(layer, request, tier, encoder)?;
        Ok(pooled(device, encoder, pool, &texture))
    }
    #[allow(clippy::too_many_arguments)]
    pub fn joins(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layers: &[&str],
        request: &SceneRequest,
        settings: Settings,
        final_output: bool,
        shutters: u32,
    ) -> bool {
        let Ok(tier) = self.tier(request, settings, final_output, shutters) else {
            return false;
        };
        self.backend(device, queue, request)
            .is_ok_and(|backend| backend.joins(layers, request, tier))
    }
    pub fn show_whole_sky(&mut self, whole: bool) {
        if let Some(backend) = &mut self.backend {
            backend.show_whole_sky(whole);
        }
    }
    /// See [`Backend::pictures`]. `None` where the layers do not join.
    #[allow(clippy::too_many_arguments)]
    pub fn pictures(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pictures: &[Vec<&str>],
        moves: bool,
        request: &SceneRequest,
        settings: Settings,
        final_output: bool,
        shutters: u32,
    ) -> Option<Vec<Picture>> {
        let tier = self.tier(request, settings, final_output, shutters).ok()?;
        let backend = self.backend(device, queue, request).ok()?;
        backend.joins(&pictures.concat(), request, tier).then(|| backend.pictures(pictures, request, tier, moves))
    }
    /// The picture of an exposure of delivered output. See [`Backend::render_exposure`].
    #[allow(clippy::too_many_arguments)]
    pub fn render_exposure(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pool: &mut TargetPool,
        layers: &[&str],
        requests: &[SceneRequest],
        settings: Settings,
    ) -> Result<Option<super::Rendered3d>, super::Error3d> {
        let Some(first) = requests.first() else {
            return Ok(None);
        };
        let tier = self.tier(first, settings, true, 1)?;
        let texture = self.backend(device, queue, first)?.render_exposure(layers, requests, tier)?;
        Ok(texture.map(|texture| pooled(device, encoder, pool, &texture)))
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
        let tier = self.tier(request, settings, final_output, shutters)?;
        let Some(texture) = self
            .backend(device, queue, request)?
            .render_layers(layers, request, tier, encoder)?
        else {
            return Ok(None);
        };
        Ok(Some(pooled(device, encoder, pool, &texture)))
    }
}

/// The backend keeps its own texture for later frames. Give the compositor a copy.
fn pooled(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    pool: &mut TargetPool,
    texture: &wgpu::Texture,
) -> super::Rendered3d {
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
    super::Rendered3d {
        color,
        depth: None,
        color_space: super::OutputColor3d::Encoded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
