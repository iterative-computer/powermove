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
    /// Explicit per-export transport scale; preview and the 2D compositor stay full size.
    fn final_render_scale(&self, _request: &SceneRequest) -> Result<f32,String> {Ok(1.)}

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

struct Pass {
    source: Arc<dyn Source>,
    service: Option<StudioService>,
    /// The scenes this frame rendered, one per motion-blur sample, so that
    /// every blurred layer reads its samples from one render of each. The
    /// newest is last and outlives the frame.
    scenes: Vec<(Tier, RenderedScene)>,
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
            .retain(|(tier, _)| !matches!(tier, Tier::QualityRefine { .. }));
        self.carried = !self.scenes.is_empty();
    }
    pub fn counters(&self) -> Counters {
        Counters {
            samples: self.scenes.last().map_or(0, |(_, scene)| scene.samples),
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
        let service = self
            .service
            .as_ref()
            .ok_or("Studio service is not attached")?;
        let capture = self.capture.get_or_insert_with(|| {
            pm_render::Renderer::new(
                service.device().unwrap().clone(),
                service.queue().unwrap().clone(),
            )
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
        let changed = self.source.prepare_materials(capture, request, tier)?;
        if std::env::var_os("STUDIO_TIMINGS").is_some() {
            eprintln!("STUDIO_MATERIAL_TIMING ticks={} screen_precomp_ms={:.3}", request.ticks, material_start.elapsed().as_secs_f64()*1000.);
        }
        if changed {
            // The frame's other samples were rendered with their own captures.
            if std::mem::take(&mut self.carried) {
                self.scenes.clear();
            }
            self.scenes.retain(|(_, scene)| scene.request != *request);
            self.splat_cache = None;
        }
        self.prepared_materials = prepared;
        Ok(())
    }
    fn render_texture(
        &mut self,
        layer: &str,
        request: &SceneRequest,
        tier: Tier,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<wgpu::Texture, String> {
        let scaled=if matches!(tier,Tier::Final{..}) {
            Some(scaled_export_request(request,self.source.final_render_scale(request)?)?)
        } else {None};
        let request=scaled.as_ref().unwrap_or(request);
        let answers = |(t, scene): &(Tier, RenderedScene)| {
            *t == tier
                && scene.request == *request
                && (scene.layers.iter().any(|l| l.layer == layer)
                    || scene.failures.iter().any(|f| f.layer == layer))
        };
        if !self.carried
            && let Some(at) = self.scenes.iter().position(answers)
        {
            return self.answer(at, layer);
        }
        self.prepare_materials(request, tier)?;
        let service = self.service.as_ref().unwrap();
        let device = service.device().unwrap();
        let queue = service.queue().unwrap();
        if self
            .splat_cache
            .as_ref()
            .is_none_or(|(key, _)| key != request)
        {
            self.splat_cache = Some((request.clone(), self.source.splat_layers(request)?));
        }
        if let Some(splat) = self
            .splat_cache
            .as_ref()
            .unwrap()
            .1
            .iter()
            .find(|s| s.id == layer)
        {
            for failure in self.source.layer_failures(request)? {
                if !self
                    .failures
                    .iter()
                    .any(|f| f.composition == failure.composition && f.layer == failure.layer)
                {
                    self.failures.push(failure);
                }
            }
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
        let rendered = self
            .scenes
            .iter()
            .position(|(t, s)| *t == tier && s.request == *request);
        if rendered.is_none() {
            // Another request's scene from an earlier frame was not checked.
            if std::mem::take(&mut self.carried) {
                self.scenes.clear();
            }
            let rendered = self.service.as_mut().unwrap().render_bottom_up(
                self.source.as_ref(),
                request.clone(),
                tier,
            )?;
            if std::env::var_os("STUDIO_TIMINGS").is_some() {
                let service = self.service.as_ref().unwrap();
                eprintln!(
                    "STUDIO_FRAME_TIMING ticks={} size={}x{} tier={tier:?} hardware_rt={} prepare_ms={:.3} total_ms={:.3} geometry_uploads={} texture_uploads={} scene_updates={} blas_builds={} pipeline={:?}",
                    request.ticks,
                    request.width,
                    request.height,
                    rendered.hardware_rt,
                    rendered.timings.prepare_ms,
                    rendered.timings.total_ms,
                    service.geometry_uploads(),
                    service.texture_uploads(),
                    service.scene_updates(),
                    service.blas_builds(),
                    rendered.timings.pipeline,
                );
                #[cfg(feature="oidn")]
                eprintln!("STUDIO_OIDN_TIMING ticks={} filter={:?} init_ms={:.3} reused={}",request.ticks,rendered.timings.oidn,rendered.timings.oidn_init_ms,rendered.timings.oidn_reused);
            }
            self.keep(tier, rendered);
            self.traces += 1;
        }
        self.carried = false;
        self.answer(rendered.unwrap_or(self.scenes.len() - 1), layer)
    }

    /// Adds a scene this frame rendered, giving up the oldest past the budget
    /// and those no other layer can ask for.
    fn keep(&mut self, tier: Tier, scene: RenderedScene) {
        let bytes = |scene: &RenderedScene| -> u64 {
            scene
                .layers
                .iter()
                .map(|l| {
                    let texel = l.texture.format().block_copy_size(None).unwrap_or(8);
                    u64::from(l.texture.width()) * u64::from(l.texture.height()) * u64::from(texel)
                })
                .sum()
        };
        self.scenes.retain(|(_, s)| s.layers.len() > 1);
        self.scenes.push((tier, scene));
        let mut total: u64 = self.scenes.iter().map(|(_, s)| bytes(s)).sum();
        while total > MAX_SCENE_BYTES && self.scenes.len() > 1 {
            total -= bytes(&self.scenes.remove(0).1);
        }
    }

    /// `layer`'s picture in a kept scene, reporting what the scene left out.
    fn answer(&mut self, at: usize, layer: &str) -> Result<wgpu::Texture, String> {
        let scene = &self.scenes[at].1;
        for failure in &scene.failures {
            if !self
                .failures
                .iter()
                .any(|f| f.composition == failure.composition && f.layer == failure.layer)
            {
                self.failures.push(failure.clone());
            }
        }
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
}
impl Backend for Pass {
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
        pass.service = Some(StudioService::with_device(device, queue, width, height)?);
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
        let r=SceneRequest{composition:"C".into(),revision:7,ticks:123,width:1920,height:1080};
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
