//! Native Metal GPU studio path tracer for Powermove `.pmm` models (via `pm-studio`).
//! Use --preview for interactive camera feedback. Default stills and --instant
//! keep the full photon budget and Studio's existing refinement settings.
//! --detail 0.5,0.75,4 renders a 4× close-up below the center of the frame.
use pm_modeling_core::dsl::eval_dsl;
use pm_modeling_core::math::V3;
use pm_studio::gpu::{PhotonBudget, Renderer, write_png};
use pm_studio::math::{Vec3, v3};
use pm_studio::mesh::Mesh as StudioMesh;
use pm_studio::scene::{Camera, Material, Object, Scene, Softbox};
use std::path::PathBuf;
use std::time::Instant;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

// Match Studio's still export policy. Preview and Lean reduce the number
// of photons by 8x and 16x respectively, so require an explicit selection.
fn photon_budget(name: Option<&str>) -> Result<PhotonBudget, String> {
    match name {
        None | Some("complete") => Ok(PhotonBudget::Complete),
        Some("preview") => Ok(PhotonBudget::Preview),
        Some("lean") => Ok(PhotonBudget::Lean),
        Some(other) => Err(format!("unknown photon budget {other:?}")),
    }
}

// This is the first native pass used for camera feedback. Never route a
// still, an Instant export or a photon-budget override into it implicitly.
struct RenderOptions {
    preview: bool,
    samples: u32,
    budget: PhotonBudget,
}

fn render_options(args: &[String]) -> Result<RenderOptions, String> {
    let preview = args.iter().any(|a| a == "--preview");
    if preview
        && args
            .iter()
            .any(|a| matches!(a.as_str(), "--live" | "--no-oidn"))
    {
        return Err("--preview needs Instant Cycles and Metal OIDN".into());
    }
    let samples = match arg(args, "--spp") {
        Some(n) => n.parse().map_err(|_| "invalid sample count")?,
        None if preview => 2,
        None => 48,
    };
    let name = arg(args, "--photon-budget");
    let budget = photon_budget(name.as_deref().or(preview.then_some("preview")))?;
    Ok(RenderOptions {
        preview,
        samples,
        budget,
    })
}

// Aim a longer lens through a point in the original camera frame. Coordinates
// are fractions measured from the upper left. All shading runs at output size.
fn detail_camera(camera: Camera, aspect: f32, spec: &str) -> Result<Camera, String> {
    let invalid = "expected --detail x,y,zoom with x and y in 0..1 and zoom >= 1";
    let mut values = spec.split(',').map(|v| v.parse::<f32>().ok());
    let (Some(Some(x)), Some(Some(y)), Some(Some(zoom)), None) =
        (values.next(), values.next(), values.next(), values.next())
    else {
        return Err(invalid.into());
    };
    let focal = camera.focal_mm * zoom;
    if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) || zoom < 1. || !focal.is_finite() {
        return Err(invalid.into());
    }
    let (_, right, up) = camera.basis();
    let half = (camera.position - camera.target).length() * (camera.fov.to_radians() * 0.5).tan();
    let target =
        camera.target + right * ((2. * x - 1.) * aspect * half) + up * ((1. - 2. * y) * half);
    Ok(Camera::lens(camera.position, target, focal, camera.f_stop))
}

