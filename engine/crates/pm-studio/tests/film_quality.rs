//! Linear HDR footprint and selective convergence on real GPU paths.
use pm_studio::{
    environment::{AdaptiveSampling, World},
    film::PixelFilter,
    gpu::Renderer,
    math::{Vec3, v3},
    mesh::Mesh,
    scene::{Camera, Material, Object, Scene},
};
fn edge() -> Scene {
    let mesh = Mesh {
        positions: vec![
            v3(-10., -10., 0.),
            v3(0.025, -10., 0.),
            v3(0.025, 10., 0.),
            v3(-10., 10., 0.),
        ],
        normals: vec![v3(0., 0., 1.); 4],
        uvs: vec![[0., 0.]; 4],
        indices: vec![[0, 1, 2], [0, 2, 3]],
        ..Default::default()
    };
    Scene {
        meters_per_unit: 1.,
        world: World::default(),
        objects: vec![Object { mesh, material: 0 }],
        materials: vec![Material {
            emission: Vec3::splat(4.),
            specular: 0.,
            ..Material::dielectric(Vec3::ZERO, 0.7)
        }],
        camera: Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 50., 0.),
        lights: vec![],
        extra_lights: vec![],
        backdrop: Vec3::ZERO,
        environment: (Vec3::ZERO, Vec3::ZERO),
        exposure: 1.,
        shadow_catcher: false,
        layers: None,
        instances: vec![],
        scatters: vec![],
        terrains: vec![],
        displacements: vec![],
    }
}
#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn replacing_or_removing_a_screen_discards_previous_frame_color() {
    let mut r = Renderer::new(128, 72).unwrap();
    if !r.has_hardware_rt() || !r.metalfx_enabled {
        return;
    }
    r.synchronous_metalfx_init = true;
    let mut scene = edge();
    scene.materials[0].screen = true;
    r.set_scene(&scene, &scene.prepare());
    r.set_void(None);
    r.set_screen(&[0, 255, 0, 255], 1, 1);
    let render = |r: &mut Renderer, history: bool| {
        let (image, _) = r.render_instant_metalfx(256, 144, 2, 2, 1, false).unwrap();
        assert_eq!(r.timings.metalfx_history_available, history);
        let i = (72 * 256 + 64) * 4;
        [image[i], image[i + 1], image[i + 2]]
    };
    assert!(render(&mut r, false)[1] > 200);
    assert!(render(&mut r, true)[1] > 200);
    r.set_screen(&[0, 0, 255, 255], 1, 1);
    assert!(render(&mut r, false)[2] > 200);
    assert!(render(&mut r, true)[2] > 200);
    r.set_maps(&[], 1, 1, 0);
    assert!(render(&mut r, false).into_iter().all(|v| v < 5));
}

