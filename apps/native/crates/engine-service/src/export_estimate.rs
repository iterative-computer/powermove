//! Explicit, idle-worker Studio calibration. No document edits or UI policy.
use crate::{Shared, Stamp, Viewer, render, studio};
use pm_protocol::common::{Size, Ticks};
#[cfg(feature = "kernel")]
use pm_studio3d_engine::service::calibration::{DenoiseModel, DenoiseProbe, Measurement, Probe};
use serde::Serialize;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum ExportEstimateState {
    #[default]
    Idle,
    Queued,
    Measuring {
        completed: usize,
        total: usize,
    },
    Ready {
        estimate: ExportEstimate,
    },
    Failed {
        message: String,
    },
}
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Milliseconds {
    pub min: f64,
    pub max: f64,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderEstimate {
    pub min_samples: u32,
    pub max_samples: u32,
    pub trace_ms: Milliseconds,
    pub photon_setup_ms: f64,
    pub oidn_ms: f64,
    pub guides_and_readback_ms: f64,
    pub prepare_and_post_ms: f64,
    pub frame_ms: Milliseconds,
    pub total_ms: Milliseconds,
    pub calibration: CalibrationTiming,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationTiming {
    pub denoise_backend: String,
    pub projected_beauty_pixels: f64,
    pub beauty_layers: f64,
    pub denoise_guide_fixed_ms: f64,
    pub denoise_guide_ms_per_pixel: f64,
    pub denoise_beauty_fixed_ms: f64,
    pub denoise_beauty_ms_per_pixel: f64,
    pub average_samples: f64,
    pub cap_fraction: f64,
    pub trace_resolution_correction: f64,
    pub cold_samples: u32,
    pub cold_trace_ms: f64,
    pub warm_samples: u32,
    pub warm_trace_ms: f64,
    pub oidn_ms: f64,
    pub guides_and_readback_ms: f64,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportEstimate {
    pub composition: String,
    pub revision: u64,
    pub ticks: i64,
    pub width: u32,
    pub height: u32,
    pub render_scale: f32,
    pub high: bool,
    pub render_width: u32,
    pub render_height: u32,
    pub frames: u64,
    pub calibration_width: u32,
    pub calibration_height: u32,
    pub extrapolated: bool,
    pub render: RenderEstimate,
    pub warnings: Vec<String>,
    pub excludes: Vec<String>,
}
pub(crate) struct Pending {
    stamp: Stamp,
    content: u64,
    time: Ticks,
    size: Size,
    frames: u64,
    render_scale: f32,
    high: bool,
    cancel: Arc<AtomicU64>,
    epoch: u64,
    reply: async_channel::Sender<Result<ExportEstimate, String>>,
    #[cfg(feature = "kernel")]
    calibration: Option<Calibration>,
}
impl Pending {
    pub(crate) fn runnable(&self) -> bool {
        #[cfg(feature = "kernel")]
        {
            self.calibration.as_ref().is_none_or(Calibration::runnable)
        }
        #[cfg(not(feature = "kernel"))]
        {
            true
        }
    }
}
impl Viewer {
    /// Measure the composition's shot camera at a bounded resolution when the
    /// worker is idle. Poll `status().export_estimate` or await this receiver
    /// off the UI thread. Repeated requests coalesce; input/editing cancels a
    /// calibration between GPU passes. It edits nothing.
    pub fn estimate_studio_export(
        &self,
        stamp: Stamp,
        time: Ticks,
        size: Size,
        frames: u64,
    ) -> anyhow::Result<async_channel::Receiver<Result<ExportEstimate, String>>> {
        self.estimate_studio_export_scaled(stamp, time, size, frames, 1., false)
    }
    pub fn estimate_studio_export_scaled(
        &self,
        stamp: Stamp,
        time: Ticks,
        size: Size,
        frames: u64,
        render_scale: f32,
        high: bool,
    ) -> anyhow::Result<async_channel::Receiver<Result<ExportEstimate, String>>> {
        validate(size, frames).map_err(anyhow::Error::msg)?;
        anyhow::ensure!(
            render_scale.is_finite() && render_scale > 0. && render_scale <= 1.,
            "Invalid Studio render scale"
        );
        let (reply, receive) = async_channel::bounded(1);
        let mut state = self.shared.state.lock().unwrap();
        anyhow::ensure!(
            !state.stop && state.halted.is_none(),
            "export estimate worker is stopped"
        );
        let v = state
            .views
            .get_mut(&self.id)
            .ok_or_else(|| anyhow::anyhow!("viewer retired"))?;
        anyhow::ensure!(v.stamp == stamp, "export estimate scene is stale");
        if let Some((cached_stamp, content, estimate)) = &v.export_estimate_cache {
            if *cached_stamp == stamp
                && *content == v.content
                && estimate.ticks == time.get()
                && estimate.width == size.width
                && estimate.height == size.height
                && estimate.frames == frames
                && estimate.render_scale == render_scale
                && estimate.high == high
            {
                let cached = estimate.clone();
                cancel(v, "export estimate superseded by cached result");
                let _ = reply.try_send(Ok(cached.clone()));
                v.status.export_estimate = ExportEstimateState::Ready { estimate: cached };
                v.export_estimate_stamp = Some(stamp);
                state.notify();
                return Ok(receive);
            }
        }
        if let Some(old) = v.export_estimate.take() {
            let _ = old.reply.try_send(Err("export estimate superseded".into()));
        }
        let epoch = v.export_estimate_cancel.fetch_add(1, Ordering::Relaxed) + 1;
        v.export_estimate = Some(Pending {
            content: v.content,
            cancel: v.export_estimate_cancel.clone(),
            epoch,
            stamp,
            time,
            size,
            frames,
            render_scale,
            high,
            reply,
            #[cfg(feature = "kernel")]
            calibration: None,
        });
        v.export_estimate_stamp = Some(stamp);
        v.status.export_estimate = ExportEstimateState::Queued;
        state.notify();
        drop(state);
        let _ = self.shared.wake.try_send(());
        Ok(receive)
    }
}
impl Viewer {
    /// Drops this viewer's 3D estimate, queued or measuring: an export that
    /// starts needs the GPU it would measure, and the sheet shows the
    /// export's progress from then on. A viewer with an estimate pending
    /// counts as busy, so one that could not finish held every export back.
    pub fn cancel_export_estimate(&self, reason: &str) {
        let mut state = self.shared.state.lock().unwrap();
        if let Some(v) = state.views.get_mut(&self.id)
            && (v.export_estimate.is_some()
                || !matches!(v.status.export_estimate, ExportEstimateState::Idle))
        {
            cancel(v, reason);
            state.notify();
        }
    }
}
fn validate(size: Size, frames: u64) -> Result<(), String> {
    if size.width == 0
        || size.height == 0
        || size.width > 16384
        || size.height > 16384
        || frames == 0
        || frames > 1_000_000_000
    {
        return Err("export estimate needs a valid output size and frame count".into());
    }
    Ok(())
}
fn calibration_size(size: Size) -> Size {
    let scale = (480. / size.width as f64)
        .min(270. / size.height as f64)
        .min(1.);
    Size::new(
        (size.width as f64 * scale).round().max(1.) as u32,
        (size.height as f64 * scale).round().max(1.) as u32,
    )
}
/// A single point and an honest display band. These factors do not change
/// image targets. Resolution correction remains explicit until a held-out fit
/// has been validated on real exports.
fn band(point: f64) -> Milliseconds {
    Milliseconds {
        min: point * 0.85,
        max: point * 1.2,
    }
}
/// Milliseconds of a small frame that a large one does not take longer for, from
/// fur, wax, rooms and glass at 480 and 1280 pixels across.
#[cfg(feature = "kernel")]
const ANY_SIZE_MS: f64 = 80.;
/// Three frames timed as the export makes them, to its size and length.
#[cfg(feature = "kernel")]
fn project_frames(
    min: u32,
    max: u32,
    timed: &[[f64; 2]],
    area: f64,
    pixels: f64,
    frames: u64,
) -> Result<RenderEstimate, String> {
    let weighted = |k: usize| (timed[0][k] + 4. * timed[1][k] + timed[2][k]) / 6.;
    let small = weighted(1);
    let same = ANY_SIZE_MS.min(small / 2.);
    let trace = same + (small - same) * area;
    // Transport, composition and encode, as measured on a 1080p product.
    let fixed = weighted(0) + pixels / 2_073_600. * 90.;
    let point = trace + fixed;
    if !point.is_finite() || point < 0. || frames == 0 {
        return Err("invalid measured export timing".into());
    }
    Ok(RenderEstimate {
        min_samples: min,
        max_samples: max,
        trace_ms: band(trace),
        prepare_and_post_ms: fixed,
        frame_ms: band(point),
        total_ms: band(point * frames as f64),
        ..Default::default()
    })
}
/// The first, middle and last frame of the shot are measured.
#[cfg(feature = "kernel")]
const STAGES: usize = 3;
#[cfg(feature = "kernel")]
fn project(
    min: u32,
    max: u32,
    measurements: &[Measurement],
    model: DenoiseModel,
    area: f64,
    pixels: f64,
    frames: u64,
) -> Result<RenderEstimate, String> {
    if measurements.len() != 3
        || frames == 0
        || min == 0
        || max < min
        || !area.is_finite()
        || area <= 0.
    {
        return Err("invalid export estimate calibration".into());
    }
    if !pixels.is_finite()
        || pixels <= 0.
        || [
            model.guide_fixed,
            model.guide_pixel,
            model.beauty_fixed,
            model.beauty_pixel,
        ]
        .iter()
        .any(|v| !v.is_finite() || *v < 0.)
        || measurements.iter().any(|m| {
            m.samples == 0
                || [
                    m.average_samples,
                    m.cap_fraction,
                    m.trace_ms,
                    m.photon_ms,
                    m.prepare_ms,
                    m.guides_ms,
                    m.denoise_ms,
                    m.projected_beauty_pixels,
                    m.beauty_layers,
                ]
                .iter()
                .any(|v| !v.is_finite() || *v < 0.)
        })
    {
        return Err("invalid measured export timing".into());
    }
    if measurements.iter().any(|m| !m.backend.is_empty() && m.backend != model.backend)
    {
        return Err("Denoiser backend changed during calibration; request a new estimate".into());
    }
    let weighted = |get: fn(&Measurement) -> f64| {
        (get(&measurements[0]) + 4. * get(&measurements[1]) + get(&measurements[2])) / 6.
    };
    let correction = 0.695; // Fit product + hero; chrome is held out. See studio3d-port.md.
    let trace = weighted(|m| m.trace_ms) * area * correction;
    // Static maps bootstrap once; moving geometry/light sets rebuild each frame.
    let warm_photons = (measurements[1].photon_ms + measurements[2].photon_ms) * 0.5;
    let photon = if warm_photons > 0. {
        weighted(|m| m.photon_ms)
    } else {
        measurements[0].photon_ms / frames as f64
    };
    let beauty = weighted(|m| m.projected_beauty_pixels);
    let layers = weighted(|m| m.beauty_layers);
    let oidn = model.predict(pixels, beauty, layers);
    let guides = weighted(|m| m.guides_ms) * area;
    // Transport, composition and encode measured on the real 1080p product
    // path. Preparation is scene dependent; it is not multiplied by pixels.
    let fixed = weighted(|m| m.prepare_ms) + pixels / 2_073_600. * 90.;
    let point = trace + photon + oidn + guides + fixed;
    if !point.is_finite() || point < 0. {
        return Err("invalid measured export timing".into());
    }
    let frame = band(point);
    let total = band(point * frames as f64);
    Ok(RenderEstimate {
        min_samples: min,
        max_samples: max,
        trace_ms: band(trace),
        photon_setup_ms: photon,
        oidn_ms: oidn,
        guides_and_readback_ms: guides,
        prepare_and_post_ms: fixed,
        frame_ms: frame,
        total_ms: total,
        calibration: CalibrationTiming {
            denoise_backend: model.backend.into(),
            projected_beauty_pixels: beauty,
            beauty_layers: layers,
            denoise_guide_fixed_ms: model.guide_fixed,
            denoise_guide_ms_per_pixel: model.guide_pixel,
            denoise_beauty_fixed_ms: model.beauty_fixed,
            denoise_beauty_ms_per_pixel: model.beauty_pixel,
            average_samples: weighted(|m| m.average_samples),
            cap_fraction: weighted(|m| m.cap_fraction),
            trace_resolution_correction: correction,
            cold_samples: measurements[0].samples,
            cold_trace_ms: measurements[0].trace_ms + measurements[0].photon_ms,
            warm_samples: measurements[1].samples,
            warm_trace_ms: weighted(|m| m.trace_ms),
            oidn_ms: weighted(|m| m.denoise_ms),
            guides_and_readback_ms: weighted(|m| m.guides_ms),
        },
    })
}

#[cfg(feature = "kernel")]
thread_local! {static INITIALIZING:Arc<std::sync::atomic::AtomicBool>=Arc::new(std::sync::atomic::AtomicBool::new(false));}
#[cfg(feature = "kernel")]
struct InitializationFinished {
    busy: Arc<std::sync::atomic::AtomicBool>,
    done: Arc<std::sync::atomic::AtomicBool>,
    wake: std::sync::mpsc::SyncSender<()>,
}
#[cfg(feature = "kernel")]
impl Drop for InitializationFinished {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Release);
        self.busy.store(false, Ordering::Release);
        let _ = self.wake.try_send(());
    }
}
#[cfg(feature = "kernel")]
pub(crate) struct Calibration {
    source: studio::DocumentSource,
    capture: Option<pm_render::Renderer>,
    service: Option<studio::StudioService>,
    initializing: Option<
        std::sync::mpsc::Receiver<Result<(studio::StudioService, pm_render::Renderer), String>>,
    >,
    initialization: Option<(wgpu::Device, wgpu::Queue, std::sync::mpsc::SyncSender<()>)>,
    factory_busy: Arc<std::sync::atomic::AtomicBool>,
    initialized: Arc<std::sync::atomic::AtomicBool>,
    request: studio::SceneRequest,
    target: Size,
    render_target: Size,
    render_scale: f32,
    high: bool,
    frames: u64,
    stage: usize,
    pair: Vec<Measurement>,
    probe: Option<Probe>,
    denoise_probe: Option<DenoiseProbe>,
    denoise_model: Option<DenoiseModel>,
    /// Export frames timed so far, prepare and render, the first of them cold.
    /// `None` where exports sample progressively.
    timed: Option<Vec<[f64; 2]>>,
    sample_times: [i64; 3],
    warnings: Vec<String>,
}
#[cfg(feature = "kernel")]
impl Calibration {
    fn runnable(&self) -> bool {
        self.service.is_some()
            || self.initialized.load(Ordering::Acquire)
            || (self.initializing.is_none() && !self.factory_busy.load(Ordering::Acquire))
    }
    pub(crate) fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        scene: &render::Scene,
        time: Ticks,
        size: Size,
        frames: u64,
        render_scale: f32,
        high: bool,
        definitions: pm_protocol::definitions::DefinitionSetSnapshot,
        fonts: Option<&pm_render::text::host::RenderFonts>,
        wake: std::sync::mpsc::SyncSender<()>,
    ) -> Result<Self, String> {
        validate(size, frames)?;
        let dimensions = pm_studio3d_engine::compositor::scaled_export_request(
            &studio::SceneRequest {
                composition: scene.comp.clone(),
                revision: scene.doc.revision(),
                ticks: time.get(),
                width: size.width,
                height: size.height,
                still: None,
            },
            render_scale,
        )?;
        let render_target = Size::new(dimensions.width, dimensions.height);
        let small = calibration_size(render_target);
        let value = scene
            .doc
            .to_value()
            .ok_or("empty export estimate document")?;
        let canonical: serde_json::Value =
            serde_json::from_str(&pm_model::json::to_canonical_string(&value))
                .map_err(|e| e.to_string())?;
        let fps = pm_model::ingest::IngestRate::of_composition(&pm_scene3d::to_model(
            &canonical["comps"][&scene.comp],
        ))
        .map_err(|e| e.to_string())?
        .fps;
        let frame_time = |frame: u64| -> Result<i64, String> {
            let offset =
                pm_time::ticks_from_seconds(frame as f64 / fps).map_err(|e| e.to_string())?;
            time.get()
                .checked_add(offset)
                .ok_or_else(|| "export estimate range exceeds supported time".into())
        };
        let sample_times = [
            time.get(),
            frame_time((frames - 1) / 2)?,
            frame_time(frames - 1)?,
        ];
        let initialized = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let factory_busy = INITIALIZING.with(Arc::clone);
        Ok(Self {
            source: studio::DocumentSource::new(scene.doc.clone(), scene.media.as_ref().clone())
                .with_native_fonts(fonts.map(Into::into))
                .with_capture_definitions(definitions),
            capture: None,
            service: None, initializing:None, initialization:Some((device,queue,wake)),factory_busy,initialized,
            request: studio::SceneRequest {
                composition: scene.comp.clone(),
                revision: scene.doc.revision(),
                ticks: time.get(),
                width: small.width,
                height: small.height,
                still: None,
            },
            target: size,
            render_target,
            render_scale,
            high,
            frames,
            stage: 0,
            pair: Vec::new(),probe:None,denoise_probe:None,denoise_model:None,timed:Some(vec![]),sample_times,
            warnings: vec![],
        })
    }
    /// Exactly one bounded render; the main loop services input before the next.
    fn advance(
        &mut self,
        cancel: &AtomicU64,
        epoch: u64,
    ) -> Result<Option<ExportEstimate>, String> {
        if self.service.is_none() {
            if self.initializing.is_none() {
                if self
                    .factory_busy
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    return Ok(None);
                }
                let (device, queue, wake) = self.initialization.take().unwrap();
                let finished = InitializationFinished {
                    busy: self.factory_busy.clone(),
                    done: self.initialized.clone(),
                    wake,
                };
                let (ready, initializing) = std::sync::mpsc::channel();
                self.initializing = Some(initializing);
                let (w, h) = (self.request.width, self.request.height);
                std::thread::Builder::new()
                    .name("studio-estimate-pipelines".into())
                    .spawn(move || {
                        // Also runs on panic: release the one compile slot and wake
                        // the worker so a disconnected result becomes a failure.
                        let _finished = finished;
                        let result =
                            studio::StudioService::with_device(device.clone(), queue.clone(), w, h)
                                .map(|service| (service, pm_render::Renderer::new(device, queue)));
                        let _ = ready.send(result);
                    })
                    .map_err(|e| e.to_string())?;
                return Ok(None);
            }
            match self.initializing.as_ref().unwrap().try_recv() {
                Ok(result) => {
                    let (service, capture) = result?;
                    self.service = Some(service);
                    self.capture = Some(capture);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(None),
                Err(error) => {
                    return Err(format!("Studio estimate pipeline initialization: {error}"));
                }
            }
        }
        use pm_studio3d_engine::{
            compositor::Source,
            extract::{FinalQuality, SceneSource},
            service::{Denoise, Tier},
        };
        struct Policy<'a>(&'a studio::DocumentSource, FinalQuality, bool);
        impl SceneSource for Policy<'_> {
            fn is_video_sequence(&self) -> bool {
                self.2
            }
            fn scene(&self, r: &studio::SceneRequest) -> Result<studio::SceneInput, String> {
                self.0.scene(r)
            }
            fn auxiliary_layers(
                &self,
                r: &studio::SceneRequest,
            ) -> Result<Vec<pm_studio3d_engine::extract::AuxiliaryLayer>, String> {
                self.0.auxiliary_layers(r)
            }
            fn layer_failures(
                &self,
                r: &studio::SceneRequest,
            ) -> Result<Vec<pm_render::LayerFailure>, String> {
                self.0.layer_failures(r)
            }
            fn final_quality(
                &self,
                _: &studio::SceneRequest,
            ) -> Result<Option<FinalQuality>, String> {
                Ok(Some(self.1))
            }
        }
        let q = if self.high { pm_scene3d::quality::high() } else { pm_scene3d::quality::standard() };
        if self.timed.is_none() && self.denoise_model.is_none() {
            let probe = self
                .denoise_probe
                .get_or_insert_with(|| DenoiseProbe::new(true));
            if let Some(model) = probe.advance(cancel, epoch)? {
                self.denoise_model = Some(model);
                self.denoise_probe = None;
            }
            return Ok(None);
        }
        let spp = q["maxSamples"].as_u64().unwrap() as u32;
        let tier = Tier::Final {
            samples: spp,
            salt: 0,
            denoise: Denoise::Oidn,
        };
        let policy = Policy(
            &self.source,
            FinalQuality {
                sampling: pm_studio3d_engine::sampling::SamplingPolicy {
                    perceptual_noise: q["perceptualNoise"].as_bool().unwrap_or(false),
                    edge_multiplier: q["edgeSamplesMultiplier"].as_u64().unwrap_or(4) as u32,
                    diffuse_bounces: q["diffuseBounces"].as_u64().unwrap_or(0) as u32,
                    glossy_bounces: q["glossyBounces"].as_u64().unwrap_or(0) as u32,
                    transmission_bounces: q["transmissionBounces"].as_u64().unwrap_or(0) as u32,
                },
                min_samples: q["minSamples"].as_u64().unwrap() as u32,
                max_samples: spp,
                noise_threshold: q["noiseThreshold"].as_f64().unwrap() as f32,
                max_bounces: q["maxBounces"].as_u64().unwrap() as u32,
                caustics: q["caustics"] == true,
                denoise: true,
                half_resolution_guides: true,
                custom: false,
                high: self.high,
            },
            self.frames > 1,
        );
        if self.probe.is_none() {
            self.request.ticks = self.sample_times[self.stage];
            for failure in policy.layer_failures(&self.request)? {
                let warning = format!("{}: {}", failure.layer, failure.message);
                if !self.warnings.contains(&warning) {
                    self.warnings.push(warning);
                }
            }
            if self.source.needs_materials(&self.request)? {
                self.source.prepare_materials(
                    self.capture.as_mut().unwrap(),
                    &self.request,
                    tier,
                )?;
            }
            if !self.source.splat_layers(&self.request)?.is_empty() {
                return Err("Gaussian splat export estimates are not available".into());
            }
            let area = self.request_area();
            if let Some(timed) = &mut self.timed {
                let service = self.service.as_mut().unwrap();
                let frame = service.time_export_frame(&policy, self.request.clone(), spp)?;
                let Some(frame) = frame else {
                    self.timed = None;
                    self.stage = 0;
                    self.warnings.push("The trace correction is fitted on product and hero; unseen scene classes remain extrapolations".into());
                    return Ok(None);
                };
                timed.push(frame);
                self.stage = timed.len() - 1;
                if timed.len() <= STAGES {
                    return Ok(None);
                }
                let render = project_frames(
                    q["minSamples"].as_u64().unwrap() as u32,
                    spp,
                    &timed[1..],
                    area,
                    self.render_target.width as f64 * self.render_target.height as f64,
                    self.frames,
                )?;
                return Ok(Some(self.estimate(render)));
            }
            if self.stage == 0 {
                self.service.as_mut().unwrap().reset_caustic_map();
            }
            self.probe = Some(self.service.as_mut().unwrap().begin_calibration(
                &policy,
                self.request.clone(),
                spp,
                (self.render_target.width, self.render_target.height),
            )?);
            return Ok(None);
        }
        let Some(m) = self.service.as_mut().unwrap().advance_calibration(
            self.probe.as_mut().unwrap(),
            cancel,
            epoch,
        )?
        else {
            return Ok(None);
        };
        self.pair.push(m);
        self.probe = None;
        self.stage += 1;
        if self.stage < STAGES {
            return Ok(None);
        }
        let render = {
            let pixels = self.render_target.width as f64 * self.render_target.height as f64;
            let area = self.request_area();
            project(
                q["minSamples"].as_u64().unwrap() as u32,
                spp,
                &self.pair,
                self.denoise_model.unwrap_or_default(),
                area,
                pixels,
                self.frames,
            )?
        };
        Ok(Some(self.estimate(render)))
    }
    /// How many times the pixels of a measured frame the export's have.
    fn request_area(&self) -> f64 {
        let pixels = |w: u32, h: u32| f64::from(w) * f64::from(h);
        pixels(self.render_target.width, self.render_target.height)
            / pixels(self.request.width, self.request.height)
    }
    fn estimate(&self, render: RenderEstimate) -> ExportEstimate {
        ExportEstimate {
            composition: self.request.composition.clone(),
            revision: self.request.revision,
            ticks: self.sample_times[0],
            width: self.target.width,
            height: self.target.height,
            render_scale: self.render_scale,
            high: self.high,
            render_width: self.render_target.width,
            render_height: self.render_target.height,
            frames: self.frames,
            calibration_width: self.request.width,
            calibration_height: self.request.height,
            extrapolated: self.render_target != Size::new(self.request.width, self.request.height),
            render,
            warnings: self.warnings.clone(),
            excludes: vec![
                "file I/O variation beyond the measured per-frame allowance".into(),
                "2D composition effects and material-source capture".into(),
                "animation variation between the first/middle/last sampled frames".into(),
                "additional motion-blur shutter samples".into(),
            ],
        }
    }
}
pub(crate) fn cancel(view: &mut crate::View, reason: &str) {
    view.export_estimate_cancel.fetch_add(1, Ordering::Relaxed);
    if let Some(p) = view.export_estimate.take() {
        let _ = p.reply.try_send(Err(reason.into()));
    }
    view.status.export_estimate = ExportEstimateState::Idle;
    view.export_estimate_stamp = None;
}
fn abandon(shared: &Shared, id: u64, p: &Pending, reason: &str) {
    let mut state = shared.state.lock().unwrap();
    if let Some(v) = state.views.get_mut(&id) {
        if v.export_estimate.is_none()
            && v.export_estimate_cancel.load(Ordering::Relaxed) == p.epoch
        {
            cancel(v, reason);
            state.notify();
        }
    }
    let _ = p.reply.try_send(Err(reason.into()));
}
pub(crate) fn run_one(engine: &mut render::Engine, shared: &Arc<Shared>) {
    let work = {
        let mut state = shared.state.lock().unwrap();
        state.views.iter_mut().find_map(|(id, v)| {
            if !v.export_estimate.as_ref().is_some_and(Pending::runnable) {
                return None;
            }
            let p = v.export_estimate.take()?;
            Some((
                *id,
                p,
                render::Scene {
                    doc: v.config.snapshot.document.clone(),
                    comp: v.config.composition.clone(),
                    media: v.paths.clone(),
                    content: v.content,
                },
                v.resources.clone(),
            ))
        })
    };
    let Some((id, mut p, scene, resources)) = work else {
        return;
    };
    let current = |state: &crate::State| {
        state.views.get(&id).is_some_and(|v| {
            v.stamp == p.stamp
                && v.content == p.content
                && v.export_estimate.is_none()
                && v.desired_rate.num == 0
                && p.cancel.load(Ordering::Relaxed) == p.epoch
        }) && !state.stop
            && state.halted.is_none()
    };
    if !current(&shared.state.lock().unwrap()) {
        abandon(
            shared,
            id,
            &p,
            "export estimate scene changed before calibration",
        );
        return;
    }
    #[cfg(feature = "kernel")]
    let step = (|| {
        if p.calibration.is_none() {
            engine.set_resources(resources);
            p.calibration = Some(
                engine
                    .start_export_calibration(
                        &scene,
                        p.time,
                        p.size,
                        p.frames,
                        p.render_scale,
                        p.high,
                        shared.wake.clone(),
                    )
                    .map_err(|e| e.to_string())?,
            );
        }
        p.calibration.as_mut().unwrap().advance(&p.cancel, p.epoch)
    })();
    #[cfg(not(feature = "kernel"))]
    let step: Result<Option<ExportEstimate>, String> = {
        let _ = (engine, scene, resources);
        Err("Studio estimates need the native document adapter".into())
    };
    let mut state = shared.state.lock().unwrap();
    if !current(&state) {
        drop(state);
        abandon(
            shared,
            id,
            &p,
            "export estimate scene changed before completion",
        );
        return;
    }
    let v = state.views.get_mut(&id).unwrap();
    match step {
        Ok(Some(estimate)) => {
            v.export_estimate_cache = Some((p.stamp, p.content, estimate.clone()));
            v.status.export_estimate = ExportEstimateState::Ready {
                estimate: estimate.clone(),
            };
            let _ = p.reply.try_send(Ok(estimate));
        }
        Ok(None) => {
            #[cfg(feature = "kernel")]
            {
                v.status.export_estimate = ExportEstimateState::Measuring {
                    completed: p.calibration.as_ref().unwrap().stage,
                    total: STAGES,
                };
            }
            v.export_estimate = Some(p);
        }
        Err(message) => {
            v.status.export_estimate = ExportEstimateState::Failed {
                message: message.clone(),
            };
            let _ = p.reply.try_send(Err(message));
        }
    }
    state.notify();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calibration_is_bounded_and_band_preserves_point() {
        assert_eq!(calibration_size(Size::new(1920, 1080)), Size::new(480, 270));
        assert_eq!(calibration_size(Size::new(64, 64)), Size::new(64, 64));
        assert!(validate(Size::new(0, 1080), 1).is_err());
        assert!(validate(Size::new(1920, 1080), 0).is_err());
        let band = band(1000.);
        assert_eq!((band.min, band.max), (850., 1200.));
    }
    #[cfg(feature = "kernel")]
    #[test]
    fn timed_frames_grow_with_the_picture_and_the_middle_counts_most() {
        let timed = [[2., 100.], [2., 200.], [2., 300.]];
        let at = |area: f64| project_frames(8, 128, &timed, area, 0., 10).unwrap();
        // As large as what was timed: as long.
        assert!((at(1.).frame_ms.min - 202. * 0.85).abs() < 1e-9);
        assert!((at(1.).total_ms.max - 202. * 1.2 * 10.).abs() < 1e-6);
        // Four times the pixels: longer, though not quite four times.
        let four = at(4.).trace_ms.max / at(1.).trace_ms.max;
        assert!((2. ..4.).contains(&four), "{four}");
        assert!(project_frames(8, 128, &[[f64::NAN; 2]; 3], 1., 0., 10).is_err());
    }
    #[cfg(feature = "kernel")]
    #[test]
    fn cold_photons_are_amortized_and_denoising_has_fixed_overhead() {
        let mut m = vec![
            Measurement {
                samples: 32,
                average_samples: 20.,
                cap_fraction: 0.1,
                trace_ms: 10.,
                prepare_ms: 3.,
                guides_ms: 2.,
                beauty_pixels: 100,
                projected_beauty_pixels: 400.,
                beauty_layers: 1.,
                ..Default::default()
            };
            3
        ];
        m[0].photon_ms = 30.;
        let model = DenoiseModel {
            backend: "cpu",
            guide_fixed: 10.,
            guide_pixel: 0.01,
            beauty_fixed: 5.,
            beauty_pixel: 0.02,
        };
        let p = project(8, 128, &m, model, 4., 400., 30).unwrap();
        assert_eq!(p.photon_setup_ms, 1.);
        assert_eq!(p.oidn_ms, 27.);
        assert_eq!(p.calibration.average_samples, 20.);
        assert_eq!(p.calibration.denoise_backend, "cpu");
        m[1].backend = "metal";
        assert!(project(8, 128, &m, model, 4., 400., 30).is_err(),
            "a CPU cost model must not project measurements from Metal");
        m[1].backend = "cpu";
        assert!(project(8, 128, &m, model, 4., 400., 30).is_ok());
        m[1].photon_ms = 30.;
        m[2].photon_ms = 30.;
        assert_eq!(
            project(8, 128, &m, model, 4., 400., 30)
                .unwrap()
                .photon_setup_ms,
            30.
        );
        m[0].trace_ms = f64::NAN;
        assert!(project(8, 128, &m, model, 4., 400., 30).is_err());
        m[0].trace_ms = 10.;
        m[0].samples = 0;
        assert!(project(8, 128, &m, model, 4., 400., 30).is_err());
    }
    #[cfg(feature = "kernel")]
    #[test]
    fn initializer_unwind_releases_the_single_slot_and_wakes_the_worker() {
        use std::sync::atomic::AtomicBool;
        let busy = Arc::new(AtomicBool::new(true));
        let done = Arc::new(AtomicBool::new(false));
        let (wake, receive) = std::sync::mpsc::sync_channel(1);
        let signal = InitializationFinished {
            busy: busy.clone(),
            done: done.clone(),
            wake,
        };
        let result = std::panic::catch_unwind(|| {
            let _signal = signal;
            panic!("initializer failure fixture");
        });
        assert!(result.is_err());
        assert!(!busy.load(Ordering::Acquire));
        assert!(done.load(Ordering::Acquire));
        assert_eq!(receive.try_recv(), Ok(()));
    }
    #[cfg(feature = "kernel")]
    #[test]
    fn viewer_requests_coalesce_and_changed_frames_cancel_without_calibrating() {
        use crate::{EngineService, Output, Quality, ViewerConfig};
        let service = EngineService::start(pm_gpu::Gpu::new("estimate queue").unwrap()).unwrap();
        let (entered, signal) = std::sync::mpsc::channel();
        let (release, barrier) = std::sync::mpsc::channel();
        *service.shared.before_submit.lock().unwrap() = Some(Box::new(move || {
            entered.send(()).unwrap();
            barrier
                .recv_timeout(std::time::Duration::from_secs(20))
                .unwrap();
        }));
        let doc = pm_model::json::parse(include_str!("../tests/fixtures/shapes.json")).unwrap();
        let snapshot = pm_kernel::DocumentStore::new_untitled(doc).snapshot();
        let comp = snapshot.open_comp().unwrap();
        let viewer = service
            .viewer(ViewerConfig {
                snapshot,
                composition: comp,
                media: Default::default(),
                output: Output {
                    width: 64,
                    height: 64,
                    display: 1,
                    headroom: 1.,
                    crop: None,
                },
                #[cfg(target_os = "macos")]
                layer: None,
                rate: pm_time::Rate::FPS_30,
                end: None,
                audio: false,
            })
            .unwrap();
        signal
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap();
        let stamp = viewer.stamp().unwrap();
        let old = viewer
            .estimate_studio_export(stamp, Ticks::ZERO, Size::new(64, 64), 1)
            .unwrap();
        let next = viewer
            .estimate_studio_export(stamp, Ticks::ZERO, Size::new(64, 64), 2)
            .unwrap();
        assert!(old.try_recv().unwrap().unwrap_err().contains("superseded"));
        assert!(matches!(
            viewer.status().export_estimate,
            ExportEstimateState::Queued
        ));
        // Simulate an in-flight estimate after the worker took it from the
        // queue. A cache hit must supersede that lease as well as queued work.
        let cached = ExportEstimate {
            composition: viewer.shared.state.lock().unwrap().views[&viewer.id]
                .config
                .composition
                .clone(),
            revision: stamp.revision,
            ticks: 0,
            width: 64,
            height: 64,
            render_scale: 1.,
            high: false,
            render_width: 64,
            render_height: 64,
            frames: 1,
            calibration_width: 64,
            calibration_height: 64,
            extrapolated: false,
            render: Default::default(),
            warnings: vec![],
            excludes: vec![],
        };
        let inflight = {
            let mut state = service.shared.state.lock().unwrap();
            let v = state.views.get_mut(&viewer.id).unwrap();
            v.export_estimate_cache = Some((stamp, v.content, cached.clone()));
            v.export_estimate.take().unwrap()
        };
        let hit = viewer
            .estimate_studio_export(stamp, Ticks::ZERO, Size::new(64, 64), 1)
            .unwrap();
        assert_eq!(hit.try_recv().unwrap().unwrap(), cached);
        assert_ne!(inflight.cancel.load(Ordering::Relaxed), inflight.epoch);
        abandon(
            &service.shared,
            viewer.id,
            &inflight,
            "scene changed after cached estimate",
        );
        assert!(
            next.try_recv()
                .unwrap()
                .unwrap_err()
                .contains("cached estimate")
        );
        assert_eq!(
            viewer.status().export_estimate,
            ExportEstimateState::Ready { estimate: cached }
        );
        let next = viewer
            .estimate_studio_export(stamp, Ticks::ZERO, Size::new(64, 64), 2)
            .unwrap();
        viewer.quality(Quality::Half).unwrap();
        assert!(matches!(
            viewer.status().export_estimate,
            ExportEstimateState::Idle
        ));
        release.send(()).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            match next.try_recv() {
                Ok(result) => {
                    assert!(result.unwrap_err().contains("scene changed"));
                    break;
                }
                Err(async_channel::TryRecvError::Empty) => {
                    assert!(std::time::Instant::now() < until);
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Err(e) => panic!("estimate channel closed: {e}"),
            }
        }
        assert!(matches!(
            viewer.status().export_estimate,
            ExportEstimateState::Idle
        ));
        // An export that starts drops the estimate: the viewer is no longer
        // busy with it, so the export's frames are not held behind it.
        let stamp = viewer.stamp().unwrap();
        let dropped = viewer
            .estimate_studio_export(stamp, Ticks::ZERO, Size::new(64, 64), 3)
            .unwrap();
        assert!(matches!(
            viewer.status().export_estimate,
            ExportEstimateState::Queued
        ));
        viewer.cancel_export_estimate("an export started");
        assert!(matches!(
            viewer.status().export_estimate,
            ExportEstimateState::Idle
        ));
        assert!(
            dropped
                .try_recv()
                .unwrap()
                .unwrap_err()
                .contains("an export started")
        );
        assert!(
            service.shared.state.lock().unwrap().views[&viewer.id]
                .export_estimate
                .is_none()
        );
        viewer.retire();
    }
}
