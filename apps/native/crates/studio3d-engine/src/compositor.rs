//! Typed Studio seam. Full-scene transport is shared by all layer outputs;
//! masking, effects, opacity and blending remain ordinary compositor passes.
use crate::{
    extract::{SceneRequest, SceneSource},
    service::{RenderedScene, StudioService, Tier},
};
use pm_render::scene3d::provider::{Backend, Source as RenderSource};
pub use pm_render::scene3d::provider::{Counters, Settings};
use std::sync::Arc;

pub trait Source: SceneSource {
    /// An offline job can finish initializing the denoiser before its first frame.
    /// Paused previews may also request final quality and must stay interactive.
    fn is_offline_export(&self) -> bool { false }

    /// Explicit per-export transport scale; preview and the 2D compositor stay full size.
    fn final_render_scale(&self, _request: &SceneRequest) -> Result<f32,String> {Ok(1.)}

    /// `request`, or the frame it is a motion-blur sample of when a camera cut
    /// lies between the two: the shot before must not show through.
    fn within_shot(&self, request: &SceneRequest) -> Result<SceneRequest, String> {
        Ok(request.clone())
    }

    fn needs_materials(&self, _request: &SceneRequest) -> Result<bool, String> {
        Ok(false)
    }
    fn prewarm_materials(
        &self,
        _renderer: &mut pm_render::Renderer,
        _request: &SceneRequest,
    ) -> Result<(), String> {
        Ok(())
    }
    fn prepare_materials(
        &self,
        _renderer: &mut pm_render::Renderer,
        _request: &SceneRequest,
        _tier: Tier,
    ) -> Result<bool, String> {
        Ok(false)
    }
    /// Authored camera/environment quality; immutable for this request.
    fn final_samples(&self, request: &SceneRequest) -> Result<u32, String>;
    fn splat_layers(&self, _request: &SceneRequest) -> Result<Vec<crate::splats::Layer>, String> {
        Ok(vec![])
    }
}
/// The most texture memory the scenes of one frame may keep.
const MAX_SCENE_BYTES: u64 = 256 << 20;

/// A rendered scene and what it was rendered for.
struct KeptScene {
    tier: Tier,
    interactive: bool,
    /// The layers joined in its one picture, or none when each has its own.
    group: Vec<String>,
    scene: RenderedScene,
}
impl KeptScene {
    fn shows(&self, layer: &str) -> bool {
        self.scene.layers.iter().any(|l| l.layer == layer)
            || self.scene.failures.iter().any(|f| f.layer == layer)
    }
}