#[test]
fn blackman_harris_reconstructs_hdr_coverage_before_tone_mapping() {
    let scene = edge();
    let (w, h) = (64, 32);
    let mut r = Renderer::new(w, h).unwrap();
    for hardware in [false, true] {
        r.hardware_rt = hardware;
        r.set_scene(&scene, &scene.prepare());
        r.set_void(None);
        let mut spread = vec![];
        for filter in [PixelFilter::Box, PixelFilter::default()] {
            r.set_pixel_filter(filter).unwrap();
            r.trace(256, 1, true, 0);
            let pixels = r.linear_beauty();
            assert!(pixels.iter().all(|p| p.is_finite()));
            assert!(pixels.chunks_exact(4).any(|p| p[0] > 3.99));
            assert!(
                pixels
                    .chunks_exact(4)
                    .all(|p| (p[0] - 4. * p[3]).abs() < 0.0001),
                "HDR/coverage must share the linear estimator"
            );
            let columns: Vec<_> = (0..w as usize)
                .map(|x| {
                    (0..h as usize)
                        .map(|y| pixels[(y * w as usize + x) * 4 + 3])
                        .sum::<f32>()
                        / h as f32
                })
                .collect();
            spread.push(
                columns
                    .iter()
                    .filter(|a| **a > 0.001 && **a < 0.999)
                    .count(),
            );
        }
        assert!(
            spread[1] > spread[0],
            "Blackman-Harris footprint, hardware={hardware}: {spread:?}"
        );
    }
}
#[test]
fn progressive_short_batches_preserve_the_film_footprint() {
    let scene = edge();
    let mut renderer = Renderer::new(64, 32).unwrap();
    for hardware in [false, true] {
        renderer.hardware_rt = hardware;
        renderer.set_scene(&scene, &scene.prepare());
        renderer.set_void(None);
        renderer.trace(8, 1, true, 0);
        let reference = renderer.linear_beauty();
        assert!(reference.chunks_exact(4).any(|p| p[3] > 0. && p[3] < 1.));
        // The first batch can end early under a frame budget. Resuming
        // must pick up the next film sample without skipping or repeating.
        renderer.trace(3, 1, true, 0);
        renderer.trace(4, 1, false, 0);
        renderer.trace(1, 1, false, 0);
        let split = renderer.linear_beauty();
        assert!(reference == split, "coverage changed, hardware={hardware}");
    }
}
#[test]
#[cfg(not(all(feature = "oidn", target_os = "macos")))]
fn builds_without_metal_denoising_keep_the_floor_in_the_camera_pass() {
    let mut scene = edge();
    scene.shadow_catcher = true;
    scene.backdrop = Vec3::splat(0.5);
    scene.environment = (Vec3::splat(1.), Vec3::splat(1.));
    scene.camera = Camera::lens(v3(0., 4., 0.), Vec3::ZERO, 48., 32.);
    // Keep the acceleration structure live, with no object in view.
    for p in &mut scene.objects[0].mesh.positions {
        p.x -= 30.;
    }
    let mut renderer = Renderer::new(64, 32).unwrap();
    renderer.instant_cycles = true;
    renderer.set_scene(&scene, &scene.prepare());
    renderer.trace(1, 2, true, 64);
    let pixels = renderer.linear_beauty();
    assert!(pixels.chunks_exact(4).all(|p| p[0] > 0.1 && p[0] < 0.4));
}

#[test]
fn adaptive_edges_receive_extra_samples_while_flat_pixels_converge() {
    let scene = edge();
    let (w, h) = (64, 32);
    let mut r = Renderer::new(w, h).unwrap();
    r.set_scene(&scene, &scene.prepare());
    r.set_void(None);
    r.set_adaptive_sampling_with_floor(
        AdaptiveSampling {
            enabled: true,
            min_samples: 16,
            relative_error: 0.1,
            absolute_error: 0.001,
        },
        true,
    );
    r.trace(256, 1, true, 0);
    let counts = r.sample_counts();
    let flat: Vec<_> = (4..h - 4).map(|y| counts[(y * w + 8) as usize]).collect();
    let edges: Vec<_> = (4..h - 4)
        .flat_map(|y| (30..35).map(move |x| (y * w + x) as usize))
        .map(|i| counts[i])
        .collect();
    assert!(
        flat.iter().all(|n| *n == 16.),
        "flat emitter should stop at its floor: {flat:?}"
    );
    assert!(
        edges.iter().any(|n| *n >= 64.),
        "coverage/detail edges need at least four times the floor: {edges:?}"
    );
    assert!(counts.iter().all(|n| *n <= 256.));
    // Changing the reconstruction kernel also invalidates an accumulation even
    // if the caller continues refinement without explicitly requesting reset.
    r.set_pixel_filter(PixelFilter::Box).unwrap();
    r.trace(4, 1, false, 0);
    assert!(r.sample_counts().iter().all(|n| *n == 4.));
}

