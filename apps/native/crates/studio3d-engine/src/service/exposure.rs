//! A video frame with motion blur, denoised once.
//!
//! The scene is traced at each moment of the exposure into one film. The
//! moments share the rays of a single frame, so a blurred frame costs about
//! what a sharp one does and has as little noise, where rendering each moment
//! by itself and averaging the pictures costs a whole frame every time.
use super::*;

/// `exposure()` in trace.wgsl counts moments in five bits.
const MOST_MOMENTS: usize = 31;

impl StudioService {
    /// One picture of `layers`, which must be every layer of the scene, exposed
    /// over `requests` in time order. `ready` prepares the source for each.
    /// `None` when this frame needs another path: a still, a preview, exact
    /// sampling, a layer that failed, or a device without the native denoiser.
    pub fn render_exposure(
        &mut self,
        source: &dyn SceneSource,
        requests: &[SceneRequest],
        tier: Tier,
        layers: &[&str],
        ready: &mut dyn FnMut(&SceneRequest) -> Result<(), String>,
    ) -> Result<Option<RenderedScene>, String> {
        let start = std::time::Instant::now();
        let Tier::Final { salt, .. } = tier else {
            return Ok(None);
        };
        if !(2..=MOST_MOMENTS).contains(&requests.len())
            || !source.is_video_sequence()
            || source.is_interactive_preview()
            || source.is_cancellable_preview()
        {
            return Ok(None);
        }
        // The moments lie evenly about the frame's own time. Those past a cut
        // show the frame as it is then. Half a tick lost there is on the far
        // side of a cut at that very time, so it rounds up.
        let middle = &requests[requests.len() / 2];
        let around = middle.ticks + requests[(requests.len() - 1) / 2].ticks;
        let own = SceneRequest { ticks: (around + 1).div_euclid(2), ..middle.clone() };
        let mut requests: Vec<_> = requests.iter().collect();
        if [requests[0], requests[requests.len() - 1]].iter().any(|end| !source.same_shot(end, &own)) {
            for request in &mut requests {
                if !source.same_shot(request, &own) {
                    *request = &own;
                }
            }
        }
        let last = requests[requests.len() - 1];
        let moments = requests.len() as u32;
        let before = self.previous.clone();
        let before_export = self.last_instant_export.take();
        self.last_preview_camera = None;
        self.last_trace_size = None;

        // Nothing moves during many exposures. Those are ordinary frames, and
        // cost nothing when the frame before showed the same.
        let mut moves = false;
        let mut first: Option<Vec<u8>> = None;
        for &request in &requests {
            let Some(scene) = self.pose(source, request, tier, layers, ready)? else {
                return Ok(None);
            };
            match &first {
                Some(key) if *key != scene.key => {
                    moves = true;
                    break;
                }
                Some(_) => {}
                None => first = Some(scene.key),
            }
        }
        if !moves {
            self.previous = before;
            self.last_instant_export = before_export;
            return self
                .render_oriented(source, last.clone(), tier, true, Some(layers))
                .map(Some);
        }

        let salt = frame_salt(salt.wrapping_add(salt_offset()), last.ticks);
        let frames_worth = self.frames_worth();
        let mut scene = None;
        // Fast looks twice at most. High goes on until every pixel has the rays
        // it needs, or `high` says that was all.
        let mut high: Option<(pm_studio::gpu::AdaptiveConfig, bool)> = None;
        for round in 0.. {
            let second = round > 0;
            if match high {
                Some((sampling, wanted)) => second && (!wanted || round >= Renderer::exposure_rounds(moments, sampling)),
                None => round > 1 || second && !self.renderer.as_ref().unwrap().wants_second_look(),
            } {
                break;
            }
            for (moment, request) in requests.iter().enumerate() {
                let Some(posed) = self.pose(source, request, tier, layers, ready)? else {
                    return Ok(None);
                };
                let q = posed.quality.unwrap();
                let r = self.renderer.as_mut().unwrap();
                r.lean_paths = false;
                r.preserve_highlights = true;
                r.export_filter = true;
                r.resolve_emissive_maps = true;
                r.resampled_gi = false;
                r.invalidate_history();
                r.set_photon_budget(if posed.heavy && !q.unhurried() {
                    PhotonBudget::Preview
                } else {
                    PhotonBudget::Complete
                });
                configure_native(r, &q, q.caustics, true, salt);
                r.set_output_all_objects(posed.outputs.iter().any(|(_, _, void)| *void));
                let moment = moment as u32;
                if moment == 0 && !second {
                    r.export_temporal = std::env::var_os("STUDIO_NO_EXPORT_TEMPORAL").is_none();
                    let follows = before.as_ref()
                        .is_some_and(|(prev, _)| next_video_frame(prev, last) && source.same_shot(prev, last));
                    r.centred = self.centred && r.export_temporal;
                    if !(r.export_temporal && follows) {
                        r.reset_export_temporal();
                    }
                }
                let bounces = native_bounces(q, false, posed.heavy, false);
                if q.high {
                    let sampling = high_sampling(&q);
                    match r.trace_whole_exposure(round, moment, moments, bounces, sampling) {
                        Ok(wanted) => high = Some((sampling, wanted)),
                        Err(error) => {
                            eprintln!("Studio exposure failed; rendering its moments apart: {error}");
                            return Ok(None);
                        }
                    }
                } else if second {
                    r.refine_exposure(moment, moments);
                } else {
                    let scale = if posed.heavy { 1 } else { posed.features.native_scale(q.max_samples) };
                    if let Err(error) = r.trace_exposure(moment, moments, q.video_scale(scale) * frames_worth, bounces) {
                        eprintln!("Studio exposure failed; rendering its moments apart: {error}");
                        return Ok(None);
                    }
                }
                scene = Some(posed);
            }
        }
        let scene = scene.expect("an exposure has moments");
        let r = self.renderer.as_mut().unwrap();
        let picture = match high {
            Some((sampling, _)) => r.finish_whole_exposure(true, sampling),
            None => r.finish_exposure(pm_studio::oidn::Quality::Balanced, true),
        };
        let texture = match picture {
            Ok(texture) => texture,
            Err(error) => {
                eprintln!("Studio exposure failed; rendering its moments apart: {error}");
                return Ok(None);
            }
        };
        let layers = vec![LayerTexture { layer: String::new(), texture: own_copy(r, &texture) }];
        let mut timings = FrameTimings {
            export_path: Some(Path::Native),
            pipeline: r.timings,
            ..Default::default()
        };
        if let Some(oidn) = r.last_zc_oidn_timings.take() {
            timings.oidn = oidn;
        }
        timings.total_ms = start.elapsed().as_secs_f64() * 1000.;
        let samples = r.samples;
        let (adapter, hardware_rt) = (r.adapter.clone(), r.uses_hardware_rt());
        if let Some(mut export) = scene.export {
            export.flip = true;
            if let (Some(old), Some((prev, key))) = (&before_export, &before) {
                export.step = old.next_step(prev, last, &export, key, &scene.key);
                export.animated_lighting = export.step.is_some() && old.animated_lighting;
            }
            // `held` stays empty: this is the picture of a movement, and a frame
            // that rests where it ended must not show it again.
            self.last_instant_export = Some(export);
        }
        self.previous_tier = Some(tier);
        Ok(Some(RenderedScene {
            request: last.clone(),
            layers,
            samples,
            adapter,
            hardware_rt,
            timings,
            failures: vec![],
        }))
    }

    /// Make `request`'s scene current, or `None` when it cannot be one moment
    /// of a native frame.
    fn pose(
        &mut self,
        source: &dyn SceneSource,
        request: &SceneRequest,
        tier: Tier,
        layers: &[&str],
        ready: &mut dyn FnMut(&SceneRequest) -> Result<(), String>,
    ) -> Result<Option<PreparedScene>, String> {
        ready(request)?;
        let PrepareOutcome::Ready(scene) =
            self.prepare_scene(source, request.clone(), tier, Some(true), Some(layers))?
        else {
            return Ok(None);
        };
        // What the renderer holds now, for the next upload to compare with.
        self.previous = Some((request.clone(), scene.key.clone()));
        self.resource_start = scene.resource_start;
        let native = scene.instant_cycles
            && scene.prefer_native_video
            && (scene.combined_all || self.apart.is_some() && scene.outputs.len() == 1)
            && !scene.strict_sampling
            && scene.quality.is_some()
            && scene.failures.is_empty()
            && (scene.width, scene.height) == (request.width, request.height);
        Ok(native.then_some(*scene))
    }
}