// A wide, bright strip opposite the camera fills horizontal metal and
// liquid surfaces with its reflection. Move it to the side while keeping
// nearly the same panel area. The original rig remains available as hero.
fn rim_light(target: Vec3, radius: f32, az: f32, hero: bool) -> Softbox {
    let (angle, width, height) = if hero {
        (142., 5.2, 0.85)
    } else {
        (az + 125., 3., 1.45)
    };
    Softbox::aimed(
        target,
        angle,
        18.,
        radius * 4.3,
        radius * width,
        radius * height,
        v3(7., 7.2, 7.6),
    )
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!(
            "usage: pm-studio-render <input.pmm> -o <out.png> [--size 960x800] [--spp 48] [--bounces 6] [--az -34] [--el 21] [--focal 75] [--exposure 1.15] [--instant] [--preview] [--warm] [--orbit-frames N] [--lighting studio|hero|catalog] [--detail x,y,zoom] [--photon-budget complete|preview|lean] [--progressive-caustics] [--no-caustics] [--no-oidn] [--sharp-edges]"
        );
        std::process::exit(1);
    }
    let input = PathBuf::from(&args[1]);
    let out = PathBuf::from(
        arg(&args, "-o")
            .or_else(|| arg(&args, "--out"))
            .unwrap_or_else(|| "render.png".into()),
    );
    let (w, h) = arg(&args, "--size")
        .and_then(|s| {
            s.split_once('x')
                .map(|(a, b)| (a.parse().unwrap_or(960), b.parse().unwrap_or(800)))
        })
        .unwrap_or((960u32, 800u32));
    let RenderOptions {
        preview,
        samples: spp,
        budget,
    } = render_options(&args)?;
    let lighting = arg(&args, "--lighting").unwrap_or_else(|| "studio".into());
    if !matches!(lighting.as_str(), "studio" | "hero" | "catalog") {
        return Err(format!("unknown lighting preset {lighting:?}"));
    }
    let catalog = lighting == "catalog";
    let bounces: u32 = arg(&args, "--bounces")
        .and_then(|s| s.parse().ok())
        .unwrap_or(6);
    let az_deg: f32 = arg(&args, "--az")
        .and_then(|s| s.parse().ok())
        .unwrap_or(-34.0);
    let el_deg: f32 = arg(&args, "--el")
        .and_then(|s| s.parse().ok())
        .unwrap_or(21.0);
    let focal_mm: f32 = arg(&args, "--focal")
        .and_then(|s| s.parse().ok())
        .unwrap_or(75.0);
    let exposure: f32 = arg(&args, "--exposure")
        .and_then(|s| s.parse().ok())
        .unwrap_or(if catalog { 0.94 } else { 1.15 });
    let fill_frac: f32 = arg(&args, "--fill")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.84);
    let denoise: u32 = arg(&args, "--denoise")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let requested_instant = preview || args.iter().any(|a| a == "--instant");
    let use_oidn = cfg!(feature = "oidn") && !args.iter().any(|a| a == "--no-oidn");
    if spp == 0 || !(1..=32).contains(&bounces) {
        return Err("expected positive samples and 1–32 bounces".into());
    }

    let t_total = Instant::now();
    let src = std::fs::read_to_string(&input).expect("read .pmm");
    // One full still: have its denoiser ready by the time the trace is done.
    #[cfg(all(feature = "oidn", target_os = "macos"))]
    let mut early = (requested_instant
        && use_oidn
        && !["--preview", "--warm", "--orbit-frames"].iter().any(|o| args.iter().any(|a| a == o)))
    .then(|| std::thread::spawn(move || ready_denoiser(w, h)));

    let t_build = Instant::now();
    let built = eval_dsl(&src, false).expect("eval .pmm");
    let build_ms = t_build.elapsed().as_secs_f64() * 1000.0;

    // Convert BuiltScene into pm_studio::scene::Scene (in mm units: meters_per_unit = 0.001)
    let to_mm = (built.unit_scale * 1000.0) as f64;
    let materials: Vec<Material> = built
        .materials
        .iter()
        .map(|m| {
            let mut sm = Material::dielectric(
                v3(m.base_color[0], m.base_color[1], m.base_color[2]),
                m.roughness.max(0.015),
            );
            sm.metallic = m.metallic;
            sm.coat = m.clearcoat;
            sm.coat_roughness = m.clearcoat_roughness.max(0.012);
            sm.transmission = m.transmission;
            sm.ior = m.ior;
            sm.emission = v3(m.emissive[0], m.emissive[1], m.emissive[2]);
            let lname = m.name.to_ascii_lowercase();
            if lname.contains("anod")
                || (m.metallic > 0.85 && m.roughness >= 0.28 && m.roughness <= 0.42)
            {
                sm.procedural = 8; // bead-blasted anodized micro-grain
            } else if lname.contains("brush") {
                sm.anisotropy = 0.45;
            }
            if m.transmission > 0.5
                && (lname.contains("lens") || lname.contains("optic") || lname.contains("coat"))
            {
                sm.film_nm = 260.0; // subtle anti-reflective optical coating
            }
            sm
        })
        .collect();

    // First pass: transform all vertices and compute exact world bounds so we can ground the
    // product flush at Y = 0 (analytic shadow-catcher plane) and tightly fit the camera.
    let mut raw_objects: Vec<(Vec<Vec3>, Vec<Vec3>, Vec<[u32; 3]>, usize)> =
        Vec::with_capacity(built.parts.len());
    let mut bb_min = V3::splat(f64::INFINITY);
    let mut bb_max = V3::splat(f64::NEG_INFINITY);

    for part in &built.parts {
        let gm = &built.meshes[part.mesh_idx];
        let baked = &gm.baked;
        let tf = part.transform;
        let mut positions = Vec::with_capacity(baked.positions.len());
        let mut normals = Vec::with_capacity(baked.normals.len());
        let neg_scale = (tf.scale.x * tf.scale.y * tf.scale.z) < 0.0;
        let inv_sx = if tf.scale.x.abs() > 1e-12 {
            1.0 / tf.scale.x
        } else {
            1.0
        };
        let inv_sy = if tf.scale.y.abs() > 1e-12 {
            1.0 / tf.scale.y
        } else {
            1.0
        };
        let inv_sz = if tf.scale.z.abs() > 1e-12 {
            1.0 / tf.scale.z
        } else {
            1.0
        };

        for &p in &baked.positions {
            let wp = tf.apply(V3::new(p[0] as f64, p[1] as f64, p[2] as f64)) * to_mm;
            bb_min = bb_min.min(wp);
            bb_max = bb_max.max(wp);
            positions.push(v3(wp.x as f32, wp.y as f32, wp.z as f32));
        }
        // Inverse-transpose normal transform: rot * (n / scale)
        for &n in &baked.normals {
            let scaled = V3::new(
                n[0] as f64 * inv_sx,
                n[1] as f64 * inv_sy,
                n[2] as f64 * inv_sz,
            );
            let wn = tf.rot.rotate(scaled).normalize_or_zero();
            normals.push(v3(wn.x as f32, wn.y as f32, wn.z as f32));
        }
        let mut indices = Vec::with_capacity(baked.indices.len() / 3);
        for tri in baked.indices.chunks_exact(3) {
            if neg_scale {
                indices.push([tri[0], tri[2], tri[1]]);
            } else {
                indices.push([tri[0], tri[1], tri[2]]);
            }
        }
        raw_objects.push((positions, normals, indices, part.material_idx));
    }

    // Shift geometry so it sits centered in XZ at (0, 0) and grounded flush at Y = 0
    // (the analytic shadow-catcher plane in pm-studio).
    let cx = ((bb_min.x + bb_max.x) * 0.5) as f32;
    let cz = ((bb_min.z + bb_max.z) * 0.5) as f32;
    let fy = bb_min.y as f32;
    let shift = v3(cx, fy, cz);

    let mut objects = Vec::with_capacity(raw_objects.len());
    for (mut positions, normals, indices, material) in raw_objects {
        for p in &mut positions {
            *p = *p - shift;
        }
        let uvs = vec![[0.0f32, 0.0]; positions.len()];
        objects.push(Object {
            mesh: StudioMesh {
                positions,
                normals,
                uvs,
                indices,
                colors: Vec::new(),
                triangle_materials: Vec::new(),
            },
            material,
        });
    }

    let ext = bb_max - bb_min;
    let radius = (ext.len() * 0.5).max(30.0) as f32;
    if !args.iter().any(|a| a == "--sharp-edges") {
        for obj in &mut objects {
            catch_light(&mut obj.mesh, radius as f64 * EDGE);
        }
    }
    let target = v3(0.0, (ext.y * 0.48) as f32, 0.0);

    // Exact projected bounding-vertex camera fitting so the product fills ~84% of the frame.
    let az = az_deg.to_radians();
    let el = el_deg.to_radians();
    let view_dir = v3(az.sin() * el.cos(), el.sin(), az.cos() * el.cos()).normalize();
    let fwd = -view_dir;
    let right = fwd.cross(Vec3::Y).normalize();
    let up = right.cross(fwd).normalize();

    let fov_y = 2.0 * (12.0f32 / focal_mm).atan();
    let tan_y = (fov_y * 0.5).tan();
    let tan_x = tan_y * (w as f32 / h as f32);

    // Project all vertices onto (right, up, view_dir) to find tight visual center + distance.
    let mut min_u = f32::INFINITY;
    let mut max_u = f32::NEG_INFINITY;
    let mut min_v = f32::INFINITY;
    let mut max_v = f32::NEG_INFINITY;
    for obj in &objects {
        for &p in &obj.mesh.positions {
            let d = p - target;
            let u = d.dot(right);
            let v = d.dot(up);
            min_u = min_u.min(u);
            max_u = max_u.max(u);
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
    }
    let center_shift = right * ((min_u + max_u) * 0.5) + up * ((min_v + max_v) * 0.5);
    let fitted_target = target + center_shift;

    let mut dist = radius * 1.5;
    for obj in &objects {
        for &p in &obj.mesh.positions {
            let d = p - fitted_target;
            let z_along_view = d.dot(view_dir); // positive toward camera
            let need_x = d.dot(right).abs() / (tan_x * fill_frac) + z_along_view;
            let need_y = d.dot(up).abs() / (tan_y * fill_frac) + z_along_view;
            dist = dist.max(need_x).max(need_y);
        }
    }
    let cam_pos = fitted_target + view_dir * dist;

    let lights = if catalog {
        // Keep the strongest reflections off the horizontal tray and liquid.
        // A tall key and narrow rim create different highlights on each bevel.
        let panel = |az, el, distance: f32, width: f32, height: f32, color| {
            Softbox::aimed(
                fitted_target,
                az_deg + az,
                el,
                radius * distance,
                radius * width,
                radius * height,
                color,
            )
        };
        vec![
            panel(-56., 40., 3.4, 2.4, 3.6, v3(4.0, 3.85, 3.62)),
            panel(82., 23., 3.5, 0.95, 3.8, v3(2.35, 2.60, 3.05)),
            panel(-133., 18., 3.1, 0.6, 3.0, v3(6.1, 6.3, 6.6)),
            panel(130., 64., 3.2, 2.8, 1.0, v3(3.4, 3.55, 3.7)),
            panel(18., 5., 2.8, 1.7, 2.8, v3(0.78, 0.76, 0.74)),
        ]
    } else {
        vec![
            // Key softbox: warm-white high 3/4 main light
            Softbox::aimed(
                fitted_target,
                -38.0,
                50.0,
                radius * 4.2,
                radius * 3.0,
                radius * 1.9,
                v3(6.2, 6.0, 5.7),
            ),
            // Vertical fill strip: crisp tall reflection gradient on cylindrical chrome/lens barrels
            Softbox::aimed(
                fitted_target,
                62.0,
                22.0,
                radius * 3.9,
                radius * 1.6,
                radius * 3.2,
                v3(2.8, 3.0, 3.3),
            ),
            rim_light(fitted_target, radius, az_deg, lighting == "hero"),
            // Overhead silk: smooth gradient across horizontal decks & crowns
            Softbox::aimed(
                fitted_target,
                0.0,
                88.0,
                radius * 5.5,
                radius * 7.5,
                radius * 7.5,
                v3(1.35, 1.38, 1.42),
            ),
            // Subtle front-grazing kicker: keeps dark matte/rubber/knurled surfaces legible
            Softbox::aimed(
                fitted_target,
                az_deg - 24.0,
                14.0,
                radius * 4.4,
                radius * 2.2,
                radius * 1.6,
                v3(1.15, 1.18, 1.25),
            ),
        ]
    };

    let mut camera = Camera::lens(cam_pos, fitted_target, focal_mm, 0.0);
    let orbit_frames: u32 = arg(&args, "--orbit-frames")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if args.iter().any(|a| a == "--detail") {
        if orbit_frames > 0 {
            return Err("--detail requires a still view".into());
        }
        camera = detail_camera(
            camera,
            w as f32 / h as f32,
            &arg(&args, "--detail").ok_or("missing detail frame")?,
        )?;
    }

    let scene = Scene {
        meters_per_unit: 0.001,
        world: Default::default(),
        instances: Vec::new(),
        scatters: Vec::new(),
        terrains: Vec::new(),
        displacements: Vec::new(),
        objects,
        materials,
        lights,
        camera,
        backdrop: if catalog {
            v3(0.74, 0.75, 0.77)
        } else {
            v3(0.92, 0.93, 0.95)
        },
        environment: if catalog {
            (v3(0.045, 0.05, 0.062), v3(0.14, 0.15, 0.17))
        } else {
            (v3(0.014, 0.015, 0.017), v3(0.036, 0.039, 0.044))
        },
        exposure,
        shadow_catcher: true, // Analytic grounded shadow catcher — keeps photon_bounds() 100% tight!
        extra_lights: Vec::new(),
        layers: None,
    };

    let t_gpu = Instant::now();
    let mut r = Renderer::new(w, h).expect("Metal GPU renderer");
    let init_ms = t_gpu.elapsed().as_secs_f64() * 1000.0;

    let t_prep = Instant::now();
    let prepared = if r.has_hardware_rt() {
        scene.prepare_for_rt()
    } else {
        scene.prepare()
    };
    let prep_ms = t_prep.elapsed().as_secs_f64() * 1000.0;

    // Mode 3 needs the native OIDN resolve. Select the final trace before
    // warm-up too, so its accumulation buffers are never read as mode 3.
    #[cfg(all(feature = "oidn", target_os = "macos"))]
    let use_instant = requested_instant && use_oidn && r.has_zero_copy_oidn();
    #[cfg(not(all(feature = "oidn", target_os = "macos")))]
    let use_instant = false;
    if preview {
        if !use_instant {
            return Err("--preview requires a build with oidn and a Metal OIDN device".into());
        }
        r.refine = false;
    }
    if requested_instant && !use_instant {
        eprintln!("Instant requires Metal OIDN. Using the full path trace.");
    }
    r.instant_cycles = use_instant;
    r.live = !requested_instant && args.iter().any(|a| a == "--live");
    r.set_scene(&scene, &prepared);
    if args.iter().any(|a| a == "--no-caustics") {
        r.caustics_enabled = false;
    }
    if !args.iter().any(|a| a == "--progressive-caustics") {
        r.set_precomputed_caustics(true);
        r.set_photon_budget(budget);
    }

    #[cfg(feature = "oidn")]
    let oidn_den = if use_oidn && !use_instant {
        Some(pm_studio::oidn::Denoiser::new().expect("Open Image Denoise"))
    } else {
        None
    };

    let mut render = |r: &mut Renderer, samples: u32| -> Result<(Vec<u8>, f64, f64), String> {
        #[cfg(all(feature = "oidn", target_os = "macos"))]
        if use_instant {
            let quality = if preview || orbit_frames > 1 {
                pm_studio::oidn::Quality::Balanced
            } else {
                pm_studio::oidn::Quality::High
            };
            if let Some(early) = early.take() {
                let mut early = Some(early);
                let done = r.render_product_still(samples, bounces, || {
                    let ready = early.take().unwrap().join();
                    Ok(ready.map_err(|_| "denoiser thread stopped")??.0)
                });
                match done {
                    Some(Ok((pixels, ms))) => return Ok((pixels, ms, 0.0)),
                    Some(Err(e)) => eprintln!("Studio's early denoiser failed, starting again: {e}"),
                    // Not a frame for it. Let the thread end before it is dropped.
                    None => drop(early.map(|t| t.join())),
                }
            }
            let (pixels, ms) = r.render_instant_cycles(samples, bounces, quality)?;
            return Ok((pixels, ms, 0.0));
        }
        #[cfg(feature = "oidn")]
        if let Some(den) = &oidn_den {
            let trace_ms = r.trace_for_denoising(samples, bounces, true, 64, den);
            let t = Instant::now();
            // Studio's interactive fallback keeps the noisy frame on failure.
            // The CLI must not write that frame and report a denoised result.
            let failure = std::cell::RefCell::new(None);
            let (pixels, _) = r.finish_with_layers(&|color, shade, albedo, normal| {
                let result = den.run_layers_interruptible(
                    &mut [color, shade],
                    albedo,
                    normal,
                    4,
                    w as usize,
                    h as usize,
                    None,
                );
                if let Err(error) = &result {
                    failure.replace(Some(error.clone()));
                }
                result
            });
            if let Some(error) = failure.into_inner() {
                return Err(error);
            }
            return Ok((pixels, trace_ms, t.elapsed().as_secs_f64() * 1000.0));
        }
        let trace_ms = r.trace(samples, bounces, true, 64);
        let (pixels, post_ms) = r.finish(denoise);
        Ok((pixels, trace_ms, post_ms))
    };

    if args.iter().any(|a| a == "--warm") {
        // The budget selects the guided shader. Warm the same variant
        // as the measured frame so compilation stays out of traceMs.
        render(&mut r, spp)?;
    }
    let frames = orbit_frames.max(1);
    let mut cam_scene = scene;
    let (mut trace_ms, mut post_ms, mut px) = (0.0, 0.0, Vec::new());
    for f in 0..frames {
        if orbit_frames > 0 {
            let az_f = (az_deg + f as f32 * (360.0 / frames as f32)).to_radians();
            let direction = v3(az_f.sin() * el.cos(), el.sin(), az_f.cos() * el.cos());
            cam_scene.camera = Camera::lens(
                fitted_target + direction * dist,
                fitted_target,
                focal_mm,
                0.0,
            );
            r.set_camera(&cam_scene);
        }
        let (pixels, trace, post) = render(&mut r, spp)?;
        trace_ms += trace;
        post_ms += post;
        px = pixels;
    }
    trace_ms /= frames as f64;
    post_ms /= frames as f64;

    write_png(&out, w, h, &px).expect("write PNG");
    let total_ms = t_total.elapsed().as_secs_f64() * 1000.0;

    println!(
        "{{\"adapter\":\"{}\",\"hwRt\":{},\"oidn\":{},\"instant\":{},\"preview\":{},\"size\":[{},{}],\"spp\":{},\"tris\":{},\"buildMs\":{:.2},\"prepMs\":{:.2},\"gpuInitMs\":{:.2},\"traceMs\":{:.2},\"postMs\":{:.2},\"renderMs\":{:.2},\"totalMs\":{:.2}}}",
        r.adapter,
        r.has_hardware_rt(),
        use_oidn,
        use_instant,
        preview,
        w,
        h,
        spp,
        built.total_triangles,
        build_ms,
        prep_ms,
        init_ms,
        trace_ms,
        post_ms,
        prep_ms + trace_ms + post_ms,
        total_ms
    );
    Ok(())
}