#[test]
fn orthographic_focal_plane_keeps_its_scale_with_an_open_iris() {
    let mut scene = edge();
    scene.meters_per_unit = 0.1;
    let (w, h) = (96, 48);
    let mut renderer = Renderer::new(w, h).unwrap();
    for hardware in [false, true] {
        renderer.hardware_rt = hardware;
        scene.camera.f_stop = 0.;
        renderer.set_scene(&scene, &scene.prepare());
        renderer.set_projection(true);
        renderer.set_void(None);
        renderer.trace(32, 1, true, 0);
        let pinhole = renderer.linear_beauty();
        scene.camera.f_stop = 1.4;
        renderer.set_camera(&scene);
        renderer.set_projection(true);
        renderer.set_void(None);
        renderer.trace(32, 1, true, 0);
        let lens = renderer.linear_beauty();
        // Both projections intersect the in-focus plane at the same subpixel.
        let displacement = pinhole
            .chunks_exact(4)
            .zip(lens.chunks_exact(4))
            .map(|(a, b)| (a[3] - b[3]).abs())
            .sum::<f32>()
            / h as f32;
        assert!(
            displacement < 0.01,
            "in-focus shift {displacement} px, hardware={hardware}"
        );
    }
}

#[test]
fn defocused_edge_matches_circular_and_blade_aperture_areas() {
    // At half the focus distance a straight edge cuts a circular segment
    // from the entrance pupil. Integrate the segment over a box pixel.
    let mut scene = edge();
    scene.camera.focus = Some(v3(0., 0., -5.));
    scene.meters_per_unit = 0.01;
    scene.camera.f_stop = 2.;
    let (w, h) = (96, 64);
    let mut renderer = Renderer::new(w, h).unwrap();
    renderer.set_scene(&scene, &scene.prepare());
    renderer.set_void(None);
    renderer.set_pixel_filter(PixelFilter::Box).unwrap();
    let pitch = 10. * (0.5 * scene.camera.fov.to_radians()).tan() / h as f32;
    let radius = 0.5 * scene.camera.aperture_radius(scene.meters_per_unit);
    for (blades, rounding) in [(0., 0.), (3., 0.), (3., 0.35), (6., 0.5)] {
        renderer.set_iris([blades, 0., rounding, 1.]);
        // For curved blades, independently integrate radial sectors with
        // a midpoint rule. No sampling or lens mapping from the shader.
        let mut sectors = Vec::new();
        if rounding > 0. {
            let half = std::f32::consts::PI / blades;
            for i in 0..1024 {
                let a = (i as f32 + 0.5) * std::f32::consts::TAU / 1024.;
                let theta = a % (2. * half) - half;
                let r = rounding + (1. - rounding) * half.cos() / theta.cos();
                sectors.push((a.cos(), r * r));
            }
        }
        let area: f32 = sectors.iter().map(|&(_, r2)| r2).sum();
        let expected: Vec<_> = (0..w)
            .map(|x| {
                (0..128)
                    .map(|i| {
                        let px = x as f32 + (i as f32 + 0.5) / 128. - 0.5 * w as f32;
                        let t = ((0.025 - pitch * px) / radius).clamp(-1., 1.);
                        if rounding > 0. {
                            if t.abs() >= 1. {
                                return if t > 0. { 1. } else { 0. };
                            }
                            sectors
                                .iter()
                                .map(|&(dx, r2)| {
                                    let cut = (t / dx).max(0.).powi(2).min(r2);
                                    if dx > 0. { cut } else { r2 - cut }
                                })
                                .sum::<f32>()
                                / area
                        } else if blades == 3. {
                            // The triangle points right. Its area to the right
                            // of a cut is a similar triangle with height 1-t.
                            1. - ((1. - t.max(-0.5)) / 1.5).powi(2)
                        } else {
                            0.5 + (t.asin() + t * (1. - t * t).sqrt()) / std::f32::consts::PI
                        }
                    })
                    .sum::<f32>()
                    / 128.
            })
            .collect();
        renderer.trace(32, 1, true, 0);
        let beauty = renderer.linear_beauty();
        let mut count = 0;
        let mut squared_error = 0.;
        for (pixel, &target) in beauty.chunks_exact(4).zip(expected.iter().cycle()) {
            if (0.01..0.99).contains(&target) {
                count += 1;
                squared_error += (pixel[3] - target).powi(2);
            }
        }
        let rms = (squared_error / count as f32).sqrt();
        eprintln!("32-ray edge RMS {rms}, blades={blades}, rounding={rounding}");
        assert!(
            count > 1000 && rms < 0.045,
            "edge RMS {rms}, blades={blades}"
        );
        renderer.trace(3, 1, true, 0);
        renderer.trace(29, 1, false, 0);
        assert!(renderer.linear_beauty() == beauty, "split lens sequence");
    }
}

