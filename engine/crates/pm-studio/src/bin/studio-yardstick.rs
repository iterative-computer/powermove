//! Test-only corpus export. Blender is invoked only by tools/cycles-yardstick.
use pm_studio::{
    environment::EnvironmentMap,
    gpu::{Renderer, write_png},
    scene,
};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

/// Degrees the camera turns between the frames of an `--export` move.
#[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
const EXPORT_TURN: f32 = 0.25;

#[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
fn finished(device: &wgpu::Device) {
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
}

/// The renderer draws its next frames over the pictures it handed out.
#[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
fn own_copy(r: &Renderer, picture: &wgpu::Texture) -> wgpu::Texture {
    let copy = r.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("yardstick frame"),
        size: picture.size(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: picture.dimension(),
        format: picture.format(),
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut encoder = r.device().create_command_encoder(&Default::default());
    encoder.copy_texture_to_texture(picture.as_image_copy(), copy.as_image_copy(), picture.size());
    r.queue().submit([encoder.finish()]);
    copy
}

fn arg(args: &[String], name: &str, default: &str) -> String {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| default.into())
}
fn exr(path: &Path, w: u32, h: u32, pixels: Vec<f32>) {
    image::Rgba32FImage::from_raw(w, h, pixels)
        .unwrap()
        .save(path)
        .unwrap();
}
// Diagnostics stay in the test binary. Capture each stage before the next
// one runs, so a later failure cannot erase the last known good state.
#[cfg(any(test, all(feature = "oidn", feature = "metalfx", target_os = "macos")))]
fn rgb_summary(rgba: &[f32]) -> serde_json::Value {
    let mut peak = 0f32;
    let mut nonfinite = 0usize;
    let mut lit = 0usize;
    let mut sum = 0f64;
    for px in rgba.chunks_exact(4) {
        if px[..3].iter().any(|v| !v.is_finite()) {
            nonfinite += 1;
            continue;
        }
        let max_rgb = px[0].max(px[1]).max(px[2]);
        peak = peak.max(max_rgb);
        lit += usize::from(max_rgb > 0.);
        sum += f64::from(px[0]) * 0.2126 + f64::from(px[1]) * 0.7152 + f64::from(px[2]) * 0.0722;
    }
    let count = rgba.len() / 4;
    serde_json::json!({
        "pixels":count, "lit":lit, "nonfinite":nonfinite, "peak":peak,
        "mean_luma":sum / (count - nonfinite).max(1) as f64,
    })
}

#[cfg(test)]
#[test]
fn stage_summary_excludes_alpha_and_flags_invalid_samples() {
    let s = rgb_summary(&[0., 0., 0., 1., 2., 2., 2., 0., f32::NAN, 1., 0., 0.]);
    assert_eq!(s["lit"], 1);
    assert_eq!(s["nonfinite"], 1);
    assert_eq!(s["peak"], 2.);
    assert_eq!(s["mean_luma"], 1.);
}

/// Remove one or both layers before *either* renderer sees the scene.
fn isolate_fiber_layers(scene: &mut scene::Scene, layers: &str) {
    assert!(matches!(layers, "base" | "sheen" | "anisotropy"));
    for material in &mut scene.materials {
        if layers != "sheen" {
            material.sheen = 0.;
        }
        if layers != "anisotropy" {
            material.anisotropy = 0.;
        }
    }
}

#[cfg(test)]
#[test]
fn fiber_controls_change_only_the_selected_material_fields() {
    let original = scene::preset("fiber", "starlight", 0.).unwrap();
    assert!(
        original
            .materials
            .iter()
            .any(|m| m.sheen > 0. && m.anisotropy > 0.)
    );
    for mode in ["base", "sheen", "anisotropy"] {
        let mut expected = serde_json::to_value(&original).unwrap();
        for m in expected["materials"].as_array_mut().unwrap() {
            for key in ["sheen", "anisotropy"] {
                if mode != key {
                    m[key] = serde_json::json!(0.0);
                }
            }
        }
        let mut scene = original.clone();
        isolate_fiber_layers(&mut scene, mode);
        assert!(serde_json::to_value(&scene).unwrap() == expected, "{mode}");
    }
}

