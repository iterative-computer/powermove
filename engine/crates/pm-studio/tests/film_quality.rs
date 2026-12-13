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