/// Exercise the adaptive, host-guided denoiser path used by the dispersive
/// corpus. Full alpha alone cannot distinguish a lost beauty layer from a
/// valid render. Check each handoff before another GPU read can synchronize it.
#[cfg(feature = "oidn")]
#[test]
fn adaptive_glass_retains_radiance_through_resolve_and_denoising() {
    use pm_studio::{oidn::Denoiser, scene, strategy::Features};

    let (w, h) = (384, 216);
    let mut scene = scene::preset("glass", "starlight", 0.)
        .unwrap()
        .expanded()
        .unwrap();
    scene.world.adaptive.enabled = false;
    let mut renderer = Renderer::new(w, h).unwrap();
    renderer.hardware_rt = true;
    renderer.live = false;
    let (screen, sw, sh) = scene::preset_screen("glass");
    renderer.set_screen(&screen, sw, sh);
    let prepared = if renderer.has_hardware_rt() {
        scene.prepare_for_rt()
    } else {
        scene.prepare()
    };
    let features = Features::inspect(&scene, &prepared);
    renderer.set_scene(&scene, &prepared);
    renderer.set_precomputed_caustics(renderer.caustics);
    renderer.set_time_seed(0);
    renderer.set_adaptive_sampling_with_floor(
        AdaptiveSampling {
            enabled: true,
            min_samples: features.floor(8, 64),
            relative_error: 0.08,
            absolute_error: 0.001,
        },
        true,
    );
    renderer.trace(64, 8, true, 64);
    let denoiser = Denoiser::new().unwrap();
    denoiser.set_half_resolution_guides(true);
    let check = |stage: &str, image: &[f32]| {
        assert!(
            image.iter().all(|x| x.is_finite()),
            "{stage}: invalid values"
        );
        let lit = image.chunks_exact(4).filter(|p| p[1] > 0.01).count();
        assert!(lit > (w * h / 2) as usize, "{stage}: only {lit} lit pixels");
    };
    let (pixels, _) = renderer.finish_with_layers(&|color, shade, albedo, normal| {
        check("resolved", color);
        denoiser
            .run(color, albedo, normal, 4, w as usize, h as usize)
            .expect("denoise glass radiance");
        check("denoised", color);
        denoiser
            .run(shade, albedo, normal, 4, w as usize, h as usize)
            .expect("denoise glass matte");
        Ok(())
    });
    let lit = pixels
        .chunks_exact(4)
        .filter(|p| p[1] > 20 && p[3] == 255)
        .count();
    assert!(
        lit > (w * h / 2) as usize,
        "packed: only {lit} lit opaque pixels"
    );
}

#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn moving_luminous_strokes_follow_the_film_profile() {
    check_moving_strokes(false, 0.029, 0.036);
}

#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn moving_strokes_stay_visible_in_a_polished_reflection() {
    check_moving_strokes(true, 0.075, 0.05);
}