/// How wide the highlight along a sharp edge is, against the model's radius.
const EDGE: f64 = 0.006;

fn catch_light(mesh: &mut StudioMesh, width: f64) {
    let wide = |list: &[Vec3]| -> Vec<V3> {
        list.iter()
            .map(|v| V3::new(v.x as f64, v.y as f64, v.z as f64))
            .collect()
    };
    let slim = |list: Vec<V3>| -> Vec<Vec3> {
        list.iter()
            .map(|v| v3(v.x as f32, v.y as f32, v.z as f32))
            .collect()
    };
    let positions = wide(&mesh.positions);
    // A thin part keeps most of its faces flat.
    let (low, high) = positions.iter().fold(
        (V3::splat(f64::INFINITY), V3::splat(f64::NEG_INFINITY)),
        |(l, h), &p| (l.min(p), h.max(p)),
    );
    let size = high - low;
    let width = width.min(size.x.min(size.y).min(size.z) * 0.1);
    if width <= 0.0 {
        return;
    }
    let soft =
        pm_modeling::round::soften_edges(&positions, &wide(&mesh.normals), &mesh.indices, width);
    mesh.uvs = vec![[0.0; 2]; soft.positions.len()];
    mesh.positions = slim(soft.positions);
    mesh.normals = slim(soft.normals);
    mesh.indices = soft.triangles;
}