/// Leaves out what the two renderers define differently, so that the rest of a
/// picture can be compared: a lamp in front of another one hides it from some
/// ways of sampling and not from others, and Cycles brushes metal only so far.
fn make_comparable(s: &mut scene::Scene) {
    let large = |l: &scene::Softbox| l.u.length() * l.v.length() > 250_000.;
    let before = s.lights.len();
    s.lights.retain(|l| !large(l));
    if s.lights.len() < before {
        for light in &mut s.lights {
            light.radiance = light.radiance * 1.6;
        }
    }
    for material in &mut s.materials {
        material.anisotropy = material.anisotropy.clamp(-9. / 11., 9. / 11.);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let name = arg(&args, "--scene", "hero");
    let out = PathBuf::from(arg(&args, "--out", "/tmp/pm-shots/studio3d/laneE/hero"));
    std::fs::create_dir_all(&out).unwrap();
    let size = arg(&args, "--size", "320x180");
    let (w, h) = size.split_once('x').unwrap();
    let (w, h): (u32, u32) = (w.parse().unwrap(), h.parse().unwrap());
    assert!(
        w > 0 && h > 0 && w <= 1920 && h <= 1080,
        "bounded diagnostic resolution"
    );
    let spp: u32 = arg(&args, "--spp", "256").parse().unwrap();
    assert!((1..=4096).contains(&spp));
    // The exact edge-on pose at zero is subpixel at this diagnostic size.
    let time = if name == "edge" { 0.125 } else { 0. };
    let input = arg(&args, "--input", "");
    let fiber_layers = arg(&args, "--fiber-layers", "");
    if args.iter().any(|a| a == "--fiber-layers") {
        assert!(
            name == "fiber" && input.is_empty() && !fiber_layers.is_empty(),
            "--fiber-layers requires the fiber preset and a layer selection"
        );
    }
    let source = if input.is_empty() {
        scene::preset(&name, "starlight", time).expect("corpus scene")
    } else {
        serde_json::from_slice(&std::fs::read(input).expect("scene input")).expect("scene JSON")
    };
    let mut s = source.expanded().expect("expanded geometry");
    if !fiber_layers.is_empty() {
        isolate_fiber_layers(&mut s, &fiber_layers);
    }
    if args.iter().any(|a| a == "--comparable") {
        make_comparable(&mut s);
    }
    s.world.adaptive.enabled = false;
    let frame: u32 = arg(&args, "--orbit-frame", "0").parse().unwrap();
    let variant: u32 = arg(&args, "--variant", "0").parse().unwrap();
    assert!(variant < 4);
    if variant & 1 != 0 {
        for light in &mut s.lights {
            light.radiance = light.radiance * 0.55;
        }
        if let Some(sky) = &mut s.world.sky {
            sky.azimuth += 45.;
        }
    }
    if variant & 2 != 0 {
        let c = &mut s.camera;
        c.focal_mm *= 1.14;
        c.fov = 2. * (12. / c.focal_mm).atan().to_degrees();
        c.f_stop = 5.6;
    }
    let camera = s.camera;
    let candidate = args.iter().any(|a| a == "--candidate");
    // Judge a frame of a slow camera move, drawn the way a video export draws
    // it: few samples, new ones each frame, averaged with the frames beside it.
    let export_lead: Option<u32> = args.iter().any(|a| a == "--export")
        .then(|| arg(&args, "--export", "8").parse().expect("frames before the judged one"));
    let rest = args.iter().any(|a| a == "--rest");
    assert!(export_lead.is_none() || (candidate && fiber_layers.is_empty() && !args.iter().any(|a| a == "--diagnose")));
    let poses: Vec<u32> = arg(&args, "--poses", "")
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|v| v.parse().expect("orbit pose"))
        .collect();
    let independent = !poses.is_empty();
    let frames: u32 = if independent {
        assert!(candidate && frame == 0 && !args.iter().any(|a| a == "--frames"));
        poses.len() as u32
    } else {
        arg(&args, "--frames", "1").parse().unwrap()
    };
    assert!((1..=180).contains(&frames) && (candidate || frames == 1));
    if frame != 0 {
        s.camera = s.camera.orbit_frame(frame);
    }
    let start = Instant::now();
    let mut r = Renderer::new(w, h).expect("Studio GPU");
    r.hardware_rt = !args.iter().any(|a| a == "--no-rt");
    r.live = false;
    let (screen, sw, sh) = scene::preset_screen(&name);
    r.set_screen(&screen, sw, sh);
    write_png(&out.join("screen.png"), sw, sh, &screen).unwrap();
    let prepared = if candidate && r.hardware_rt && r.has_hardware_rt() {
        s.prepare_for_rt()
    } else {
        s.prepare()
    };
    r.set_scene(&s, &prepared);
    if args.iter().any(|a| a == "--no-caustics") {
        r.caustics = false;
    }
    // Final transport, eight bounces, no denoising. Unclamped to match Cycles
    // and shipped Final/Cinema exports.
    let clamp = arg(&args, "--clamp", "0").parse().unwrap();
    let root = out;
    #[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
    let features = pm_studio::strategy::Features::inspect(&s, &prepared);
    #[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
    let mut history = false;
    for index in 0..frames {
        let out = if frames == 1 {
            root.clone()
        } else {
            root.join(format!("{index:03}"))
        };
        if frames > 1 {
            std::fs::create_dir_all(&out).unwrap();
            std::fs::copy(root.join("screen.png"), out.join("screen.png")).unwrap();
        }
        let frame = if independent {
            poses[index as usize]
        } else {
            frame.checked_add(index).unwrap()
        };
        let moving = index > 0 && !independent;
        if independent {
            r.invalidate_history();
        }
        if index > 0 || independent {
            s.camera = camera.orbit_frame(frame);
            r.set_camera(&s);
        }
        #[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
        let mut measure = serde_json::Value::Null;
        #[cfg(not(all(feature = "oidn", feature = "metalfx", target_os = "macos")))]
        let measure = serde_json::Value::Null;
        if candidate {
            #[cfg(all(feature = "oidn", feature = "metalfx", target_os = "macos"))]
            {
                use pm_studio::strategy::Path as Strategy;
                let native = w % 16 == 0 && w >= 128 && h >= 72 && r.has_zero_copy_oidn();
                let temporal = w >= 128 && h >= 72 && r.metalfx_enabled;
                // The diagnostic removes material layers, not the original
                // preset's sampling floor, denoiser or animation policy.
                let mut policy = features;
                if !fiber_layers.is_empty() {
                    policy.fiber = true;
                }
                let mut path = policy.choose(native, temporal, false);
                if moving && temporal && policy.temporal_motion(w, h) {
                    path = Strategy::Temporal;
                }
                r.resampled_gi = policy.cache_indirect(path);
                r.set_precomputed_caustics(r.caustics);
                // Match the exporter's fixed seed. Temporal reconstruction
                // advances its own jitter sequence across video frames.
                r.set_time_seed(0);
                let diagnose = args.iter().any(|a| a == "--diagnose");
                let timer = Instant::now();
                let mut frame_seconds = vec![];
                let mut join_seconds = 0.;
                let pixels = match path {
                    _ if export_lead.is_some() => {
                        r.resampled_gi = policy.cache_indirect(Strategy::Native);
                        r.watch_caustics = Some(pm_studio::gpu::Cadence::Export);
                        r.export_temporal = true;
                        r.centred = true;
                        // Tells which part of the export a fault comes from.
                        for part in arg(&args, "--without", "").split(',').filter(|p| !p.is_empty()) {
                            match part {
                                "reuse" => r.resampled_gi = false,
                                "watch" => r.watch_caustics = None,
                                "history" => r.export_temporal = false,
                                "floor" => r.store_floor_light = false,
                                "caustics" => r.caustics = false,
                                "stored-caustics" => r.set_precomputed_caustics(false),
                                _ => panic!("--without takes reuse, watch, history, floor, caustics or stored-caustics"),
                            }
                        }
                        r.reset_export_temporal();
                        let lead = export_lead.unwrap();
                        let last = s.camera;
                        // The app's `Compositor::centred`: a frame is averaged with
                        // the four on either side, so go on for four more.
                        let mut film = Vec::new();
                        let reach: usize = arg(&args, "--reach", "4").parse().unwrap();
                        r.takes = if rest { 2 * reach as u32 + 1 } else { 1 };
                        for step in 0..lead + 1 + reach as u32 {
                            // `--rest`: a still takes the same instant over and over.
                            let turn = if rest { 0. } else { (lead as f32 - step as f32) * EXPORT_TURN.to_radians() };
                            s.camera = scene::Camera {
                                position: last.target + (last.position - last.target).rotate_y(turn),
                                ..last
                            };
                            r.set_camera(&s);
                            r.set_time_seed(step * 8);
                            let timer = Instant::now();
                            // `--high N`: as High exports, with up to N rays a pixel.
                            let high: u32 = arg(&args, "--high", "0").parse().unwrap();
                            if high > 0 {
                                r.whole_paths = true;
                                if let Some(rays) = args.iter().position(|a| a == "--rays") {
                                    r.rays_per_level = args[rays + 1].parse().unwrap();
                                }
                                r.resampled_gi = false;
                                r.export_temporal = false;
                            }
                            // As many rays as `FinalQuality::video_scale` asks for.
                            let (picture, _) = if high > 0 {
                                r.render_instant_cycles_adaptive_texture_interruptible(
                                    1, 8, pm_studio::oidn::Quality::Balanced, false,
                                    pm_studio::gpu::AdaptiveConfig { min_samples: 32, max_samples: high, relative_error: 0., absolute_error: 0., budget_ms: 0, fast_adaptive: false }, None,
                                ).unwrap()
                            } else { r
                                .render_instant_cycles_texture(
                                    policy.native_scale(spp).max(4),
                                    8,
                                    pm_studio::oidn::Quality::Balanced,
                                    false,
                                )
                                .unwrap() };
                            let guide = r.take_film_guide();
                            finished(r.device());
                            frame_seconds.push(timer.elapsed().as_secs_f64());
                            film.push((own_copy(&r, &picture), guide));
                            if film.len() > 2 * reach + 1 {
                                film.remove(0);
                            }
                        }
                        s.camera = last;
                        let at = film.len() - 1 - reach;
                        let side = |k: Option<usize>| k.and_then(|k| film.get(k)).and_then(|(picture, guide)| Some((picture, guide.as_ref()?)));
                        let pair = |k: usize| [side(at.checked_sub(k)), side(Some(at + k))];
                        let further: Vec<_> = (2..=reach).map(pair).collect();
                        let mut laid = None;
                        // The first time builds what the others reuse.
                        for _ in 0..2 {
                            let timer = Instant::now();
                            laid = film[at].1.as_ref().and_then(|guide| r.lay_over(
                                (&film[at].0, guide),
                                pair(1),
                                &further,
                                false,
                            ));
                            finished(r.device());
                            join_seconds = timer.elapsed().as_secs_f64();
                        }
                        let pixels = r.read_picture(laid.as_ref().unwrap_or(&film[at].0));
                        r.centred = false;
                        r.takes = 1;
                        r.export_temporal = false;
                        pixels
                    }
                    Strategy::Native => {
                        r.render_instant_cycles(
                            policy.native_scale(spp),
                            8,
                            pm_studio::oidn::Quality::High,
                        )
                        .unwrap()
                        .0
                    }
                    Strategy::Temporal => {
                        r.render_instant_metalfx(
                            w,
                            h,
                            if history {
                                policy.temporal_samples()
                            } else if spp > 64 {
                                2
                            } else {
                                1
                            },
                            8,
                            if spp > 64 { 4 } else { 3 },
                            !history,
                        )
                        .unwrap()
                        .0
                    }
                    Strategy::Adaptive => {
                        r.set_adaptive_sampling_with_floor(
                            pm_studio::environment::AdaptiveSampling {
                                enabled: true,
                                min_samples: policy.floor(8, spp),
                                relative_error: 0.08,
                                absolute_error: 0.001,
                            },
                            true,
                        );
                        r.trace(spp, 8, true, clamp);
                        let d = pm_studio::oidn::Denoiser::new().unwrap();
                        d.set_half_resolution_guides(true);
                        let failure = std::cell::Cell::new(None);
                        let pixels = r
                            .finish_with_layers(&|color, shade, albedo, normal| {
                                if diagnose {
                                    eprintln!(
                                        "frame {frame} albedo {} normal {}",
                                        rgb_summary(albedo),
                                        rgb_summary(normal)
                                    );
                                }
                                for (layer, rgb) in [("beauty", color), ("shade", shade)] {
                                    if diagnose {
                                        eprintln!(
                                            "frame {frame} {layer} before OIDN {}",
                                            rgb_summary(rgb)
                                        );
                                    }
                                    if let Err(error) =
                                        d.run(rgb, albedo, normal, 4, w as usize, h as usize)
                                    {
                                        failure
                                            .set(Some(format!("frame {frame} {layer}: {error}")));
                                        return Err(error);
                                    }
                                    if diagnose {
                                        eprintln!(
                                            "frame {frame} {layer} after OIDN {} {:?}",
                                            rgb_summary(rgb),
                                            d.timings()
                                        );
                                    }
                                }
                                Ok(())
                            })
                            .0;
                        // The editor can fall back to the noisy image. A benchmark
                        // promising a denoised comparison must report that failure.
                        if let Some(error) = failure.take() {
                            panic!("Cannot compare a failed denoise: {error}");
                        }
                        pixels
                    }
                };
                let mut seconds = timer.elapsed().as_secs_f64();
                if export_lead.is_some() {
                    // The first frame builds what the others reuse.
                    let mut later = frame_seconds[usize::from(frame_seconds.len() > 1)..].to_vec();
                    later.sort_by(f64::total_cmp);
                    seconds = later[later.len() / 2] + join_seconds;
                }
                let reused = history && path == Strategy::Temporal;
                history = !independent && path == Strategy::Temporal;
                measure = serde_json::json!({"strategy":path,"history":reused,"requested_indirect_reuse":r.resampled_gi,"gi_history_available":r.timings.gi_history_available,"features":features,"seconds":seconds,"device_bytes":r.allocated_gpu_bytes()});
                if export_lead.is_some() {
                    measure["strategy"] = serde_json::json!("Export");
                    measure["frame_seconds"] = serde_json::json!(frame_seconds);
                }
                write_png(&out.join("candidate.png"), w, h, &pixels).unwrap();
                if diagnose {
                    measure["diagnostic"] = serde_json::json!(true);
                    let lit = pixels.chunks_exact(4).filter(|p| p[..3] != [0; 3]).count();
                    eprintln!("frame {frame} packed lit={lit}/{} strategy={path:?}", w * h);
                    if path == Strategy::Adaptive {
                        let counts = r.sample_counts();
                        let sampled = counts.iter().filter(|&&c| c > 0.).count();
                        eprintln!(
                            "frame {frame} sampled={sampled}/{} raw {}",
                            w * h,
                            rgb_summary(&r.linear_beauty())
                        );
                        // Recompose the same accumulation after saving the candidate.
                        // No new paths or guide samples. Keep the exact display
                        // transform, emission and catcher used for the comparison.
                        let (noisy, _) = r.finish(0);
                        write_png(&out.join("before-denoise.png"), w, h, &noisy).unwrap();
                        let samples = image::ImageBuffer::<image::Luma<u16>, _>::from_fn(
                            w, h, |x, y| {
                                let c = counts[(y * w + x) as usize];
                                assert_eq!(c, c as u16 as f32, "invalid sample count");
                                image::Luma([c as u16])
                            },
                        );
                        samples.save(out.join("sample-counts.png")).unwrap();
                    }
                }
            }
            #[cfg(not(all(feature = "oidn", feature = "metalfx", target_os = "macos")))]
            panic!("--candidate requires macOS with oidn and metalfx");
        } else {
            // `--looks N`: that many plain renders with rays of their own, as light
            // before the backdrop and how much of the pixel that covers, in looks.f32,
            // and how bright the floor behind it is, in shades.f32.
            let looks: u32 = arg(&args, "--looks", "0").parse().unwrap();
            let (mut seen, mut lit) = (Vec::new(), Vec::new());
            for look in 0..looks {
                r.set_time_seed(arg(&args, "--seed", "0").parse::<u32>().unwrap() + 1 + look);
                r.trace(spp, arg(&args, "--bounces", "8").parse().unwrap(), true, clamp);
                let shades = r.radiance();
                for (light, shade) in r.linear_beauty().chunks_exact(4).zip(shades.chunks_exact(4)) {
                    seen.extend([light[0] * s.exposure, light[1] * s.exposure, light[2] * s.exposure, light[3]].iter().flat_map(|v| v.to_le_bytes()));
                    lit.extend(shade[3].to_le_bytes());
                }
            }
            if looks > 0 {
                std::fs::write(out.join("looks.f32"), seen).unwrap();
                std::fs::write(out.join("shades.f32"), lit).unwrap();
            }
            r.set_time_seed(arg(&args, "--seed", "0").parse().unwrap());
            r.trace(spp, arg(&args, "--bounces", "8").parse().unwrap(), true, clamp);
            let pixels = r.linear_beauty();
            exr(&out.join("studio.exr"), w, h, pixels.clone());
            let mut bytes = Vec::with_capacity(pixels.len() * 4);
            for p in pixels {
                bytes.extend(p.to_le_bytes());
            }
            std::fs::write(out.join("studio.rgba32f"), bytes).unwrap();
            let ids = r.first_hit_ids();
            std::fs::write(
                out.join("studio.ids"),
                ids.iter()
                    .flat_map(|id| id.to_le_bytes())
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            let (display, _) = r.finish(0);
            write_png(&out.join("studio.png"), w, h, &display).unwrap();
        }
        let map = s
            .world
            .hdri
            .clone()
            .or_else(|| s.world.sky.map(|sky| sky.bake(128, 64)))
            .unwrap_or_else(|| {
                let (mw, mh) = (256, 128);
                let pixels = (0..mh)
                    .flat_map(|y| {
                        let dy = (std::f32::consts::PI * (y as f32 + 0.5) / mh as f32).cos();
                        let color = if dy < 0. {
                            s.environment.1 * (1. - 0.5 * (-dy * 4.).clamp(0., 1.))
                        } else {
                            s.environment.1 * (1. - dy) + s.environment.0 * dy
                        };
                        std::iter::repeat_n(color, mw as usize)
                    })
                    .collect();
                EnvironmentMap {
                    width: mw,
                    height: mh,
                    pixels,
                    ..Default::default()
                }
            });
        let data = map
            .pixels
            .iter()
            .flat_map(|p| [p.x, p.y, p.z, 1.])
            .collect();
        exr(&out.join("world.exr"), map.width, map.height, data);
        let mut manifest = serde_json::json!({"scene":name,"candidate":measure,"variant":variant,"orbit_frame":frame,"time":time,"size":[w,h],"samples":spp,"bounces":8,"clamp":clamp,"adapter":r.adapter,"seconds":start.elapsed().as_secs_f64(),"hardware_rt":r.uses_hardware_rt(),"map":{"rotation":map.rotation,"intensity":map.intensity,"visible":s.world.hdri.as_ref().map_or_else(||s.world.sky.is_some_and(|s|s.visible),|m|m.visible)},"sun":s.world.sun(),"source":"scene.rs corpus, starlight finish","floor_albedo":0.82});
        if !fiber_layers.is_empty() {
            manifest["fiber_layers"] = serde_json::json!(fiber_layers);
        }
        std::fs::write(
            out.join("manifest.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(out.join("scene.json"), serde_json::to_string(&s).unwrap()).unwrap();
        // Make layer identity explicit for region masks, including shared instances.
        let layers: Vec<_> = s.instances.iter().enumerate().map(|(i,p)|serde_json::json!({"layer":p.layer.unwrap_or_else(||s.layers.as_ref().and_then(|l|l.get(p.object).copied()).unwrap_or(p.object as u32)),"object":p.object,"placement":i})).collect();
        std::fs::write(
            out.join("placements.json"),
            serde_json::to_string(&layers).unwrap(),
        )
        .unwrap();
        eprintln!(
            "{name}: {w}x{h} {spp}spp {:.2}s",
            start.elapsed().as_secs_f64()
        );
    }
}