#[cfg(all(feature = "oidn", target_os = "macos"))]
fn check_moving_strokes(reflected: bool, spatial_limit: f32, temporal_limit: f32) {
    use pm_studio::oidn::Quality;
    // A red emitter stays in the linear section of the tone curve. Integrate
    // the actual pixel filter over each moving stripe, including both tails.
    fn cdf(x: f32) -> f32 {
        let a = std::f32::consts::PI * (x / 1.5).clamp(-1., 1.);
        0.5 + (0.35875 * a
            + 0.48829 * a.sin()
            + 0.14128 * (2. * a).sin() / 2.
            + 0.01168 * (3. * a).sin() / 3.)
            / (std::f32::consts::TAU * 0.35875)
    }
    let mut r = Renderer::new(128, 64).unwrap();
    if !r.has_hardware_rt() || !r.has_zero_copy_oidn() {
        return;
    }
    r.hardware_rt = true;
    let mut s = edge();
    s.camera = Camera::lens(v3(0., 0., 10.), Vec3::ZERO, 24., 0.);
    // The reflected emitter sits one unit behind the pinhole. Its
    // virtual image is 10 + 11 units away, across the plane at z=0.
    let distance = if reflected { 21. } else { 10. };
    let pitch = distance / 64.;
    let mut backing = s.objects[0].clone();
    backing.material = 1;
    for (i, p) in backing.mesh.positions.iter_mut().enumerate() {
        p.x = if i == 1 || i == 2 { 12. } else { -12. };
        p.z = if reflected { 0. } else { -0.1 };
    }
    s.objects = vec![backing];
    s.materials[0].emission = v3(0.5, 0., 0.);
    let (scale, quality) = if reflected {
        s.materials.push(Material::metal(Vec3::splat(1.), 0.01));
        // A glass panel beside the mirror exercises the mixed-material
        // path, with the same twofold sampling scale used on export.
        let mut pane = s.objects[0].clone();
        pane.material = 2;
        for p in &mut pane.mesh.positions {
            p.x += 19.5;
            p.z = 1.;
        }
        s.objects.push(pane);
        s.materials.push(Material::glass(Vec3::splat(1.), 0.));
        (2, Quality::High)
    } else {
        s.materials.push(Material {
            emission: Vec3::ZERO,
            ..s.materials[0]
        });
        (1, Quality::Fast)
    };
    let fixed = s.objects.len();
    let mut previous: Vec<f32> = vec![];
    let (mut sq, mut delta, mut count) = (0., 0., 0);
    let widths = [0.21, 0.31, 0.43, 0.57, 0.74, 0.93];
    for frame in 0..16 {
        let mut errors = vec![];
        s.objects.truncate(fixed);
        for (i, width) in widths.iter().enumerate() {
            let x = (i as f32 - 2.5) * 12. + (frame as f32 + 0.27) / 16.;
            let mut stripe = s.objects[0].clone();
            stripe.material = 0;
            for (j, p) in stripe.mesh.positions.iter_mut().enumerate() {
                p.x = (x + if j == 1 || j == 2 { *width } else { 0. }) * pitch;
                p.z = if reflected { 11. } else { 0. };
            }
            s.objects.push(stripe);
        }
        r.set_scene(&s, &s.prepare());
        r.set_void(None);
        let (rgba, _) = r.render_instant_cycles(scale, 3, quality).unwrap();
        for (i, width) in widths.iter().enumerate() {
            let centre = 64 + (i as i32 * 12 - 30);
            for column in -1..=2 {
                let p = rgba[(128 * 32 + (centre + column) as usize) * 4] as f32 / 255.;
                let measured = if p <= 0.04045 {
                    p / 12.92
                } else {
                    ((p + 0.055) / 1.055).powf(2.4)
                };
                let left = (frame as f32 + 0.27) / 16. - column as f32 - 0.5;
                let err = measured * 2. - (cdf(left + width) - cdf(left));
                sq += err * err;
                if frame > 0 {
                    delta += (err - previous[errors.len()]).powi(2);
                }
                errors.push(err);
                count += 1;
            }
        }
        previous = errors;
    }
    let rms = (sq / count as f32).sqrt();
    let temporal = (delta / (count - 24) as f32).sqrt();
    eprintln!("Moving strokes reflected={reflected} RMS {rms}, temporal {temporal}");
    assert!(rms < spatial_limit && temporal < temporal_limit);
}