struct Pass {
    source: Arc<dyn Source>,
    service: Option<StudioService>,
    /// The scenes this frame rendered, one per motion-blur sample, so that
    /// every blurred layer reads its samples from one render of each. The
    /// newest is last and outlives the frame.
    scenes: Vec<KeptScene>,
    /// `scenes` holds only an earlier frame's scene, whose materials this
    /// frame has not checked.
    carried: bool,
    traces: u64,
    splats: Option<crate::splats::Rasterizer>,
    splat_cache: Option<(SceneRequest, Vec<crate::splats::Layer>)>,
    failures: Vec<pm_render::LayerFailure>,
    capture: Option<pm_render::Renderer>,
    /// The request whose materials the source holds, and whether they are
    /// captured for a fast preview and for final output.
    prepared_materials: Option<(SceneRequest, bool, bool)>,
}
impl Pass {
    pub fn new(source: Arc<dyn Source>) -> Self {
        Self {
            source,
            service: None,
            scenes: vec![],
            carried: false,
            traces: 0,
            splats: None,
            splat_cache: None,
            failures: vec![],
            capture: None,
            prepared_materials: None,
        }
    }
    pub fn replace_source(&mut self, source: Arc<dyn Source>) {
        self.source = source;
        self.prepared_materials = None;
        self.scenes.clear();
        self.splat_cache = None;
        self.failures.clear();
    }
    pub fn begin_frame(&mut self) {
        self.prepared_materials = None;
        self.failures.clear();
        self.scenes.drain(..self.scenes.len().saturating_sub(1));
        self.scenes
            .retain(|kept| !matches!(kept.tier, Tier::QualityRefine { .. }));
        self.carried = !self.scenes.is_empty();
    }
    pub fn counters(&self) -> Counters {
        Counters {
            samples: self.scenes.last().map_or(0, |kept| kept.scene.samples),
            traces: self.traces,
            geometry_uploads: self
                .service
                .as_ref()
                .map_or(0, StudioService::geometry_uploads),
            scene_updates: self
                .service
                .as_ref()
                .map_or(0, StudioService::scene_updates),
            blas_builds: self.service.as_ref().map_or(0, StudioService::blas_builds),
        }
    }
    fn prepare_materials(&mut self, request: &SceneRequest, tier: Tier) -> Result<(), String> {
        let service = self.service.as_ref();
        let gpu = service.and_then(|s| s.device().cloned().zip(s.queue().cloned()));
        let (device, queue) = gpu.ok_or("Studio service is not attached")?;
        self.prepare_materials_on(&device, &queue, request, tier)
    }
    fn prepare_materials_on(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        request: &SceneRequest,
        tier: Tier,
    ) -> Result<(), String> {
        let prepared = Some((
            request.clone(),
            tier == Tier::Fast,
            matches!(tier, Tier::Final { .. }),
        ));
        if self.prepared_materials == prepared { return Ok(()); }
        if !self.source.needs_materials(request)? {
            self.capture = None;
            self.prepared_materials = prepared;
            return Ok(());
        }
        let capture = self.capture.get_or_insert_with(|| {
            let mut renderer = pm_render::Renderer::new(device.clone(), queue.clone());
            // Live screen precomps (e.g. UI mockups with dozens of image layers)
            // easily exceed the 48 MiB default; keep enough still cache to avoid
            // re-decoding from disk across cuts and scrubs.
            renderer.set_image_cache_budget(256 << 20);
            renderer
        });
        capture.set_studio_source(
            Some(Arc::new(Adapter(self.source.clone()))),
            Settings {
                revision: request.revision,
                preview: tier,
                ..Default::default()
            },
        );
        let material_start = std::time::Instant::now();
        capture.begin_material_capture_batch();
        let changed = self.source.prepare_materials(capture, request, tier);
        capture.end_material_capture_batch();
        let changed = changed?;
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!("STUDIO_MATERIAL_TIMING ticks={} screen_precomp_ms={:.3}", request.ticks, material_start.elapsed().as_secs_f64()*1000.);
        }
        if changed {
            // The frame's other samples were rendered with their own captures.
            if std::mem::take(&mut self.carried) {
                self.scenes.clear();
            }
            self.scenes.retain(|kept| kept.scene.request != *request);
            self.splat_cache = None;
        }
        self.prepared_materials = prepared;
        Ok(())
    }
    /// The request the 3D scene is traced at.
    fn traced(&self, request: &SceneRequest, tier: Tier) -> Result<SceneRequest, String> {
        let request = self.source.within_shot(request)?;
        if matches!(tier, Tier::Final { .. }) {
            scaled_export_request(&request, self.source.final_render_scale(&request)?)
        } else {
            Ok(request)
        }
    }
    /// Get the materials and splats of `request` ready.
    fn prepare(&mut self, request: &SceneRequest, tier: Tier) -> Result<(), String> {
        self.prepare_materials(request, tier)?;
        if self
            .splat_cache
            .as_ref()
            .is_none_or(|(key, _)| key != request)
        {
            self.splat_cache = Some((request.clone(), self.source.splat_layers(request)?));
        }
        Ok(())
    }
    /// The first kept scene of this request that `fits`.
    fn kept(
        &self,
        request: &SceneRequest,
        tier: Tier,
        fits: impl Fn(&KeptScene) -> bool,
    ) -> Option<usize> {
        let interactive = self.source.is_interactive_preview();
        self.scenes.iter().position(|kept| {
            kept.tier == tier
                && kept.interactive == interactive
                && kept.scene.request == *request
                && fits(kept)
        })
    }
    /// Trace the scene once for every layer, or with `group` joined in one picture.
    fn trace(&mut self, request: &SceneRequest, tier: Tier, group: &[&str]) -> Result<usize, String> {
        // Another request's scene from an earlier frame was not checked.
        if std::mem::take(&mut self.carried) {
            self.scenes.clear();
        }
        let service = self.service.as_mut().unwrap();
        let rendered = if group.is_empty() {
            service.render_bottom_up(self.source.as_ref(), request.clone(), tier)?
        } else {
            service.render_bottom_up_combined(self.source.as_ref(), request.clone(), tier, group)?
        };
        self.report(&rendered, tier);
        let joined = rendered.layers.first().is_some_and(|l| l.layer.is_empty());
        self.keep(KeptScene {
            tier,
            interactive: self.source.is_interactive_preview(),
            group: group.iter().filter(|_| joined).map(|id| (*id).to_owned()).collect(),
            scene: rendered,
        });
        self.traces += 1;
        Ok(self.scenes.len() - 1)
    }
    fn report(&self, rendered: &RenderedScene, tier: Tier) {
        let request = &rendered.request;
        if std::env::var_os("STUDIO_TIMINGS").is_some()
            && let Some(service) = &self.service
        {
            let gpu_mb = service
                .allocated_gpu_bytes()
                .map_or(-1.0, |b| b as f64 / (1024.0 * 1024.0));
            eprintln!(
                "STUDIO_FRAME_TIMING ticks={} size={}x{} tier={tier:?} path={:?} samples={} hardware_rt={} prepare_ms={:.3} total_ms={:.3} gpu_alloc_mb={gpu_mb:.1} geometry_uploads={} texture_uploads={} scene_updates={} blas_builds={} pipeline={:?}",
                request.ticks,
                request.width,
                request.height,
                rendered.timings.export_path,
                rendered.samples,
                rendered.hardware_rt,
                rendered.timings.prepare_ms,
                rendered.timings.total_ms,
                service.geometry_uploads(),
                service.texture_uploads(),
                service.scene_updates(),
                service.blas_builds(),
                rendered.timings.pipeline,
            );
            #[cfg(feature = "oidn")]
            eprintln!(
                "STUDIO_OIDN_TIMING ticks={} filter={:?} init_ms={:.3} reused={}",
                request.ticks,
                rendered.timings.oidn,
                rendered.timings.oidn_init_ms,
                rendered.timings.oidn_reused
            );
        }
    }
    fn render_texture(
        &mut self,
        layer: &str,
        request: &SceneRequest,
        tier: Tier,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<wgpu::Texture, String> {
        let request = &self.traced(request, tier)?;
        if !self.carried
            && let Some(at) = self.kept(request, tier, |kept| kept.shows(layer))
        {
            return self.answer(at, layer);
        }
        self.prepare(request, tier)?;
        let service = self.service.as_ref().unwrap();
        let device = service.device().unwrap();
        let queue = service.queue().unwrap();
        let (_, splats) = self.splat_cache.as_ref().unwrap();
        if let Some(splat) = splats.iter().find(|s| s.id == layer) {
            note_failures(&mut self.failures, &self.source.layer_failures(request)?);
            let color = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Studio splat compositor layer"),
                size: wgpu::Extent3d {
                    width: request.width,
                    height: request.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            self.splats
                .get_or_insert_with(|| crate::splats::Rasterizer::new(device))
                .record(device, queue, encoder, splat, &color)?;
            return Ok(color);
        }
        // A picture of a whole group has no layers of its own to hand out.
        let at = match self.kept(request, tier, |kept| kept.group.is_empty() || kept.shows(layer)) {
            Some(at) => at,
            None => self.trace(request, tier, &[])?,
        };
        self.carried = false;
        self.answer(at, layer)
    }

    /// Adds a scene this frame rendered, giving up the oldest past the budget
    /// and those no other layer can ask for.
    fn keep(&mut self, scene: KeptScene) {
        let bytes = |kept: &KeptScene| -> u64 {
            kept.scene
                .layers
                .iter()
                .map(|l| {
                    let texel = l.texture.format().block_copy_size(None).unwrap_or(8);
                    u64::from(l.texture.width()) * u64::from(l.texture.height()) * u64::from(texel)
                })
                .sum()
        };
        self.scenes.retain(|kept| kept.scene.layers.len() > 1);
        self.scenes.push(scene);
        let mut total: u64 = self.scenes.iter().map(bytes).sum();
        while total > MAX_SCENE_BYTES && self.scenes.len() > 1 {
            total -= bytes(&self.scenes.remove(0));
        }
    }

    /// `layer`'s picture in a kept scene, reporting what the scene left out.
    fn answer(&mut self, at: usize, layer: &str) -> Result<wgpu::Texture, String> {
        let scene = &self.scenes[at].scene;
        note_failures(&mut self.failures, &scene.failures);
        if let Some(failure) = scene.failures.iter().find(|f| f.layer == layer) {
            return Err(failure.message.clone());
        }
        scene
            .layers
            .iter()
            .find(|l| l.layer == layer)
            .map(|l| l.texture.clone())
            .ok_or_else(|| format!("Studio did not produce layer {layer}"))
    }
    #[cfg(not(all(feature = "oidn", target_os = "macos")))]
    fn render_exposed_texture(&mut self, _: &[&str], _: &[SceneRequest], _: Tier) -> Result<Option<wgpu::Texture>, String> {
        Ok(None)
    }
    /// Every moment of a motion-blurred frame in one picture.
    #[cfg(all(feature = "oidn", target_os = "macos"))]
    fn render_exposed_texture(
        &mut self,
        layers: &[&str],
        requests: &[SceneRequest],
        tier: Tier,
    ) -> Result<Option<wgpu::Texture>, String> {
        let requests = requests.iter().map(|r| self.traced(r, tier)).collect::<Result<Vec<_>, _>>()?;
        let Some(mut service) = self.service.take() else {
            return Ok(None);
        };
        let source = self.source.clone();
        let gpu = service.device().cloned().zip(service.queue().cloned());
        let rendered = service.render_exposure(source.as_ref(), &requests, tier, layers, &mut |request| {
            let (device, queue) = gpu.as_ref().ok_or("Studio service is not attached")?;
            self.prepare_materials_on(device, queue, request, tier)
        });
        self.service = Some(service);
        let Some(rendered) = rendered? else {
            return Ok(None);
        };
        // Nothing else in the frame asks for this picture.
        self.scenes.clear();
        self.carried = false;
        self.traces += 1;
        self.report(&rendered, tier);
        Ok(rendered.layers.first().map(|l| l.texture.clone()))
    }
    fn render_layers_texture(
        &mut self,
        layers: &[&str],
        request: &SceneRequest,
        tier: Tier,
    ) -> Result<Option<wgpu::Texture>, String> {
        if tier == Tier::Fast || layers.len() < 2 {
            return Ok(None);
        }
        let request = &self.traced(request, tier)?;
        self.prepare(request, tier)?;
        let (_, splats) = self.splat_cache.as_ref().unwrap();
        if splats.iter().any(|s| layers.contains(&s.id.as_str())) {
            return Ok(None);
        }
        let joined = |kept: &KeptScene| kept.group.iter().map(String::as_str).eq(layers.iter().copied());
        let at = match self
            .kept(request, tier, joined)
            .or_else(|| self.kept(request, tier, |_| true))
        {
            Some(at) => at,
            None => self.trace(request, tier, layers)?,
        };
        self.carried = false;
        let kept = &self.scenes[at];
        note_failures(&mut self.failures, &kept.scene.failures);
        if !kept.scene.failures.is_empty() || !joined(kept) {
            return Ok(None);
        }
        Ok(Some(kept.scene.layers[0].texture.clone()))
    }
}
/// Keep the first failure of each layer.
fn note_failures(known: &mut Vec<pm_render::LayerFailure>, failures: &[pm_render::LayerFailure]) {
    for failure in failures {
        if !known
            .iter()
            .any(|f| f.composition == failure.composition && f.layer == failure.layer)
        {
            known.push(failure.clone());
        }
    }
}
impl Backend for Pass {
    fn focus_grid(&mut self, request: &SceneRequest) -> Option<pm_render::scene3d::provider::FocusGrid> {
        self.service.as_mut()?.focus_grid(request)
    }
    fn expect_motion(&mut self, width: u32, height: u32, moving: bool) -> bool {
        self.service.as_mut().is_none_or(|s| s.expect_motion(width, height, moving))
    }
    fn release_at_rest(&mut self) {
        self.scenes.drain(..self.scenes.len().saturating_sub(1));
        if let Some(service) = &mut self.service {
            service.release_at_rest();
        }
    }
    fn layer_failures(&self) -> &[pm_render::LayerFailure] {
        &self.failures
    }
    fn pick_surface(
        &mut self,
        request: &SceneRequest,
        tier: Tier,
        x: f32,
        y: f32,
    ) -> Result<Option<pm_render::scene3d::provider::SurfaceHit>, String> {
        self.prepared_materials = None;
        self.prepare_materials(request, tier)?;
        self.service
            .as_mut()
            .ok_or("Studio service is not attached")?
            .pick_surface(self.source.as_ref(), request.clone(), tier, x, y)
    }
    fn update_source(&mut self, source: &dyn std::any::Any) -> bool {
        let Some(source) = source.downcast_ref::<Adapter>() else {
            return false;
        };
        self.replace_source(source.0.clone());
        true
    }
    fn begin_frame(&mut self) {
        Pass::begin_frame(self);
    }
    fn prewarm(
        &mut self,
        document: &pm_render::scene3d::provider::Document,
        request: &SceneRequest,
        tier: Tier,
    ) {
        if tier == Tier::Fast
            && let Some(service) = self.service.as_mut()
        {
            let _ = service.prewarm_fast();
        }
        if self.source.needs_materials(request).unwrap_or(false)
            && let Some(service) = self.service.as_ref()
            && let (Some(device), Some(queue)) = (service.device(), service.queue())
        {
            let capture = self
                .capture
                .get_or_insert_with(|| pm_render::Renderer::new(device.clone(), queue.clone()));
            capture.prewarm(document);
            let _ = self.source.prewarm_materials(capture, request);
            capture.prewarm_programs(document);
        }
    }
    fn counters(&self) -> Counters {
        Pass::counters(self)
    }
    fn render(
        &mut self,
        layer: &str,
        request: &SceneRequest,
        tier: Tier,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<wgpu::Texture, String> {
        self.render_texture(layer, request, tier, encoder)
    }
    fn render_layers(
        &mut self,
        layers: &[&str],
        request: &SceneRequest,
        tier: Tier,
        _encoder: &mut wgpu::CommandEncoder,
    ) -> Result<Option<wgpu::Texture>, String> {
        self.render_layers_texture(layers, request, tier)
    }
    fn render_exposure(
        &mut self,
        layers: &[&str],
        requests: &[SceneRequest],
        tier: Tier,
    ) -> Result<Option<wgpu::Texture>, String> {
        self.render_exposed_texture(layers, requests, tier)
    }
    fn joins(&mut self, layers: &[&str], request: &SceneRequest, tier: Tier) -> bool {
        // Splats are drawn on their own, over the traced scene.
        tier != Tier::Fast
            && self
                .source
                .splat_layers(request)
                .is_ok_and(|splats| !splats.iter().any(|s| layers.contains(&s.id.as_str())))
    }
}
/// Freeze a document source onto the generic compositor seam.
pub struct Adapter(pub Arc<dyn Source>);
impl RenderSource for Adapter {
    fn final_samples(&self, request: &SceneRequest) -> Result<u32, String> {
        // Use the same cache key as transport, rather than alternating full
        // and reduced scene evaluation once for every compositor layer.
        let scaled=scaled_export_request(request,self.0.final_render_scale(request)?)?;
        self.0.final_samples(&scaled)
    }
    fn create(
        &self,
        device: wgpu::Device,
        queue: wgpu::Queue,
        width: u32,
        height: u32,
    ) -> Result<Box<dyn Backend>, String> {
        let mut pass = Pass::new(self.0.clone());
        let mut service = StudioService::with_device(device, queue, width, height)?;
        service.synchronous_metalfx_init = self.0.is_offline_export();
        pass.service = Some(service);
        Ok(Box::new(pass))
    }
}

/// Scale only the 3D transport request. The compositor's output dimensions
/// and its 2D layer plans remain unchanged.
pub fn scaled_export_request(request: &SceneRequest, scale: f32) -> Result<SceneRequest, String> {
    if !scale.is_finite() || scale <= 0. || scale > 1. {
        return Err("Studio render scale must be greater than zero and at most one".into());
    }
    if request.width == 0 || request.height == 0 {
        return Err("Studio output is empty".into());
    }
    let mut scaled = request.clone();
    scaled.width = (request.width as f64 * scale as f64).round().max(1.) as u32;
    scaled.height = (request.height as f64 * scale as f64).round().max(1.) as u32;
    Ok(scaled)
}
#[cfg(test)]
mod scale_tests {
    use super::*;
    #[test]
    fn export_scale_preserves_request_identity_and_defaults_to_full_size() {
        let r=SceneRequest{composition:"C".into(),revision:7,ticks:123,width:1920,height:1080, still: None};
        assert_eq!(scaled_export_request(&r,1.).unwrap(),r);
        let small=scaled_export_request(&r,0.75).unwrap();
        assert_eq!((small.width,small.height),(1440,810));
        assert_eq!((&small.composition,small.revision,small.ticks),(&r.composition,r.revision,r.ticks));
        for invalid in [0.,-0.5,1.01,f32::NAN,f32::INFINITY] {
            assert!(scaled_export_request(&r,invalid).is_err());
        }
        let mut tiny=r;tiny.width=1;tiny.height=1;
        assert_eq!(scaled_export_request(&tiny,0.75).unwrap(),tiny);
    }
}