/// A denoiser on its way from the thread that prepared it.
#[cfg(all(feature = "oidn", target_os = "macos"))]
struct Ready(pm_studio::oidn::Denoiser);

// SAFETY: OIDN and Metal objects may be used from any one thread at a time, and
// only the thread that receives the denoiser uses it from then on.
#[cfg(all(feature = "oidn", target_os = "macos"))]
unsafe impl Send for Ready {}

/// Make a denoiser that has already filtered one frame. The first frame takes
/// ten times as long as the next, because the network is compiled for it.
#[cfg(all(feature = "oidn", target_os = "macos"))]
fn ready_denoiser(w: u32, h: u32) -> Result<Ready, String> {
    let denoiser = pm_studio::oidn::Denoiser::new()?;
    // A flat frame would be passed through without running the network.
    let guide: Vec<f32> = (0..w as usize * h as usize * 4).map(|i| (i % 7) as f32 * 0.1).collect();
    let mut color = guide.clone();
    denoiser.run_layers_interruptible(&mut [&mut color], &guide, &guide, 4, w as usize, h as usize, None)?;
    Ok(Ready(denoiser))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rim_clears_the_mirror_direction_of_a_flat_deck() {
        let reflected = |az: f32, hero| {
            let light = rim_light(Vec3::ZERO, 1., az, hero);
            let (a, e) = (az.to_radians(), 21f32.to_radians());
            let ray = v3(-a.sin() * e.cos(), e.sin(), -a.cos() * e.cos());
            let normal = light.center.normalize();
            let distance = normal.dot(light.center) / normal.dot(ray);
            let delta = ray * distance - light.center;
            distance > 0.
                && [light.u, light.v]
                    .into_iter()
                    .all(|axis| delta.dot(axis).abs() <= axis.dot(axis))
        };
        assert!(reflected(-34., true));
        for az in [-180., -34., 0., 90., 150.] {
            assert!(!reflected(az, false));
        }
    }

    #[test]
    fn detail_preserves_viewpoint_and_aims_at_the_requested_point() {
        let camera = Camera::lens(v3(0., 0., 10.), Vec3::ZERO, 60., 0.);
        let view = detail_camera(camera, 2., "0.75,0.75,4").unwrap();
        assert_eq!(view.position, camera.position);
        assert!((view.target - v3(2., -1., 0.)).length() < 1e-5);
        assert_eq!(view.focal_mm, 240.);
        for invalid in ["0,0", "-1,0,1", "0,0,NaN", "0,1,0", "0,0,1,1"] {
            assert!(detail_camera(camera, 1., invalid).is_err());
        }
    }

    #[test]
    fn preview_requires_an_explicit_request() {
        for args in [
            vec![],
            vec!["--instant".into()],
            vec!["--orbit-frames".into(), "30".into()],
        ] {
            let o = render_options(&args).unwrap();
            assert!(!o.preview);
            assert_eq!(o.samples, 48);
            assert!(matches!(o.budget, PhotonBudget::Complete));
        }
        let o = render_options(&["--preview".into()]).unwrap();
        assert!(o.preview);
        assert_eq!(o.samples, 2);
        assert!(matches!(o.budget, PhotonBudget::Preview));
        let o = render_options(&[
            "--preview".into(),
            "--spp".into(),
            "4".into(),
            "--photon-budget".into(),
            "complete".into(),
        ])
        .unwrap();
        assert_eq!(o.samples, 4);
        assert!(matches!(o.budget, PhotonBudget::Complete));
        assert!(render_options(&["--preview".into(), "--no-oidn".into()]).is_err());
    }

    #[test]
    fn stills_use_the_complete_caustic_map_unless_explicitly_reduced() {
        assert!(matches!(photon_budget(None), Ok(PhotonBudget::Complete)));
        assert!(matches!(
            photon_budget(Some("complete")),
            Ok(PhotonBudget::Complete)
        ));
        assert!(matches!(
            photon_budget(Some("preview")),
            Ok(PhotonBudget::Preview)
        ));
        assert!(matches!(
            photon_budget(Some("lean")),
            Ok(PhotonBudget::Lean)
        ));
        assert!(photon_budget(Some("typo")).is_err());
    }
}