#[test]
fn adaptive_motion_lens_preserves_metal_edge_coverage() {
    // A vertical half-plane through the axis covers half the pupil on
    // average. Its projected area must be independent of the material.
    let mut scene = edge();
    scene.objects[0].mesh.positions[1].x = 0.;
    scene.objects[0].mesh.positions[2].x = 0.;
    scene.meters_per_unit = 0.1;
    scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 35., 2.);
    scene.camera.focus = Some(v3(0., 0., 4.));
    scene.materials[0] = Material::metal(Vec3::ZERO, 0.25);
    let (w, h) = (192u32, 128u32);
    let mut r = Renderer::new(w, h).unwrap();
    r.set_scene(&scene, &scene.prepare());
    r.set_void(None);
    r.instant_neural = true;
    let radius = scene.camera.aperture_radius(scene.meters_per_unit)
        * (1. - 1. / 5.) * h as f32 / (2. * (scene.camera.fov.to_radians() * 0.5).tan());
    for spp in [1, 2, 4] {
        let mut bias = 0.;
        let mut squared = 0.;
        let mut count = 0;
        // Integrate one full period of pixel jitter. Compare the raw alpha
        // to the circular segment at each individual film position.
        for frame in 1..=16u32 {
            r.trace(spp, 1, true, 64);
            let image = r.linear_beauty();
            let jitter = ((frame % 16 + 1).reverse_bits() as f32) / 4294967296.;
            for row in image.chunks_exact(w as usize * 4) {
                for x in 80..112 {
                    let t = ((w as f32 * 0.5 - x as f32 - jitter) / radius).clamp(-1., 1.);
                    let target = 0.5 + (t.asin() + t * (1. - t * t).sqrt()) / std::f32::consts::PI;
                    let error = row[4 * x + 3] - target;
                    bias += error;
                    squared += error * error;
                    count += 1;
                }
            }
        }
        let mean = bias / count as f32;
        let rms = (squared / count as f32).sqrt();
        assert!(mean.abs() < 0.01 && rms < 0.14, "spp={spp}, bias={mean}, rms={rms}");
    }
}

#[test]
fn projection_and_clipping_can_be_changed_independently() {
    let mut r = Renderer::new(64, 48).unwrap();
    let mut scene = edge();
    // The luminous panel is five units from the camera. Keep the probe
    // well inside its left side in both perspective and orthographic views.
    let check = |r: &mut Renderer, visible: bool| {
        r.trace(1, 1, true, 64);
        let pixel = (24 * 64 + 16) * 4;
        let a = r.linear_beauty()[pixel + 3];
        assert_eq!(a, if visible { 1. } else { 0. });
    };
    for catcher in [false, true] {
        scene.shadow_catcher = catcher;
        r.set_scene(&scene, &scene.prepare());
        r.set_void(None);
        r.set_clip_planes(Some(8.), Some(30.));
        check(&mut r, false);
        r.set_clip_planes(Some(4.), Some(30.));
        check(&mut r, true);
        r.set_clip_planes(Some(0.1), Some(3.));
        r.set_projection(true);
        check(&mut r, false);
        r.set_clip_planes(None, None);
        check(&mut r, true);
        assert_eq!(r.has_shadow_catcher(), catcher);
        r.set_clip_planes(Some(6.), Some(30.));
        r.set_projection(false);
        check(&mut r, false);
        r.set_clip_planes(Some(4.), Some(2.));
        check(&mut r, true);
        assert_eq!(r.has_shadow_catcher(), catcher);
    }
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn temporal_pinhole_keeps_visible_stroke_energy_and_respects_occlusion() {
    let Ok(mut r) = Renderer::new(128, 72) else {
        return;
    };
    if !r.has_hardware_rt() || !r.metalfx_enabled {
        return;
    }
    r.hardware_rt = true;
    r.synchronous_metalfx_init = true;
    r.resampled_gi = false;
    let mut s = edge();
    s.camera = Camera::lens(v3(0., 0., 10.), Vec3::ZERO, 24., 0.);
    let pitch = 10. / 72.;
    let quad = |x: f32, width: f32, height: f32, z: f32, material| {
        let mut o = edge().objects.remove(0);
        o.material = material;
        for (j, p) in o.mesh.positions.iter_mut().enumerate() {
            p.x = pitch * if j == 1 || j == 2 { x + width } else { x };
            p.y = pitch * height * p.y.signum();
            p.z = z;
        }
        o
    };
    let black = Material {
        emission: Vec3::ZERO,
        ..s.materials[0]
    };
    s.materials = vec![
        black,
        Material {
            emission: v3(0.5, 0., 0.),
            ..black
        },
        Material {
            emission: v3(0., 0., 0.5),
            ..black
        },
    ];
    // A diagonal stroke spans more than 81 bounding-box pixels. Its
    // horizontal coverage is 1/4 pixel per row, even as the camera moves.
    let diagonal = |x: f32, material| {
        let mut o = quad(x, 0.25, 6., 0., material);
        for p in &mut o.mesh.positions {
            p.x += 0.625 * p.y;
        }
        o
    };
    s.objects = vec![
        quad(-80., 160., 44., -0.1, 0),
        quad(-36., 0.25, 6., 0., 1),
        quad(-35.75, 0.25, 6., 0., 2),
        quad(-12., 0.25, 6., 0., 1),
        quad(12., 0.75, 6., 0., 2),
        diagonal(36., 1),
        diagonal(36.25, 2),
        diagonal(0., 1),
        quad(0., 0.5, 6., -0.05, 1),
        quad(-6., 12., 10., 0.5, 0),
    ];
    r.set_scene(&s, &s.prepare());
    // A quarter-pixel red line and a three-quarter-pixel blue line against
    // black. Integrate eight input rows, including the filter tails. The middle
    // lines must remain hidden. Adjacent vertical and diagonal strokes
    // share pixels for part of the move and must retain both colors.
    for rows in [8, 9, 12, 16] {
        let (width, height) = (16 * rows, 9 * rows);
        let scale = rows as f32 / 8.;
        for step in 0..12 {
            let dx = (step as f32 + 0.27) * pitch / 12.;
            s.camera.position.x = -dx;
            s.camera.target.x = -dx;
            r.set_camera(&s);
            let (pixels, _) = r
                .render_instant_metalfx(width, height, 2, 4, 2, step == 0)
                .unwrap();
            let energy = |x: u32, channel: usize| {
                let mut sum = 0.;
                for y in 4 * rows..5 * rows {
                    for column in (x - 4) * rows / 8..(x + 5) * rows / 8 {
                        let i = (y * width + column) as usize;
                        let p = pixels[4 * i + channel] as f32 / 255.;
                        sum += if p <= 0.04045 {
                            p / 12.92
                        } else {
                            ((p + 0.055) / 1.055).powf(2.4)
                        };
                    }
                }
                2. * sum / (scale * rows as f32)
            };
            for (x, c, expected) in [
                (28, 0, 0.25),
                (28, 2, 0.25),
                (52, 0, 0.25),
                (76, 2, 0.75),
                (100, 0, 0.25),
                (100, 2, 0.25),
                (64, 0, 0.),
                (52, 2, 0.),
            ] {
                let actual = energy(x, c);
                assert!(
                    (actual - expected).abs() < 0.015,
                    "scale {scale}, step {step}, x {x}, channel {c}: {actual} vs {expected}"
                );
            }
        }
    }
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn native_size_preview_retains_reflected_light_on_moving_print() {
    // Fine markings reflect light as well as emitting it. Check integrated
    // contrast across several widths, slopes and subpixel phases.
    let Ok(mut r) = Renderer::new(160, 96) else {
        return;
    };
    if !r.has_hardware_rt() || !r.metalfx_enabled {
        return;
    }
    r.hardware_rt = true;
    r.synchronous_metalfx_init = true;
    r.resampled_gi = false;
    let mut s = edge();
    s.camera = Camera::lens(v3(0., 0., 10.), Vec3::ZERO, 24., 0.);
    let pitch = 10. / 96.;
    let paper = Material {
        emission: Vec3::ZERO,
        base: Vec3::splat(0.21),
        ..s.materials[0]
    };
    let ink = Material {
        base: Vec3::splat(0.48),
        emission: Vec3::splat(0.08),
        ..paper
    };
    let marking = s.objects[0].clone();
    s.materials = vec![paper, ink];
    for point in &mut s.objects[0].mesh.positions {
        point.x = 10. * point.x.signum();
        point.z = -0.002;
    }
    let widths = [0.2, 0.39, 0.66, 0.91, 1.05, 1.46, 2.01];
    for (k, width) in widths.iter().enumerate() {
        let mut stripe = marking.clone();
        stripe.material = 1;
        for p in &mut stripe.mesh.positions {
            p.y = pitch * 5.5 * p.y.signum();
            p.x = pitch * ((k as f32 - 3.) * 18. + p.x.signum() * width * 0.5)
                + (k as f32 - 3.) * 0.06 * p.y;
        }
        s.objects.push(stripe);
    }
    r.set_scene(&s, &s.prepare());
    let mut total = 0.;
    for frame in 0..16 {
        s.camera.position.x = pitch * (0.298 - (frame as f32 - 7.5) * 0.135);
        s.camera.target.x = s.camera.position.x;
        r.set_camera(&s);
        r.set_ambient([0.32; 3]);
        let (rgba, _) = r
            .render_instant_metalfx(160, 96, 2, 4, 3, frame == 0)
            .unwrap();
        for k in 0..widths.len() {
            for y in 45..51 {
                for x in 20 + 18 * k..32 + 18 * k {
                    // Undo the neutral curve's shadow toe as well as its
                    // linear region. The paper alone is below the join.
                    let p = rgba[4 * (160 * y + x)] as f32 / 255.;
                    let y = ((p + 0.055) / 1.055).powf(2.4);
                    let light = if y < 0.04 { 0.4 * y.sqrt() } else { y + 0.04 };
                    total += (light - 0.21 * 0.32) / (0.08 + (0.48 - 0.21) * 0.32);
                }
            }
        }
    }
    let ratio = total / (96. * widths.iter().sum::<f32>());
    eprintln!("mean integrated coverage {ratio}");
    assert!(
        (ratio - 1.).abs() < 0.115,
        "mean integrated coverage {ratio}"
    );
}

/// A wide lens blurs the ground into the sky. The pixels it does that to show
/// sky where the lens has no width, and still need the denoiser.
#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn a_blurred_horizon_has_no_specks() {
    let (w, h) = (384, 216);
    for visible in [true, false] {
        let mut r = Renderer::new(w / 2, h / 2).unwrap();
        if !r.has_hardware_rt() || !r.metalfx_enabled {
            return;
        }
        r.synchronous_metalfx_init = true;
        let mut s = edge();
        // A visible sky, and a flat backdrop lit by the same one.
        s.backdrop = Vec3::splat(0.7);
        s.world.hdri = Some(pm_studio::environment::EnvironmentMap {
            width: 8,
            height: 4,
            visible,
            pixels: vec![Vec3::splat(0.7); 32],
            ..Default::default()
        });
        s.materials[0] = Material::dielectric(Vec3::splat(0.08), 0.9);
        s.objects[0].mesh.positions = vec![
            v3(-900., 0., 9.),
            v3(900., 0., 9.),
            v3(900., 0., -900.),
            v3(-900., 0., -900.),
        ];
        s.objects[0].mesh.normals = vec![v3(0., 1., 0.); 4];
        let mut render = |f_stop: f32, frames: u32| {
            let mut image = Vec::new();
            for frame in 0..frames {
                let x = frame as f32 * 0.02;
                s.camera = Camera::lens(v3(x, 1., 5.), v3(x, 1., 0.), 35., f_stop);
                s.camera.focus = Some(v3(x, 1., 3.));
                r.set_scene(&s, &s.prepare());
                r.set_void((!visible).then_some([0.7; 3]));
                image = r.render_instant_metalfx(w, h, 1, 4, 2, frame == 0).unwrap().0;
            }
            image
        };
        let sharp = render(0., 1);
        let image = render(0.7, 12);
        let sky = (4 * 60 * w) as usize;
        for (soft, sharp) in image[..sky].iter().zip(&sharp[..sky]) {
            assert!(soft.abs_diff(*sharp) <= 1, "the open sky keeps its color");
        }
        // Every row crosses the same mix of sky and ground.
        let rows: Vec<(f64, f64)> = (0..h)
            .map(|y| {
                let row = (0..w).map(|x| f64::from(image[4 * (y * w + x) as usize + 1]));
                let mean = row.clone().sum::<f64>() / f64::from(w);
                let spread = row.map(|v| (v - mean).powi(2)).sum::<f64>() / f64::from(w);
                (mean, spread.sqrt())
            })
            .collect();
        assert!(rows[60].0 - rows[150].0 > 40., "sky and ground differ");
        let above = rows[90..108].iter().map(|r| r.1).fold(0., f64::max);
        assert!(above < 5., "specks above the horizon {above}");
    }
}
