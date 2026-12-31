//! Focused radiometric reproductions found through the offline Cycles yardstick.
use pm_studio::{
    environment::{Volume, VolumeShape, World},
    gpu::Renderer,
    math::{Vec3, v3},
    mesh::Mesh,
    scene::{Camera, GpuLight, Material, Object, Scene, Softbox},
};
fn receiver() -> Scene {
    let mesh = Mesh {
        positions: vec![
            v3(-4., 0., -4.),
            v3(4., 0., -4.),
            v3(4., 0., 4.),
            v3(-4., 0., 4.),
        ],
        normals: vec![Vec3::Y; 4],
        uvs: vec![[0., 0.]; 4],
        indices: vec![[0, 2, 1], [0, 3, 2]],
            ..Default::default()
    };
    Scene {
        meters_per_unit: 1.,
        world: World::default(),
        objects: vec![Object { mesh, material: 0 }],
        materials: vec![Material {
            specular: 0.,
            ..Material::dielectric(Vec3::splat(0.7), 1.)
        }],
        lights: vec![],
        extra_lights: vec![GpuLight::sun(
            Vec3::Y,
            0.00465,
            Vec3::splat(1. / (std::f32::consts::PI * 0.00465f32.sin().powi(2))),
        )],
        camera: Camera::lens(v3(0., 0.5, 3.), Vec3::ZERO, 70., 0.),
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
fn softbox_backing_blocks_reflected_sky_without_emitting() {
    let mut scene = receiver();
    scene.extra_lights.clear();
    scene.environment = (Vec3::splat(1.), Vec3::splat(1.));
    scene.materials[0] = Material::metal(Vec3::splat(1.), 0.02);
    let eye = v3(0., 2., 2.);
    scene.camera = Camera::lens(eye, Vec3::ZERO, 70., 0.);
    let panel = Softbox::for_highlight(Vec3::ZERO, Vec3::Y, eye, 2., 3., 3., Vec3::splat(4.));
    let mut renderer = Renderer::new(16, 16).expect("GPU");
    for hardware in [false, true] {
        renderer.hardware_rt = hardware;
        let mut measure = |scene: &Scene| {
            renderer.set_scene(scene, &scene.prepare());
            renderer.trace(32, 2, true, 1000);
            renderer.linear_beauty()[(8 * 16 + 8) * 4]
        };
        scene.lights.clear();
        let sky = measure(&scene);
        scene.lights.push(panel);
        let front = measure(&scene);
        scene.lights[0].v = -panel.v;
        let back = measure(&scene);
        assert!(
            (sky - 1.).abs() < 0.05 && (front - 4.).abs() < 0.1 && back < 0.05,
            "hardware={hardware}, sky={sky}, panel front={front}, panel back={back}"
        );
    }
}

#[test]
fn zero_normals_and_degenerate_triangles_keep_healthy_pixels_lit() {
    let original=receiver();
    let mut broken=original.clone();
    broken.objects[0].mesh.normals.fill(Vec3::ZERO);
    broken.objects[0].mesh.indices.push([0,0,0]);
    broken.validate().unwrap();
    let mut renderer=Renderer::new(24,24).expect("GPU");
    for hardware in [false,true] {
        renderer.hardware_rt=hardware;
        renderer.set_scene(&original,&original.prepare());renderer.trace(8,2,true,1000);
        let expected=renderer.linear_beauty();
        renderer.set_scene(&broken,&broken.prepare());renderer.trace(8,2,true,1000);
        let actual=renderer.linear_beauty();
        assert!(actual.iter().all(|v|v.is_finite()));
        let difference=expected.iter().zip(&actual).map(|(a,b)|(a-b).abs()).sum::<f32>()/actual.len() as f32;
        assert!(difference<0.001,"zero normals changed healthy lighting by {difference} (hardware={hardware})");
    }
}
#[test]
fn analytic_fog_shadows_do_not_add_null_collision_noise() {
    let mut scene = receiver();
    scene.world.volumes.push(Volume {
        shape: VolumeShape::Box,
        center: v3(0., 1.5, 0.),
        size: v3(20., 0.5, 20.),
        density: 0.7,
        color: Vec3::ZERO,
        anisotropy: 0.,
    });
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    r.set_scene(&scene, &scene.prepare());
    r.trace(16, 2, true, 1000000);
    let p = r.linear_beauty();
    let expected = 0.7 / std::f32::consts::PI * (-0.7f32).exp();
    let values: Vec<_> = (8..16)
        .flat_map(|y| (8..16).map(move |x| (y * 24 + x) * 4))
        .map(|i| p[i])
        .collect();
    let mean = values.iter().sum::<f32>() / values.len() as f32;
    let rms =
        (values.iter().map(|v| (v - expected).powi(2)).sum::<f32>() / values.len() as f32).sqrt();
    eprintln!("absorbing slab: mean={mean}, expected={expected}, rms={rms}");
    assert!(
        (mean - expected).abs() < 0.005,
        "slab energy {mean} != {expected}"
    );
    assert!(
        rms < 0.003,
        "analytic shadow transmittance should be nearly noise-free, rms={rms}"
    );
}

#[test]
fn opaque_dielectric_reflections_follow_the_material_ior() {
    let mut scene = receiver();
    scene.objects[0].mesh = pm_studio::mesh::sphere(Vec3::ZERO, 1., 32, 64);
    scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 70., 0.);
    scene.extra_lights.clear();
    scene.world.hdri = Some(pm_studio::environment::EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(1.); 32],
        ..Default::default()
    });
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    for ior in [1., 1.5, 2.4] {
        scene.materials[0] = Material {
            ior,
            ..Material::dielectric(Vec3::ZERO, 0.03)
        };
        r.set_scene(&scene, &scene.prepare());
        r.trace(256, 2, true, 1000000);
        let p = r.linear_beauty();
        let actual = (10..14)
            .flat_map(|y| (10..14).map(move |x| (y * 24 + x) * 4))
            .map(|i| p[i])
            .sum::<f32>()
            / 16.;
        let expected = ((ior - 1.) / (ior + 1.)).powi(2);
        eprintln!("dielectric IOR {ior}: {actual}, F0={expected}");
        assert!(
            (actual - expected).abs() < 0.003,
            "IOR {ior}: {actual} != Fresnel {expected}"
        );
    }
}

#[test]
fn emission_is_attenuated_by_the_coat_it_passes_through() {
    let mut scene = receiver();
    scene.extra_lights.clear();
    scene.camera = Camera::lens(v3(0., 2., 5.), Vec3::ZERO, 120., 0.);
    scene.materials[0] = Material {
        coat: 1.,
        coat_roughness: 0.01,
        emission: Vec3::splat(1.),
        specular: 0.,
        ..Material::dielectric(Vec3::ZERO, 0.5)
    };
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    r.set_scene(&scene, &scene.prepare());
    r.trace(64, 4, true, 1000000);
    let p = r.linear_beauty();
    let actual = p[(12 * 24 + 12) * 4];
    let cosine = 2. / 29f32.sqrt();
    let transmitted = (1. - (1. - cosine * cosine) / 2.25).sqrt();
    let rs = (cosine - 1.5 * transmitted) / (cosine + 1.5 * transmitted);
    let rp = (1.5 * cosine - transmitted) / (1.5 * cosine + transmitted);
    let expected = 1. - 0.5 * (rs * rs + rp * rp);
    eprintln!("coated emission: {actual}, expected {expected}");
    assert!(
        (actual - expected).abs() < 0.015,
        "emission must lose the coat's reflected energy"
    );
}

#[test]
fn rough_white_metal_preserves_white_furnace_energy() {
    let mut scene = receiver();
    scene.extra_lights.clear();
    scene.objects[0].mesh = pm_studio::mesh::sphere(Vec3::ZERO, 1., 32, 64);
    scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 70., 0.);
    scene.world.hdri = Some(pm_studio::environment::EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(1.); 32],
        ..Default::default()
    });
    scene.materials[0] = Material::metal(Vec3::splat(1.), 1.);
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    r.set_scene(&scene, &scene.prepare());
    r.trace(1024, 4, true, 1000000);
    let p = r.linear_beauty();
    let actual = (8..16)
        .flat_map(|y| (8..16).map(move |x| (y * 24 + x) * 4))
        .map(|i| p[i])
        .sum::<f32>()
        / 64.;
    eprintln!("rough metal furnace: {actual}");
    assert!(
        (actual - 1.).abs() < 0.04,
        "lossless rough metal must preserve energy, got {actual}"
    );
}

#[test]
fn rough_white_dielectric_preserves_layer_energy() {
    let mut scene = receiver();
    scene.extra_lights.clear();
    scene.objects[0].mesh = pm_studio::mesh::sphere(Vec3::ZERO, 1., 32, 64);
    scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 70., 0.);
    scene.world.hdri = Some(pm_studio::environment::EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(1.); 32],
        ..Default::default()
    });
    scene.materials[0] = Material::dielectric(Vec3::splat(1.), 1.);
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    r.set_scene(&scene, &scene.prepare());
    r.trace(1024, 4, true, 1000000);
    let p = r.linear_beauty();
    let actual = (8..16)
        .flat_map(|y| (8..16).map(move |x| (y * 24 + x) * 4))
        .map(|i| p[i])
        .sum::<f32>()
        / 64.;
    eprintln!("rough dielectric furnace: {actual}");
    assert!(
        (actual - 1.).abs() < 0.035,
        "a white diffuse base must retain energy below its specular layer, got {actual}"
    );
}

#[test]
fn photon_irradiance_is_unchanged_by_an_index_matched_sheet() {
    let mut scene = receiver();
    // The camera stays below the transparent sheet. IOR=1 cannot focus, tint,
    // or reflect light: photon and direct estimators must give the same energy.
    let mut sheet = scene.objects[0].mesh.clone();
    for p in &mut sheet.positions {
        p.y = 1.;
    }
    scene.materials.push(Material {
        ior: 1.,
        ..Material::glass(Vec3::splat(1.), 0.)
    });
    scene.objects.push(Object {
        mesh: sheet,
        material: 1,
    });
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    for (height, slope) in [(0., 0.), (0.013, 0.), (0.032, 0.4), (-0.015, -0.7)] {
        let mut tilted = scene.clone();
        for object in &mut tilted.objects {
            for p in &mut object.mesh.positions {
                p.y += height + slope * p.x;
            }
            for n in &mut object.mesh.normals {
                *n = v3(-slope, 1., 0.).normalize();
            }
        }
        tilted.camera.position.y += height;
        tilted.camera.target.y += height;
        r.set_scene(&tilted, &tilted.prepare());
        r.trace(256, 4, true, 1000000);
        let pixels = r.linear_beauty();
        let actual = (8..16)
            .flat_map(|y| (8..16).map(move |x| (y * 24 + x) * 4))
            .map(|i| pixels[i])
            .sum::<f32>()
            / 64.;
        let expected = 0.7 / std::f32::consts::PI / (1f32 + slope * slope).sqrt();
        eprintln!(
            "index-matched photon sheet at {height}, slope {slope}: {actual}, target {expected}"
        );
        assert!(
            (actual / expected - 1.).abs() < 0.08,
            "photon surface energy: {actual} != {expected}"
        );
    }
}

#[test]
fn small_colored_light_rigs_keep_low_sample_direct_light_stable() {
    let mut scene = receiver();
    let unit = std::f32::consts::PI * 0.00465f32.sin().powi(2);
    scene.extra_lights = [v3(1., 0., 0.), v3(0., 2., 0.), v3(0., 0., 4.)]
        .into_iter()
        .map(|color| GpuLight::sun(Vec3::Y, 0.00465, color / unit))
        .collect();
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    r.set_scene(&scene, &scene.prepare());
    r.trace(4, 2, true, 1000000);
    let pixels = r.linear_beauty();
    for (channel, irradiance) in [1., 2., 4.].into_iter().enumerate() {
        let expected = 0.7 * irradiance / std::f32::consts::PI;
        let rms = ((8..16)
            .flat_map(|y| (8..16).map(move |x| (y * 24 + x) * 4 + channel))
            .map(|i| (pixels[i] - expected).powi(2))
            .sum::<f32>()
            / 64.)
            .sqrt();
        eprintln!("colored rig channel {channel}: rms {rms}");
        assert!(
            rms < 0.003,
            "each emitter must be sampled without light-selection noise: {rms}"
        );
    }
}

#[test]
fn light_tree_strata_cover_both_halves_of_an_equal_power_rig() {
    // Identical power, but only alternating leaves illuminate the receiver.
    // A balanced 16-leaf tree must subdivide the coordinate at every fork.
    let mut scene = receiver();
    let radius = 0.00465f32;
    let intensity = 1. / (8. * std::f32::consts::PI * radius.sin().powi(2));
    scene.extra_lights = (0..16)
        .map(|i| {
            let direction = if i % 2 == 0 { Vec3::Y } else { -Vec3::Y };
            GpuLight::sun(direction, radius, Vec3::splat(intensity))
        })
        .collect();
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.set_scene(&scene, &scene.prepare());
    let expected = 0.7 / std::f32::consts::PI;
    // Choosing emitters should work independently of adaptive convergence.
    for adaptive in [false, true] {
        r.set_adaptive_sampling_with_floor(
            pm_studio::environment::AdaptiveSampling {
                enabled: adaptive,
                min_samples: 16,
                ..Default::default()
            },
            adaptive,
        );
        r.trace(16, 2, true, 1000000);
        let pixels = r.linear_beauty();
        // Report the same center patch as the optional Cycles reference.
        // Keep the per-pixel check as opposite errors can cancel in a mean.
        let mut sum = 0.;
        let mut squared_error = 0.;
        for y in 8..16 {
            for x in 8..16 {
                let actual = pixels[(y * 24 + x) * 4];
                sum += actual;
                squared_error += (actual - expected).powi(2);
                assert!(
                    (actual - expected).abs() < 0.003,
                    "adaptive={adaptive}: {actual} vs {expected}"
                );
            }
        }
        let mean = sum / 64.;
        let relative_rms = (squared_error / 64.).sqrt() / expected;
        eprintln!("Studio 16 lights adaptive={adaptive} mean={mean:.7} expected={expected:.7} relative_rms={relative_rms:.7}");
        assert!(relative_rms < 0.01);
    }
}

#[test]
fn opposing_softboxes_keep_motion_light_stable() {
    // Each sibling pair has equal power and similar distance, but only one faces
    // the receiver. A selector blind to sidedness wastes half its draws.
    let mut s = receiver();
    s.extra_lights.clear();
    s.camera = Camera::lens(Vec3::Y * 0.25, Vec3::ZERO, 70., 0.);
    let distance = 50.;
    let area = 4. * 0.1 * 0.4 * (0.82 + 0.3 * 0.18 * 0.18);
    for i in 0..16 {
        s.lights.push(Softbox {
            center: v3((i as f32 - 7.5) * 0.25, distance, 0.),
            u: v3(0.1, 0., 0.),
            v: v3(0., 0., if i % 2 == 0 { 0.4 } else { -0.4 }),
            radiance: Vec3::splat(std::f32::consts::PI * distance * distance / (8. * area)),
        });
    }
    let mut r = Renderer::new(32, 32).expect("GPU");
    r.resampled_gi = false;
    r.set_scene(&s, &s.prepare());
    // Accumulate independent motion frames before denoising. Repeating
    // the same set of four paths every frame would freeze the noise.
    let mut sum = vec![0.; 32 * 32];
    for frame in 1..=16 {
        r.trace_instant_neural(4, 2, 1000000, true);
        for (value, p) in sum.iter_mut().zip(r.linear_beauty().chunks_exact(4)) {
            *value += p[0];
        }
        if frame == 1 || frame == 16 {
            let n = frame as f32;
            let mean = sum.iter().sum::<f32>() / (1024. * n);
            let rms = (sum.iter().map(|x| (x / n - 0.7).powi(2)).sum::<f32>() / 1024.).sqrt();
            let limit = if frame == 1 { 0.21 } else { 0.07 };
            eprintln!("{frame} frames of opposing panels, mean {mean}, RMS {rms}");
            assert!((mean - 0.7).abs() < 0.025 && rms < limit);
        }
    }
}

#[test]
fn an_export_weighs_many_lights_without_changing_how_bright_they_are() {
    // Exports weigh many points on the lamps and the sky and trace one of them.
    // The panels stand in front of the sky and over each other, so a direction
    // has several ways to be found, and each must keep only its own share.
    let mut s = receiver();
    let radius = 0.05f32;
    s.extra_lights = vec![
        GpuLight::sun(
            v3(-0.6, 0.6, 0.5),
            radius,
            Vec3::splat(0.6 / (std::f32::consts::PI * radius.sin().powi(2))),
        ),
        GpuLight::sphere(v3(1.5, 1.6, 2.), 0.15, v3(18., 12., 6.)),
    ];
    s.lights = vec![
        Softbox::aimed(Vec3::ZERO, 35., 40., 6., 3., 1.5, v3(4., 4., 5.)),
        Softbox::aimed(Vec3::ZERO, 40., 45., 8., 5., 5., v3(1., 0.8, 0.6)),
        Softbox::aimed(Vec3::ZERO, -70., 10., 5., 0.4, 3., Vec3::splat(9.)),
    ];
    s.objects.clear();
    s.materials = vec![
        Material::dielectric(Vec3::splat(0.6), 0.3),
        Material::metal(v3(0.9, 0.7, 0.5), 0.15),
        Material { anisotropy: 0.7, ..Material::metal(Vec3::splat(0.8), 0.35) },
        Material { coat: 1., coat_roughness: 0.05, ..Material::dielectric(v3(0.5, 0.1, 0.1), 0.7) },
        Material { sheen: 0.8, ..Material::dielectric(v3(0.2, 0.2, 0.5), 0.9) },
    ];
    for i in 0..s.materials.len() {
        let mesh = pm_studio::mesh::sphere(v3(i as f32 - 2., 0., 0.), 0.45, 48, 96);
        s.objects.push(Object { mesh, material: i });
    }
    s.camera = Camera::lens(v3(0., 0., 9.), Vec3::ZERO, 216., 0.);
    let mut sky = vec![v3(0.15, 0.2, 0.3); 64 * 32];
    for y in 5..12 {
        for x in 20..34 {
            sky[y * 64 + x] = Vec3::splat(3.);
        }
    }
    s.world.hdri = Some(pm_studio::environment::EnvironmentMap {
        width: 64,
        height: 32,
        pixels: sky,
        ..Default::default()
    });
    let (w, h) = (160usize, 32usize);
    let mut r = Renderer::new(w as u32, h as u32).expect("GPU");
    r.resampled_gi = false;
    r.set_scene(&s, &s.prepare());
    r.trace(4096, 3, true, 1000000);
    let reference = r.linear_beauty();
    r.instant_cycles = true;
    let frames = 256;
    let mut sum = vec![0f64; w * h * 4];
    let mut shots = vec![];
    for frame in 0..frames {
        r.set_time_seed(frame * 7919);
        r.trace(4, 3, true, 1000000);
        let pixels = r.linear_beauty();
        for (a, b) in sum.iter_mut().zip(&pixels) {
            *a += f64::from(*b) / f64::from(frames);
        }
        shots.push(pixels);
    }
    for (i, name) in ["plastic", "metal", "brushed", "coated", "cloth"].into_iter().enumerate() {
        let (mut mean, mut expected, mut error, mut count) = (0., 0., 0., 0.);
        for y in 0..h {
            for x in w * i / 5..w * (i + 1) / 5 {
                // Inside the ball, away from the pixels it shares with the sky.
                let to = (x as f64 + 0.5 - w as f64 * (i as f64 + 0.5) / 5.).hypot(y as f64 + 0.5 - h as f64 / 2.);
                if to > 8. {
                    continue;
                }
                let at = (y * w + x) * 4 + 1;
                mean += sum[at];
                expected += f64::from(reference[at]);
                // One rare speck would outweigh all else in a square.
                error += shots.iter().map(|s| (f64::from(s[at]) - sum[at]).abs()).sum::<f64>() / f64::from(frames);
                count += 1.;
            }
        }
        let gain = mean / expected;
        let noise = error / count;
        eprintln!("{name}: {:.4} of light, {gain:.4} of the still, a frame's noise {noise:.4}", mean / count);
        assert!((gain - 1.).abs() < 0.01, "{name} changed brightness: {gain}");
        assert!(noise < 0.025, "{name} is noisy: {noise}");
    }
}

#[test]
fn lamps_seen_inside_glass_keep_their_brightness_in_an_export() {
    // Glass balls before a dark room. What turns back inside them shows the
    // lamps behind the camera once more, faint and sharp.
    let mut s = receiver();
    s.extra_lights.clear();
    s.lights = vec![
        Softbox::aimed(Vec3::ZERO, 20., 30., 7., 2., 2., Vec3::splat(30.)),
        Softbox::aimed(Vec3::ZERO, -150., 15., 7., 2., 1., v3(6., 8., 10.)),
    ];
    s.objects.clear();
    let glass = |roughness, dispersion| Material {
        transmission: 1.,
        roughness,
        dispersion,
        ..Material::dielectric(Vec3::splat(0.97), roughness)
    };
    s.materials = vec![glass(0.01, 0.), glass(0.08, 0.), glass(0.15, 0.), glass(0.05, 0.3), glass(0.15, 0.3)];
    for i in 0..s.materials.len() {
        let mesh = pm_studio::mesh::sphere(v3(i as f32 - 2., 0., 0.), 0.42, 96, 192);
        s.objects.push(Object { mesh, material: i });
    }
    s.environment = (Vec3::splat(0.03), Vec3::splat(0.03));
    s.camera = Camera::lens(v3(0., 0., 9.), Vec3::ZERO, 216., 0.);
    let (w, h) = (640usize, 128usize);
    let mut r = Renderer::new(w as u32, h as u32).expect("GPU");
    r.resampled_gi = false;
    r.set_scene(&s, &s.prepare());
    r.trace(1024, 8, true, 1000000);
    let reference = r.linear_beauty();
    r.instant_cycles = true;
    let frames = 64;
    let mut sum = vec![0f64; w * h * 4];
    let mut error = [0f64; 5];
    for frame in 0..frames {
        r.set_time_seed(frame * 7919);
        r.trace(4, 8, true, 1000000);
        for (i, (a, b)) in sum.iter_mut().zip(r.linear_beauty()).enumerate() {
            *a += f64::from(b) / f64::from(frames);
            if i % 4 < 3 {
                error[i / 4 % w * 5 / w] += (f64::from(b) - f64::from(reference[i])).powi(2) / f64::from(frames);
            }
        }
    }
    for i in 0..5 {
        let (mut mean, mut expected) = ([0f64; 3], [0f64; 3]);
        for y in 0..h {
            for x in w * i / 5..w * (i + 1) / 5 {
                for c in 0..3 {
                    mean[c] += sum[(y * w + x) * 4 + c];
                    expected[c] += f64::from(reference[(y * w + x) * 4 + c]);
                }
            }
        }
        let gain = [0, 1, 2].map(|c| mean[c] / expected[c]);
        let noise = (error[i] / (h * w / 5 * 3) as f64).sqrt();
        eprintln!("ball {i}: {gain:.4?} of the still, noise {noise:.4}");
        assert!(gain.iter().all(|g| (g - 1.).abs() < 0.015), "ball {i} changed brightness: {gain:?}");
        assert!(noise < [0.06, 0.08, 0.1, 0.07, 0.12][i], "ball {i} is noisy: {noise}");
    }
}

#[test]
fn focused_light_on_a_glossy_floor_is_neither_lost_nor_counted_twice() {
    // A lamp shines over the camera into a mirror, which throws its light back
    // over the floor, towards the camera. The floor's matte part takes it from
    // photons and its gloss from paths. Without photons, paths find all of it.
    let mut s = receiver();
    s.extra_lights.clear();
    s.lights = vec![Softbox::aimed(v3(0., 0.5, -1.), 0., 35., 5., 1.5, 1.5, Vec3::splat(20.))];
    s.materials = vec![
        Material::dielectric(Vec3::splat(0.25), 0.5),
        Material::metal(Vec3::splat(0.95), 0.03),
    ];
    s.objects.push(Object {
        mesh: Mesh {
            positions: vec![v3(-0.8, 0.02, -1.), v3(0.8, 0.02, -1.), v3(0.8, 1., -1.), v3(-0.8, 1., -1.)],
            normals: vec![v3(0., 0., 1.); 4],
            uvs: vec![[0., 0.]; 4],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        },
        material: 1,
    });
    s.camera = Camera::lens(v3(0., 0.9, 3.), v3(0., 0.1, -0.4), 60., 0.);
    let (w, h) = (96usize, 54usize);
    let mut r = Renderer::new(w as u32, h as u32).expect("GPU");
    r.resampled_gi = false;
    let mut render = |photons: bool, export: bool| {
        r.caustics_enabled = photons;
        r.set_scene(&s, &s.prepare());
        r.set_precomputed_caustics(photons);
        r.instant_cycles = export;
        let frames = if export { 256 } else { 16 };
        let mut sum = vec![0f64; w * h];
        for frame in 0..frames {
            r.set_time_seed(frame * 7919);
            r.trace(if export { 4 } else { 256 }, 4, true, 1000000);
            for (a, p) in sum.iter_mut().zip(r.linear_beauty().chunks_exact(4)) {
                *a += f64::from(p[1]) / f64::from(frames);
            }
        }
        // The floor before the mirror, in three strips away from it.
        [24..30, 32..38, 40..46].map(|rows: std::ops::Range<usize>| {
            let count = (rows.len() * 32) as f64;
            rows.flat_map(|y| (32..64).map(move |x| y * w + x)).map(|i| sum[i]).sum::<f64>() / count
        })
    };
    let paths = render(false, false);
    for export in [false, true] {
        let shared = render(true, export);
        // An export softens the mirror as the floor's gloss sees it, which
        // spreads a little of the light past the strips.
        let most = if export { 0.045 } else { 0.015 };
        for (a, b) in shared.iter().zip(paths) {
            assert!((a / b - 1.).abs() < most, "export {export}: {shared:?} with photons, {paths:?} without");
        }
    }
}

#[test]
fn rgb_dispersion_does_not_add_channel_count_noise_in_a_white_furnace() {
    let mut scene = receiver();
    scene.extra_lights.clear();
    scene.objects[0].mesh = pm_studio::mesh::sphere(Vec3::ZERO, 1., 32, 64);
    scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 70., 0.);
    scene.world.hdri = Some(pm_studio::environment::EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(1.); 32],
        ..Default::default()
    });
    scene.materials[0] = Material {
        dispersion: 1.,
        ..Material::glass(Vec3::splat(1.), 0.)
    };
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    r.set_scene(&scene, &scene.prepare());
    r.trace(12, 8, true, 1000000);
    let pixels = r.linear_beauty();
    let rms = ((8..16)
        .flat_map(|y| (8..16).flat_map(move |x| (0..3).map(move |c| (y * 24 + x) * 4 + c)))
        .map(|i| (pixels[i] - 1.).powi(2))
        .sum::<f32>()
        / (64. * 3.))
        .sqrt();
    eprintln!("dispersive white furnace RGB rms: {rms}");
    assert!(
        rms < 0.04,
        "wavelength strata should preserve neutral light: {rms}"
    );
}

#[test]
fn a_lossless_filmed_metal_cannot_absorb_a_white_furnace() {
    let mut scene = receiver();
    scene.extra_lights.clear();
    scene.objects[0].mesh = pm_studio::mesh::sphere(Vec3::ZERO, 1., 32, 64);
    scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 70., 0.);
    scene.world.hdri = Some(pm_studio::environment::EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(1.); 32],
        ..Default::default()
    });
    scene.materials[0] = Material {
        film_nm: 520.,
        ..Material::metal(Vec3::splat(1.), 0.08)
    };
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    r.set_scene(&scene, &scene.prepare());
    r.trace(256, 4, true, 1000000);
    let pixels = r.linear_beauty();
    for channel in 0..3 {
        let actual = (8..16)
            .flat_map(|y| (8..16).map(move |x| (y * 24 + x) * 4 + channel))
            .map(|i| pixels[i])
            .sum::<f32>()
            / 64.;
        eprintln!("lossless thin-film channel {channel}: {actual}");
        assert!(
            (actual - 1.).abs() < 0.025,
            "a lossless film on a perfect metal must return white: {actual}"
        );
    }
}

#[test]
fn stratified_free_flights_preserve_beer_lambert_transmission() {
    let mut scene = receiver();
    scene.camera = Camera::lens(v3(0., 0.5, 3.), Vec3::ZERO, 5000., 0.);
    scene.extra_lights.clear();
    scene.materials[0].emission = Vec3::splat(1.);
    scene.world.atmosphere.density = 0.2;
    scene.world.atmosphere.color = Vec3::ZERO;
    scene.world.atmosphere.distance = 5.;
    let expected = (-0.2 * 9.25f32.sqrt()).exp();
    let mut r = Renderer::new(24, 24).expect("GPU");
    for hardware in [false, true] {
        r.hardware_rt = hardware;
        r.set_scene(&scene, &scene.prepare());
        r.set_adaptive_sampling_with_floor(
            pm_studio::environment::AdaptiveSampling {
                enabled: true,
                min_samples: 32,
                ..Default::default()
            },
            true,
        );
        r.trace(32, 2, true, 0);
        let pixels = r.linear_beauty();
        let mut bias = 0.;
        let mut mse = 0.;
        for pixel in pixels.chunks_exact(4) {
            let delta = pixel[0] - expected;
            bias += delta;
            mse += delta * delta;
        }
        let n = (pixels.len() / 4) as f32;
        assert!((bias / n).abs() < 0.005, "transmission bias {}", bias / n);
        // Independent draws at this optical depth have RMS error ~0.088.
        assert!((mse / n).sqrt() < 0.035, "RMS error {}", (mse / n).sqrt());
    }
}

#[test]
fn camera_absorption_adds_overlapping_intervals_and_stops_at_the_surface() {
    let mut scene = receiver();
    scene.camera = Camera::lens(v3(0., 3., 3.), Vec3::ZERO, 5000., 0.);
    scene.extra_lights.clear();
    scene.materials[0].emission = Vec3::splat(1.);
    scene.world.atmosphere.density = 0.1;
    scene.world.atmosphere.color = Vec3::ZERO;
    scene.world.atmosphere.distance = 10.;
    let slab = Volume {
        shape: VolumeShape::Box,
        center: v3(0., 1.4, 1.4),
        size: v3(2., 2., 0.5),
        density: 0.3,
        color: Vec3::ZERO,
        anisotropy: 0.,
    };
    scene.world.volumes = vec![
        slab.clone(),
        Volume {
            shape: VolumeShape::Sphere,
            center: v3(0., 1., 1.),
            size: Vec3::splat(0.5),
            density: 0.2,
            ..slab.clone()
        },
        Volume {
            center: v3(0., -1., -1.),
            density: 10.,
            ..slab
        },
    ];
    let mut r = Renderer::new(32, 32).expect("GPU");
    r.set_scene(&scene, &scene.prepare());
    r.set_adaptive_sampling_with_floor(
        pm_studio::environment::AdaptiveSampling {
            enabled: true,
            min_samples: 64,
            ..Default::default()
        },
        true,
    );
    r.trace(64, 2, true, 0);
    let expected = (-0.1 * 18f32.sqrt() - 0.3 * 2f32.sqrt() - 0.2).exp();
    let actual = r.linear_beauty().chunks_exact(4).map(|p| p[0]).sum::<f32>() / 1024.;
    assert!((actual - expected).abs() < 0.006, "{actual} vs {expected}");
}

#[test]
fn distant_smoke_shadows_follow_the_sphere_chord() {
    // Move a plume of radius 10 cm across a narrow beam at two ranges.
    // Its centerline optical depth is one. At offset x/r = 0.8 the
    // chord is 60% as long. At 1.05 even the bulb rim clears the plume.
    let mut s = receiver();
    s.camera = Camera::lens(Vec3::Y * 0.05, Vec3::ZERO, 2500., 0.);
    let mut r = Renderer::new(24, 24).expect("GPU");
    for distance in [2., 512.] {
        let lamp = distance + 1.;
        s.extra_lights = vec![GpuLight::sphere(
            Vec3::Y * lamp,
            0.001,
            Vec3::splat((lamp / 0.001).powi(2)),
        )];
        for offset in [0_f32, 0.8, 1.05] {
            s.world.volumes = vec![Volume {
                shape: VolumeShape::Sphere,
                center: v3(0.1 * offset, distance, 0.),
                size: Vec3::splat(0.1),
                density: 5.,
                color: Vec3::ZERO,
                anisotropy: 0.,
            }];
            r.set_scene(&s, &s.prepare());
            r.caustics = false;
            r.trace(64, 3, true, 0);
            let image = r.linear_beauty();
            let mean = image.chunks_exact(4).map(|p| p[0] / 0.7).sum::<f32>() / 576.;
            let expected = (-(1. - offset * offset).max(0.).sqrt()).exp();
            assert!(
                (mean - expected).abs() < 0.003,
                "distance {distance}, offset {offset}: {mean} vs {expected}"
            );
        }
    }
}

// Exercise the progressive camera sampler with every pixel held to the same budget.
fn stratified_volume_pixels(r: &mut Renderer, s: &Scene, samples: u32) -> Vec<f32> {
    r.set_scene(s, &s.prepare());
    r.caustics = false;
    r.set_adaptive_sampling_with_floor(
        pm_studio::environment::AdaptiveSampling {
            enabled: true,
            min_samples: samples,
            ..Default::default()
        },
        true,
    );
    r.trace(samples, 3, true, 0);
    r.linear_beauty()
}

#[test]
fn fog_survival_and_glass_transmission_converge_together() {
    // One interface, then a white emitting plane. At normal incidence
    // IOR 1.5 reflects 4%. The fog ends before the interface and absorbs
    // half the incoming light, independently of the material decision.
    let mut s = receiver();
    s.extra_lights.clear();
    s.camera = Camera::lens(Vec3::Y, Vec3::ZERO, 2000., 0.);
    s.materials[0] = Material::glass(Vec3::splat(1.), 0.001);
    let mut lamp = s.objects[0].clone();
    lamp.material = 1;
    for point in &mut lamp.mesh.positions {
        point.y = -0.2;
    }
    s.objects.push(lamp);
    s.materials.push(Material {
        emission: Vec3::splat(1.),
        specular: 0.,
        ..Material::dielectric(Vec3::ZERO, 1.)
    });
    s.world.atmosphere.distance = 0.85;
    s.world.atmosphere.color = Vec3::ZERO;
    let mut r = Renderer::new(16, 16).expect("GPU");
    for (falloff, length) in [(0., 0.85), (2., ((-0.3_f32).exp() - (-2_f32).exp()) / 2.)] {
        // Integral of exp(-falloff * y) down from y=1 to y=0.15.
        s.world.atmosphere.height_falloff = falloff;
        s.world.atmosphere.density = std::f32::consts::LN_2 / length;
        for transmission in [1., 0.5] {
            s.materials[0].transmission = transmission;
            let image = stratified_volume_pixels(&mut r, &s, 512);
            let expected = 0.5 * 0.96 * transmission;
            // A wrong joint distribution can have the right frame mean
            // while each pixel converges to a different, wrong brightness.
            let mse = image
                .chunks_exact(4)
                .map(|p| (p[0] - expected).powi(2))
                .sum::<f32>()
                / 256.;
            assert!(
                mse.sqrt() < 0.009,
                "falloff {falloff}, transmission {transmission}, RMS {}",
                mse.sqrt()
            );
        }
    }
}

#[test]
fn smoke_crossing_a_pixel_preserves_partial_coverage() {
    // A vertical or horizontal boundary bisects every central pixel
    // in the corresponding column or row. One half is clear. The other
    // has unit optical depth, within 0.04% across this narrow field.
    let mut s = receiver();
    s.extra_lights.clear();
    s.camera = Camera::lens(Vec3::Y * 2., Vec3::ZERO, 500., 0.);
    s.materials[0].emission = Vec3::splat(1.);
    let mut r = Renderer::new(33, 33).expect("GPU");
    for vertical in [true, false] {
        s.world.volumes = vec![Volume {
            shape: VolumeShape::Box,
            center: if vertical {
                v3(1., 1., 0.)
            } else {
                v3(0., 1., 1.)
            },
            size: v3(1., 0.1, 1.),
            density: 5.,
            color: Vec3::ZERO,
            anisotropy: 0.,
        }];
        let image = stratified_volume_pixels(&mut r, &s, 64);
        let expected = 0.5 * (1. + (-1_f32).exp());
        let mse = (0..33)
            .map(|i| {
                let pixel = if vertical { i * 33 + 16 } else { 16 * 33 + i };
                (image[4 * pixel] - expected).powi(2)
            })
            .sum::<f32>()
            / 33.;
        assert!(mse.sqrt() < 0.02, "vertical={vertical}, RMS {}", mse.sqrt());
    }
}

#[test]
fn finite_global_fog_has_the_same_boundary_for_camera_and_shadow_rays() {
    let mut scene = receiver();
    scene.camera = Camera::lens(v3(0., 0.5, 3.), Vec3::ZERO, 5000., 0.);
    scene.world.atmosphere.density = 0.2;
    scene.world.atmosphere.color = Vec3::ZERO;
    scene.world.atmosphere.distance = 3.1;
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    r.live = true; // Analytic absorption isolates the boundary from collision noise.
    r.set_scene(&scene, &scene.prepare());
    r.trace(4, 2, true, 1000000);
    let pixels = r.linear_beauty();
    let distance = 9.25f32.sqrt();
    let shadow_distance = 0.5 + (3.1f32 * 3.1 - 9.).sqrt();
    let expected = 0.7 / std::f32::consts::PI * (-0.2 * (distance + shadow_distance)).exp();
    let actual = pixels[(12 * 24 + 12) * 4];
    eprintln!("finite global fog: {actual}, expected {expected}");
    assert!(
        (actual / expected - 1.).abs() < 0.015,
        "all segments must use the same physical fog boundary"
    );
}

#[test]
fn live_fog_does_not_invent_ambient_light_inside_an_opaque_atmosphere() {
    let mut scene = receiver();
    scene.extra_lights.clear();
    scene.environment = (Vec3::splat(1.), Vec3::splat(1.));
    scene.world.atmosphere.density = 0.4;
    scene.world.atmosphere.color = Vec3::splat(0.7);
    scene.world.atmosphere.distance = 10000.;
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    r.set_scene(&scene, &scene.prepare());
    r.live = false;
    r.trace(32, 8, true, 0);
    let quality = r.linear_beauty();
    r.live = true;
    r.trace(32, 8, true, 1000000);
    let live = r.linear_beauty();
    let rgb_mean = |p: &[f32]| p.chunks_exact(4).map(|p|p[0]+p[1]+p[2]).sum::<f32>() / (24.*24.*3.);
    let (a,b) = (rgb_mean(&quality),rgb_mean(&live));
    eprintln!("opaque atmosphere quality={a:.6}, live={b:.6}");
    assert!(a<0.005, "the reference atmosphere should block external light");
    assert!(b<0.005, "Live adds ambient light that cannot reach the fog: {b}");
}

#[test]
fn local_volumes_keep_their_bounds_outside_the_global_fog_radius() {
    let mut scene = receiver();
    scene.objects.clear();
    scene.extra_lights.clear();
    scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 5000., 0.);
    scene.world.hdri = Some(pm_studio::environment::EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(1.); 32],
        ..Default::default()
    });
    scene.world.atmosphere.distance = 1.;
    scene.world.volumes.push(Volume {
        shape: VolumeShape::Box,
        center: Vec3::ZERO,
        size: Vec3::splat(1.),
        density: 0.2,
        color: Vec3::ZERO,
        anisotropy: 0.,
    });
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    r.live = true;
    r.set_scene(&scene, &scene.prepare());
    r.trace(4, 2, true, 1000000);
    let actual = r.linear_beauty()[(12 * 24 + 12) * 4];
    let expected = (-0.4f32).exp();
    assert!(
        (actual - expected).abs() < 0.002,
        "local volume was clipped by the global radius: {actual} != {expected}"
    );
}

#[test]
fn glossy_coat_samples_converge_in_a_small_bright_environment() {
    let mut scene = receiver();
    scene.extra_lights.clear();
    scene.objects[0].mesh = pm_studio::mesh::sphere(Vec3::ZERO, 1., 32, 64);
    scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 70., 0.);
    let mut environment = vec![Vec3::splat(0.05); 32 * 16];
    for y in 6..10 {
        for x in [0, 1, 30, 31] {
            environment[y * 32 + x] = Vec3::splat(12.);
        }
    }
    scene.world.hdri = Some(pm_studio::environment::EnvironmentMap {
        width: 32,
        height: 16,
        pixels: environment,
        ..Default::default()
    });
    scene.materials[0] = Material {
        coat: 1.,
        coat_roughness: 0.01,
        ..Material::dielectric(Vec3::splat(0.4), 0.8)
    };
    let mut r = Renderer::new(32, 32).expect("GPU");
    r.hardware_rt = false;
    r.set_scene(&scene, &scene.prepare());
    r.set_time_seed(7);
    r.trace(4096, 4, true, 1000000);
    let reference = r.linear_beauty();
    let mut error = 0.;
    let mut mean = 0.;
    let mut expected = 0.;
    let mut count = 0.;
    for seed in 0..4 {
        r.set_time_seed(seed);
        r.trace(64, 4, true, 1000000);
        let pixels = r.linear_beauty();
        for y in 10..22 {
            for x in 10..22 {
                let i = (y * 32 + x) * 4;
                error += (pixels[i] - reference[i]).powi(2);
                mean += pixels[i];
                expected += reference[i];
                count += 1.;
            }
        }
    }
    let rms = (error / count).sqrt();
    let gain = mean / expected;
    eprintln!("glossy coat 64spp RMS {rms}, aggregate gain {gain}");
    assert!(
        (gain - 1.).abs() < 0.03,
        "coat sampling must retain the converged energy: {gain}"
    );
    assert!(rms < 0.10, "coat highlight noise regressed: {rms}");
}

#[test]
fn conservative_subsurface_walk_preserves_a_white_furnace() {
    let mut scene = receiver();
    scene.extra_lights.clear();
    scene.objects[0].mesh = pm_studio::mesh::sphere(Vec3::ZERO, 1., 32, 64);
    scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 70., 0.);
    scene.world.hdri = Some(pm_studio::environment::EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(1.); 32],
        ..Default::default()
    });
    scene.materials[0] = Material {
        subsurface: 0.2,
        specular: 0.,
        ..Material::dielectric(Vec3::splat(1.), 0.45)
    };
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    r.set_scene(&scene, &scene.prepare());
    r.trace(2048, 4, true, 1000000);
    let pixels = r.linear_beauty();
    let actual = (8..16)
        .flat_map(|y| (8..16).map(move |x| (y * 24 + x) * 4))
        .map(|i| pixels[i])
        .sum::<f32>()
        / 64.;
    eprintln!("conservative subsurface furnace: {actual}");
    assert!(
        (actual - 1.).abs() < 0.03,
        "a conservative bounded walk must return its white incident energy: {actual}"
    );
}

#[test]
fn a_wax_ball_returns_what_its_colour_and_size_say() {
    let mut scene = receiver();
    scene.extra_lights.clear();
    scene.objects[0].mesh = pm_studio::mesh::sphere(Vec3::ZERO, 1., 96, 192);
    scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 400., 0.);
    scene.world.hdri = Some(pm_studio::environment::EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(1.); 32],
        ..Default::default()
    });
    scene.materials[0] = Material {
        subsurface: 6. / 34.,
        specular: 0.,
        ..Material::dielectric(v3(0.888, 0.694, 0.479), 0.)
    };
    let mut r = Renderer::new(24, 24).expect("GPU");
    // What a walk through that much wax gives back, worked out apart from the
    // shader. The larger the steps, the more of the light gets across at once.
    for (size, expected) in [(0., [0.888, 0.694, 0.479]), (6. / 34., [0.975, 0.811, 0.533])] {
        scene.materials[0].subsurface = size;
        for rt in [false, true] {
            r.hardware_rt = rt;
            r.set_scene(&scene, &scene.prepare());
            r.trace(2048, 8, true, 1000000);
            let pixels = r.linear_beauty();
            for c in 0..3 {
                let mean = pixels.chunks_exact(4).map(|p| p[c]).sum::<f32>() / 576.;
                assert!((mean - expected[c]).abs() < 0.004, "size {size}, rt {rt}, channel {c}: {mean}");
            }
        }
    }
}

#[test]
fn advanced_materials_agree_in_native_and_portable_traversal() {
    let scene = pm_studio::scene::preset("materials", "starlight", 0.).unwrap();
    let mut r = Renderer::new(64, 36).expect("GPU");
    if !r.has_hardware_rt() {
        return;
    }
    r.set_scene(&scene, &scene.prepare());
    r.caustics = false;
    r.hardware_rt = true;
    r.trace(256, 8, true, 1000000);
    let native = r.linear_beauty();
    r.hardware_rt = false;
    r.trace(256, 8, true, 1000000);
    let portable = r.linear_beauty();
    let mut error = 0.;
    let mut energy = 0.;
    let mut count = 0.;
    for (a, b) in native.chunks_exact(4).zip(portable.chunks_exact(4)) {
        if a[3] > 0.98 && b[3] > 0.98 {
            for c in 0..3 {
                error += (a[c] - b[c]).abs();
                energy += a[c].abs();
                count += 1.;
            }
        }
    }
    let relative = error / energy;
    eprintln!("advanced-material native/portable relative MAE {relative}, {count} components");
    assert!(count > 100., "comparison must cover visible materials");
    assert!(
        relative < 0.01,
        "native/portable advanced material transport disagreed: {relative}"
    );
}

#[test]
fn nearly_nondispersive_glass_keeps_achromatic_lighting_neutral() {
    let mut scene = receiver();
    scene.extra_lights.clear();
    scene.objects[0].mesh = pm_studio::mesh::sphere(Vec3::ZERO, 1., 32, 64);
    scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 70., 0.);
    let pixels = (0..16)
        .flat_map(|y| {
            (0..32).map(move |x| {
                let dx = (x as f32 - 16.) / 5.;
                let dy = (y as f32 - 8.) / 3.;
                Vec3::splat(0.05 + 8. * (-0.5 * (dx * dx + dy * dy)).exp())
            })
        })
        .collect();
    scene.world.hdri = Some(pm_studio::environment::EnvironmentMap {
        width: 32,
        height: 16,
        pixels,
        ..Default::default()
    });
    scene.materials[0] = Material {
        dispersion: 0.00001,
        ..Material::glass(Vec3::splat(1.), 0.)
    };
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    r.set_scene(&scene, &scene.prepare());
    r.trace(96, 8, true, 1000000);
    let pixels = r.linear_beauty();
    let error = (8..16)
        .flat_map(|y| (8..16).map(move |x| (y * 24 + x) * 4))
        .map(|i| (pixels[i] - pixels[i + 1]).powi(2) + (pixels[i + 1] - pixels[i + 2]).powi(2))
        .sum::<f32>();
    let rms = (error / 128.).sqrt();
    // Correlation must change variance without changing the mean. Compare
    // nearly identical IORs with the ordinary RGB path on independent seeds.
    r.set_time_seed(11);
    r.trace(2048, 8, true, 1000000);
    let dispersed = r.linear_beauty();
    scene.materials[0].dispersion = 0.;
    r.set_scene(&scene, &scene.prepare());
    r.set_time_seed(19);
    r.trace(2048, 8, true, 1000000);
    let ordinary = r.linear_beauty();
    let (mut a, mut b) = (0., 0.);
    for y in 8..16 {
        for x in 8..16 {
            for c in 0..3 {
                let i = (y * 24 + x) * 4 + c;
                a += dispersed[i];
                b += ordinary[i];
            }
        }
    }
    let gain = a / b;
    eprintln!("coupled wavelength energy ratio {gain}");
    assert!(
        (gain - 1.).abs() < 0.02,
        "correlation must preserve the achromatic transport mean: {gain}"
    );

    eprintln!("nearly nondispersive achromatic glass channel RMS: {rms}");
    assert!(
        rms < 0.03,
        "wavelength sampling should not tint neutral highlights: {rms}"
    );
}

#[test]
fn sheen_layers_cannot_create_energy_in_a_white_furnace() {
    let mut scene = receiver();
    scene.extra_lights.clear();
    scene.objects[0].mesh = pm_studio::mesh::sphere(Vec3::ZERO, 1., 32, 64);
    scene.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 70., 0.);
    scene.world.hdri = Some(pm_studio::environment::EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(1.); 32],
        ..Default::default()
    });
    scene.materials[0] = Material {
        sheen: 1.,
        ..Material::dielectric(Vec3::splat(1.), 0.75)
    };
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    r.set_scene(&scene, &scene.prepare());
    r.trace(2048, 4, true, 1000000);
    let pixels = r.linear_beauty();
    let actual = (8..16)
        .flat_map(|y| (8..16).map(move |x| (y * 24 + x) * 4))
        .map(|i| pixels[i])
        .sum::<f32>()
        / 64.;
    eprintln!("layered sheen white furnace: {actual}");
    assert!(
        (actual - 1.).abs() < 0.035,
        "white sheen must replace base energy rather than add it: {actual}"
    );
}

#[test]
fn grazing_sheen_preserves_white_energy_across_roughnesses() {
    let mut scene = receiver();
    scene.extra_lights.clear();
    scene.world.hdri = Some(pm_studio::environment::EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(1.); 32],
        ..Default::default()
    });
    let mut r = Renderer::new(16, 16).expect("GPU");
    // Isolate the sheen above a lossless Lambertian base. A narrow field
    // keeps even the most grazing rays on the plane, at nearly the same angle.
    for (roughness, cosine) in [
        (0.07, 0.001_f32),
        (0.10, 0.025),
        (0.20, 0.001),
        (0.44, 0.025),
    ] {
        let eye = v3(0., cosine, (1. - cosine * cosine).sqrt());
        scene.camera = Camera::lens(eye, Vec3::ZERO, 200000., 0.);
        scene.materials[0] = Material {
            sheen: 1.,
            specular: 0.,
            ..Material::dielectric(Vec3::splat(1.), roughness)
        };
        r.set_scene(&scene, &scene.prepare());
        r.caustics = false;
        r.trace(1536, 3, true, 1_000_000);
        let image = r.linear_beauty();
        assert_eq!(image.len(), 16 * 16 * 4);
        let mut energy = 0.;
        for px in image.chunks_exact(4) {
            assert_eq!(px[3], 1.);
            energy += f64::from(px[0]) / 256.;
        }
        eprintln!("sheen roughness={roughness} cosine={cosine} energy={energy}");
        assert!(
            (energy - 1.).abs() < 0.01,
            "roughness={roughness} cosine={cosine} energy={energy}"
        );
    }
}

#[test]
fn sheen_reserves_the_same_energy_for_reflection_and_emission() {
    let mut scene = receiver();
    scene.extra_lights.clear();
    scene.camera = Camera::lens(v3(0., 0.5, 3.), Vec3::ZERO, 5000., 0.);
    scene.world.hdri = Some(pm_studio::environment::EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(1.); 32],
        ..Default::default()
    });
    scene.materials[0] = Material {
        sheen: 1.,
        specular: 0.,
        emission: Vec3::splat(1.),
        ..Material::dielectric(Vec3::ZERO, 0.75)
    };
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.hardware_rt = false;
    r.set_scene(&scene, &scene.prepare());
    r.trace(2048, 4, true, 1000000);
    let pixels = r.linear_beauty();
    let actual = (8..16)
        .flat_map(|y| (8..16).map(move |x| (y * 24 + x) * 4))
        .map(|i| pixels[i])
        .sum::<f32>()
        / 64.;
    eprintln!("sheen reflected plus emitted white energy: {actual}");
    assert!(
        (actual - 1.).abs() < 0.035,
        "sheen reflection and underlying emission must sum to one: {actual}"
    );
}

#[test]
fn near_mirror_bsdf_sampling_preserves_finite_emitter_energy() {
    let mut scene=receiver();scene.extra_lights.clear();scene.environment=(Vec3::ZERO,Vec3::ZERO);
    scene.camera=Camera::lens(v3(0.,0.,5.),Vec3::ZERO,70.,0.);
    scene.objects[0].mesh=Mesh {positions:vec![v3(-4.,-4.,0.),v3(4.,-4.,0.),v3(4.,4.,0.),v3(-4.,4.,0.)],normals:vec![v3(0.,0.,1.);4],uvs:vec![[0.,0.];4],indices:vec![[0,1,2],[0,2,3]],..Default::default()};
    scene.materials[0]=Material::metal(Vec3::splat(0.95),0.02);
    scene.lights=vec![pm_studio::scene::Softbox::aimed(Vec3::ZERO,0.,0.,3.,8.,8.,Vec3::splat(2.))];
    let mut r=Renderer::new(24,24).unwrap();
    for hardware in [false,true] {
        r.hardware_rt=hardware;r.set_scene(&scene,&scene.prepare());r.trace(64,2,true,0);
        let pixels=r.linear_beauty();let center=(12*24+12)*4;
        assert!((pixels[center]-1.9).abs()<0.025,"finite emitter energy hardware={hardware}: {:?}",&pixels[center..center+3]);
    }
}

#[test]
fn distant_panel_photons_preserve_unfocused_irradiance() {
    // A unit-index sheet bends no rays. Its photon estimate should agree
    // with unobstructed direct light even when the panel is far away.
    let mut s = receiver();
    s.extra_lights.clear();
    s.lights.push(pm_studio::scene::Softbox {
        center: v3(0., 28., 0.),
        u: v3(1., 0., 0.),
        v: v3(0., 0., 1.),
        radiance: Vec3::splat(250.),
    });
    let mut r = Renderer::new(48, 32).expect("GPU");
    r.set_scene(&s, &s.prepare());
    let measure = |r: &mut Renderer| {
        r.trace(64, 4, true, 1000000);
        let pixels = r.linear_beauty();
        (12..24)
            .flat_map(|y| (8..40).map(move |x| (y * 48 + x) * 4))
            .map(|i| pixels[i])
            .sum::<f32>() / (12. * 32.)
    };
    let direct = measure(&mut r);
    let mut sheet = s.objects[0].mesh.clone();
    for p in &mut sheet.positions {
        p.y = 1.;
    }
    s.materials.push(Material {
        ior: 1.,
        ..Material::glass(Vec3::splat(1.), 0.)
    });
    s.objects.push(Object { mesh: sheet, material: 1 });
    r.set_scene(&s, &s.prepare());
    r.set_precomputed_caustics(true);
    let focused = measure(&mut r);
    assert!(direct > 0.1 && (focused / direct - 1.).abs() < 0.08,
            "direct {direct}, photon estimate {focused}");
}

#[test]
fn a_ball_light_leaves_no_edge_where_it_cuts_a_surface() {
    // The ball reaches through the sheet. Seen from the sheet it fills half of
    // all directions at its rim, and shrinks towards its centre inside.
    let mut s = receiver();
    let (height, radius) = (0.15, 0.3);
    s.extra_lights = vec![GpuLight::sphere(v3(0., height, 0.), radius, Vec3::splat(1.))];
    s.camera = Camera::lens(v3(0., 2., 0.02), Vec3::ZERO, 60., 0.);
    let mut r = Renderer::new(96, 64).expect("GPU");
    r.set_scene(&s, &s.prepare());
    r.trace(512, 3, true, 64);
    let pixels = r.linear_beauty();
    let row = |x: usize| (30..34).map(|y| pixels[(y * 96 + x) * 4]).sum::<f32>() / 4.;
    let row: Vec<f32> = (8..88).map(row).collect();
    let middle = row[39..41].iter().sum::<f32>() / 2.;
    let brightest = row.iter().copied().fold(0., f32::max);
    let step = row.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0., f32::max);
    println!("ball light through a sheet: {middle:.3} in the middle, {brightest:.3} at most, steps of {step:.3}; {row:.2?}");
    // Straight above: the sine of the lit cone is height over radius.
    let expected = 0.7 * (height / radius).powi(2);
    assert!((middle - expected).abs() < 0.03, "{middle} under the middle of the ball, not {expected}");
    assert!(brightest > 1.8 * middle, "the ball lights the sheet around it with {brightest} at most");
    assert!(step < 0.08, "the light jumps by {step} from one pixel to the next");
}

#[test]
fn catcher_integrates_across_dispatches_and_protects_the_clear_backdrop() {
    // A black flag covers the negative-x half of a large area light.
    // The camera is below the flag, so it sees only the shadow matte.
    let mut s = receiver();
    s.shadow_catcher = true;
    s.backdrop = Vec3::splat(1.);
    s.extra_lights.clear();
    s.lights.push(pm_studio::scene::Softbox {
        center: v3(0., 2., 0.),
        u: v3(1., 0., 0.),
        v: v3(0., 0., 1.),
        radiance: Vec3::splat(1.),
    });
    for p in &mut s.objects[0].mesh.positions {
        p.x = p.x.min(0.);
        p.y = 1.;
    }
    s.materials[0].base = Vec3::ZERO;
    // Include fully lit and fully occluded floor beyond the penumbra.
    s.camera = Camera::lens(v3(0., 0.75, 2.2), Vec3::ZERO, 26., 0.);
    let mut r = Renderer::new(64, 32).unwrap();
    r.set_scene(&s, &s.prepare());
    r.caustics = true;
    r.set_precomputed_caustics(true);
    r.trace(16, 2, true, 64);
    let grouped = r.radiance();
    for i in 0..16 {
        r.trace(1, 2, i == 0, 64);
    }
    let split = r.radiance();
    let filtered = r.finish_with_layers(&|_, shade, _, _| {
        // Simulate a filter with a small dark bias on a flat field.
        for value in shade.iter_mut() { *value *= 0.96; }
        Ok(())
    }).0;
    let mut soft = 0;
    for x in 4..60 {
        let i = (16 * 64 + x) * 4;
        let v = split[i + 3];
        assert!((grouped[i + 3] - v).abs() < 1e-5, "exposure changed at x={x}");
        if (0.1..0.9).contains(&v) {
            soft += 1;
            assert!((filtered[i] as f32 - 255. * v * 0.96).abs() < 1.1);
        }
    }
    assert!(soft > 4);
    assert_eq!(filtered[(16 * 64 + 57) * 4], 255);
    assert_eq!(filtered[(16 * 64 + 6) * 4], 0);
}

#[test]
fn display_catcher_receives_bounced_light_without_foreground_leakage() {
    // An overhead panel blocks the unit sun. Its underside emits 0.1,
    // giving roughly pi * 0.1 irradiance near the centre of the floor.
    let mut s = receiver();
    s.shadow_catcher = true;
    s.backdrop = Vec3::splat(0.5);
    s.camera = Camera::lens(v3(0., 0.8, 1.7), Vec3::ZERO, 55., 0.);
    for p in &mut s.objects[0].mesh.positions {
        p.y = 1.;
    }
    s.materials[0] = Material {
        emission: Vec3::splat(0.1),
        specular: 0.,
        ..Material::dielectric(Vec3::ZERO, 1.)
    };
    let mut r = Renderer::new(48, 32).expect("GPU");
    r.set_scene(&s, &s.prepare());
    r.caustics = true;
    r.set_precomputed_caustics(true);
    r.trace(32, 4, true, 64);
    let hdr = r.linear_beauty();
    let display = r.finish(0).0;
    let mut mean = 0.;
    for y in 12..24 {
        for x in 8..40 {
            let i = (y * 48 + x) * 4;
            assert!(hdr[i].abs() < 1e-5, "catcher leaked into foreground");
            mean += display[i] as f32 / (255. * 12. * 32.);
        }
    }
    assert!((0.13..0.16).contains(&mean), "indirect matte {mean}");
}

#[test]
fn flat_catcher_photon_filter_preserves_uniform_light_and_rejects_grain() {
    // The camera looks under a clear, unit-index sheet. The sun travels
    // straight through it. The catcher must retain its authored grey even
    // though every visible pixel now gets its sunlight from the photon map.
    let mut s = receiver();
    s.shadow_catcher = true;
    s.backdrop = Vec3::splat(0.5);
    s.camera = Camera::lens(v3(0., 0.8, 1.7), Vec3::ZERO, 55., 0.);
    for p in &mut s.objects[0].mesh.positions {
        p.y = 1.;
    }
    s.materials[0] = Material {
        ior: 1.,
        ..Material::glass(Vec3::splat(1.), 0.)
    };
    let mut r = Renderer::new(96, 64).expect("GPU");
    r.set_scene(&s, &s.prepare());
    r.set_precomputed_caustics(true);
    r.trace(8, 4, true, 1000000);
    let pixels = r.finish(0).0;
    let values: Vec<_> = (12..52)
        .flat_map(|y| (8..88).map(move |x| (y * 96 + x) * 4))
        .map(|i| pixels[i] as f32 / 255.)
        .collect();
    let mean = values.iter().sum::<f32>() / values.len() as f32;
    let sd = (values.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / values.len() as f32).sqrt();
    eprintln!("flat catcher mean {mean}, standard deviation {sd}");
    assert!((mean - 0.5).abs() < 0.015, "floor energy {mean}");
    assert!(sd < 0.025, "floor grain {sd}");
}

#[test]
fn a_clear_half_sheet_cannot_cast_a_shadow_under_an_extended_light() {
    // The two estimators meet at x=0. If photons are emitted from a point
    // or a single direction, they cannot fill the direct-light penumbra.
    let mut s = receiver();
    s.camera = Camera::lens(v3(0., 0.8, 0.), Vec3::ZERO, 70., 0.);
    let mut sheet = s.objects[0].mesh.clone();
    for p in &mut sheet.positions {
        p.x = p.x.min(0.);
        p.y = 1.5;
    }
    s.materials.push(Material {
        ior: 1.,
        ..Material::glass(Vec3::splat(1.), 0.)
    });
    let mut r = Renderer::new(80, 32).expect("GPU");
    let measure = |r: &mut Renderer, scene: &Scene| {
        r.set_scene(scene, &scene.prepare());
        r.set_precomputed_caustics(true);
        r.trace(128, 4, true, 1000000);
        let image = r.linear_beauty();
        [26, 46].map(|lo| {
            (4..28)
                .flat_map(|y| (lo..lo + 8).map(move |x| (y * 80 + x) * 4))
                .map(|i| image[i])
                .sum::<f32>()
                / (24. * 8.)
        })
    };
    let mut worst = 0f32;
    for light in [
        GpuLight::sun(Vec3::Y, 0.42, Vec3::splat(1.)),
        GpuLight::sphere(v3(0., 3., 0.), 0.9, Vec3::splat(1.)),
    ] {
        s.extra_lights = vec![light];
        let direct = measure(&mut r, &s);
        s.objects.push(Object {
            mesh: sheet.clone(),
            material: 1,
        });
        let clear = measure(&mut r, &s);
        s.objects.pop();
        eprintln!("direct {direct:?}, transparent half sheet {clear:?}");
        for (a, b) in direct.into_iter().zip(clear) {
            assert!(a > 0.04 && b.is_finite());
            worst = worst.max((b / a - 1.).abs());
        }
    }
    assert!(worst < 0.07, "spurious penumbra contrast {worst}");
}

#[test]
fn a_millimetre_pane_retains_both_interfaces_in_metre_and_millimetre_scenes() {
    // Each side transmits half the incident radiance. Unit index removes
    // Fresnel and bending, leaving exactly 1/4 against unit incident radiance.
    let mut r = Renderer::new(16, 16).expect("GPU");
    for hardware in [false, true] {
        r.hardware_rt = hardware;
        for scale in [1., 1000.] {
            let mut s = receiver();
            s.extra_lights.clear();
            // The analytic ground emits half the horizon radiance.
            s.environment = (Vec3::splat(2.), Vec3::splat(2.));
            s.materials[0] = Material {
                ior: 1.,
                ..Material::glass(Vec3::splat(0.5), 0.)
            };
            s.meters_per_unit = 1. / scale;
            s.camera = Camera::lens(v3(0., scale, 0.), Vec3::ZERO, 50., 0.);
            let mut back = s.objects[0].clone();
            for p in &mut s.objects[0].mesh.positions {
                *p = *p * scale;
            }
            for p in &mut back.mesh.positions {
                p.y = -0.001;
                *p = *p * scale;
            }
            for t in &mut back.mesh.indices {
                t.swap(1, 2);
            }
            back.mesh.normals.fill(-Vec3::Y);
            s.objects.push(back);
            r.set_scene(&s, &s.prepare());
            r.trace(8, 4, true, 64);
            let mean = r.linear_beauty().chunks_exact(4).map(|p| p[0]).sum::<f32>() / 256.;
            eprintln!("scale={scale}, hardware={hardware}, transmitted {mean}");
            assert!(
                (mean - 0.25).abs() < 0.001,
                "scale={scale}, hardware={hardware}, transmitted {mean}"
            );
        }
    }
}

#[test]
fn dispersive_glass_reflects_the_full_fresnel_spectrum_on_each_ray() {
    // A black backing isolates the first interface. At near-normal incidence
    // reflection has the same direction for every wavelength, even though
    // the red and blue Fresnel factors differ.
    let mut s = receiver();
    s.camera = Camera::lens(v3(0., 1., 0.), Vec3::ZERO, 300., 0.);
    s.extra_lights.clear();
    s.environment = (Vec3::splat(1.), Vec3::splat(1.));
    s.materials[0] = Material {
        dispersion: 0.5,
        ..Material::glass(Vec3::ZERO, 0.)
    };
    let mut r = Renderer::new(64, 64).expect("GPU");
    r.set_scene(&s, &s.prepare());
    r.trace(16, 2, true, 0);
    let f0 = [1.48f32, 1.50, 1.52].map(|ior| ((ior - 1.) / (ior + 1.)).powi(2));
    let mut count = 0;
    let mut energy = [0.; 3];
    let mut error = 0.;
    for pixel in r.linear_beauty().chunks_exact(4) {
        let total = pixel[0] + pixel[1] + pixel[2];
        if total <= 0. {
            continue;
        }
        count += 1;
        for i in 0..3 {
            energy[i] += pixel[i] / 4096.;
            error += (pixel[i] / total - f0[i] / f0.iter().sum::<f32>()).abs();
        }
    }
    let mae = error / (count * 3) as f32;
    eprintln!("reflections {count}, normalized RGB error {mae}, energy {energy:?}");
    assert!(count > 200 && mae < 0.001);
    for (measured, target) in energy.into_iter().zip(f0) {
        assert!((measured / target - 1.).abs() < 0.1);
    }
}

#[test]
fn subsurface_absorption_uses_the_refracted_distance_through_a_slab() {
    let mut s = receiver();
    s.extra_lights.clear();
    s.world.hdri = Some(pm_studio::environment::EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(1.); 32],
        ..Default::default()
    });
    // Red mostly comes from paths that cross the thin slab without a collision,
    // and their share follows the distance inside.
    const THICK: f32 = 0.1;
    const FREE_PATHS: f32 = 0.3;
    s.materials[0] = Material {
        subsurface: THICK / FREE_PATHS,
        specular: 0.,
        ior: 1.5,
        ..Material::dielectric(v3(0.02, 0.25, 0.25), 0.)
    };
    let mut bottom = s.objects[0].clone();
    for p in &mut bottom.mesh.positions {
        p.y = -THICK;
    }
    for t in &mut bottom.mesh.indices {
        t.swap(1, 2);
    }
    bottom.mesh.normals.fill(-Vec3::Y);
    s.objects.push(bottom);
    let mut r = Renderer::new(24, 24).expect("GPU");
    let theta = std::f32::consts::FRAC_PI_3;
    let [across, aslant] = [0., theta].map(|theta: f32| {
        s.camera = Camera::lens(v3(theta.sin(), theta.cos(), 0.), Vec3::ZERO, 400., 0.);
        r.set_scene(&s, &s.prepare());
        r.trace(512, 4, true, 0);
        r.linear_beauty().chunks_exact(4).map(|p| p[0]).sum::<f32>() / 576.
    });
    let cos_inside = (1. - (theta.sin() / 1.5).powi(2)).sqrt();
    let expected = (FREE_PATHS * (1. - 1. / cos_inside)).exp();
    eprintln!("slab red {across} across, {aslant} aslant, expected {expected} of it");
    assert!((aslant / across - expected).abs() < 0.03);
}

#[test]
fn grazing_mirror_photons_follow_the_same_fresnel_curve_as_camera_rays() {
    // The vertical panel adds a reflected sun at the same elevation as
    // the direct sun. Their irradiance ratio is the mirror reflectance.
    let mut s = receiver();
    s.camera = Camera::lens(v3(0.3, 0.8, 0.), v3(0.3, 0., 0.), 100., 0.);
    let cosine = 0.3f32;
    let toward = v3(cosine, (1. - cosine * cosine).sqrt(), 0.);
    let radius = 0.01f32;
    let unit = 1. / (std::f32::consts::PI * radius.sin().powi(2));
    s.extra_lights = vec![GpuLight::sun(toward, radius, Vec3::splat(unit))];
    let mut panel = s.objects[0].clone();
    panel.material = 1;
    for p in &mut panel.mesh.positions {
        *p = v3(0., 1.5 - 0.375 * p.x, p.z);
    }
    panel.mesh.normals.fill(v3(1., 0., 0.));
    let f0 = 0.1f32;
    s.materials.push(Material::metal(Vec3::splat(f0), 0.002));
    s.objects.push(panel);
    let mut r = Renderer::new(64, 32).expect("GPU");
    r.set_scene(&s, &s.prepare());
    r.set_precomputed_caustics(true);
    r.trace(32, 4, true, 1000000);
    let mean = r.linear_beauty().chunks_exact(4).map(|p| p[0]).sum::<f32>() / 2048.;
    let reflected = mean / (toward.y * 0.7 / std::f32::consts::PI) - 1.;
    let expected = f0 + (1. - f0) * (1. - cosine).powi(5);
    eprintln!("grazing reflected/direct {reflected}, Fresnel {expected}");
    assert!((reflected - expected).abs() < 0.035);

    // The same panel made of very weakly dispersive black glass reflects
    // all wavelengths along the same ray. Independent wavelength choices
    // must not leave red/green/blue speckles across that reflection.
    s.materials[1] = Material {
        dispersion: 0.001,
        ..Material::glass(Vec3::ZERO, 0.002)
    };
    r.set_scene(&s, &s.prepare());
    r.trace(32, 4, true, 1000000);
    let image = r.linear_beauty();
    let spread = image
        .chunks_exact(4)
        .map(|p| (p[0] - p[2]).abs())
        .sum::<f32>()
        / 2048.;
    let mean = image.chunks_exact(4).map(|p| p[1]).sum::<f32>() / 2048.;
    let reflected = mean / (toward.y * 0.7 / std::f32::consts::PI) - 1.;
    let ct = (1. - (1. - cosine * cosine) / 1.5f32.powi(2)).sqrt();
    let rs = (cosine - 1.5 * ct) / (cosine + 1.5 * ct);
    let rp = (1.5 * cosine - ct) / (1.5 * cosine + ct);
    let expected = 0.5 * (rs * rs + rp * rp);
    eprintln!("glass reflected/direct {reflected}, Fresnel {expected}, R-B error {spread}");
    assert!((reflected - expected).abs() < 0.035 && spread < 0.0001);
}

#[test]
fn softbox_rim_sampling_preserves_power_at_low_sample_counts() {
    // A distant square is nearly a constant Lambertian integrand apart
    // from the diffuser's rim. Its area-weighted smoothstep integrates
    // to a + 0.3 (1-a)^2, with a the half-width of the flat region.
    let mut s = receiver();
    s.extra_lights.clear();
    s.camera = Camera::lens(Vec3::Y, Vec3::ZERO, 70., 0.);
    let distance = 50f32;
    let area = 4. * (0.82 + 0.3 * 0.18 * 0.18);
    s.lights.push(Softbox {
        center: v3(0., distance, 0.),
        u: v3(1., 0., 0.),
        v: v3(0., 0., 1.),
        radiance: Vec3::splat(std::f32::consts::PI * distance * distance / area),
    });
    let mut r = Renderer::new(48, 32).expect("GPU");
    // Shearing a panel preserves its area and diffuser profile.
    for shear in [0., 0.8] {
        s.lights[0].v.x = shear;
        r.set_scene(&s, &s.prepare());
        r.trace(8, 2, true, 0);
        let image = r.linear_beauty();
        let count = 48. * 32.;
        let mean = image.chunks_exact(4).map(|p| p[0]).sum::<f32>() / count;
        let mse = image
            .chunks_exact(4)
            .map(|p| (p[0] - 0.7).powi(2))
            .sum::<f32>()
            / count;
        eprintln!(
            "8-ray softbox shear {shear}, mean {mean}, RMS {}",
            mse.sqrt()
        );
        assert!((mean - 0.7).abs() < 0.007);
        assert!(mse.sqrt() < 0.035);
    }
}

#[test]
fn reflected_softbox_uses_the_panels_own_coordinates() {
    let mut s = receiver();
    s.extra_lights.clear();
    s.camera = Camera::lens(Vec3::Y, Vec3::ZERO, 1000., 0.);
    s.materials[0] = Material::metal(Vec3::splat(1.), 0.002);
    // The centre ray reaches u=v=0.6 on this parallelogram, well inside
    // the flat diffuser. An orthogonal projection would put it outside.
    s.lights.push(Softbox {
        center: v3(-1.08, 2., -0.6),
        u: v3(1., 0., 0.),
        v: v3(0.8, 0., 1.),
        radiance: Vec3::splat(1.),
    });
    let mut r = Renderer::new(16, 16).expect("GPU");
    r.set_scene(&s, &s.prepare());
    r.trace(16, 2, true, 0);
    let mean = r
        .linear_beauty()
        .chunks_exact(4)
        .map(|px| px[0])
        .sum::<f32>()
        / 256.;
    eprintln!("sheared panel reflection {mean}");
    assert!((mean - 1.).abs() < 0.01);
}

#[test]
fn a_diagonal_receiver_keeps_the_full_projected_photon_footprint() {
    // When all three normal components are equal, the corner columns
    // of a 3x3 projected filter can lie two depth cells from its centre.
    let mut s = receiver();
    let n = v3(-1., 1., -1.).normalize();
    for p in &mut s.objects[0].mesh.positions {
        p.y = p.x + p.z;
    }
    s.objects[0].mesh.normals.fill(n);
    let mut sheet = s.objects[0].clone();
    for p in &mut sheet.mesh.positions {
        p.y += 2.;
    }
    sheet.material = 1;
    s.objects.push(sheet);
    s.materials.push(Material {
        ior: 1.,
        ..Material::glass(Vec3::splat(1.), 0.)
    });
    s.camera = Camera::lens(n, Vec3::ZERO, 32., 0.);
    let mut r = Renderer::new(64, 48).expect("GPU");
    r.set_scene(&s, &s.prepare());
    r.set_precomputed_caustics(true);
    r.trace(16, 4, true, 1000000);
    let mean = r.linear_beauty().chunks_exact(4).map(|p| p[0]).sum::<f32>() / (64. * 48.);
    let target = n.y * 0.7 / std::f32::consts::PI;
    eprintln!("diagonal receiver {mean} vs {target}");
    assert!((mean / target - 1.).abs() < 0.035);
}

fn receiver_below_glass_slab() -> Scene {
    let mut s = receiver();
    s.camera = Camera::lens(v3(0., 0.8, 0.), Vec3::ZERO, 60., 0.);
    s.materials.push(Material {
        ior: 1.,
        ..Material::glass(Vec3::splat(1.), 0.)
    });
    for height in [2., 1.] {
        let mut face = s.objects[0].clone();
        face.material = 1;
        for p in &mut face.mesh.positions {
            p.y = height;
        }
        if height == 1. {
            for t in &mut face.mesh.indices {
                t.swap(1, 2);
            }
            face.mesh.normals.fill(-Vec3::Y);
        }
        s.objects.push(face);
    }
    s
}

fn set_absorbing_glass(glass: &mut pm_studio::scene::GpuMaterial) {
    for map in &mut glass.physical_maps {
        map.info[0] = -1.;
    }
    glass.imported[0] = [1.; 4];
    glass.imported[2] = [0.25, 0.5, 1., 1.];
    glass.imported[3][0] = 1.;
    glass.imported[5][3] = 1.;
}

#[test]
fn glass_denoising_guide_tracks_absorption_inside_the_pane() {
    let mut s = receiver_below_glass_slab();
    s.camera = Camera::lens(v3(0., 3., 0.), Vec3::ZERO, 300., 0.);
    s.extra_lights.clear();
    s.materials[0].emission = Vec3::splat(1.);
    let mut p = s.prepare();
    set_absorbing_glass(&mut p.materials[1]);
    let mut r = Renderer::new(16, 16).expect("GPU");
    for hardware in [false, true] {
        r.hardware_rt = hardware;
        r.set_scene(&s, &p);
        r.trace(8, 4, true, 0);
        r.finish_with_layers(&|color, _, albedo, _| {
            let i = (8 * 16 + 8) * 4;
            eprintln!(
                "pane hardware {hardware}: image {:?}, guide {:?}",
                &color[i..i + 3],
                &albedo[i..i + 3]
            );
            for (c, expected) in [0.25, 0.5, 1.].into_iter().enumerate() {
                assert!((color[i + c] - expected).abs() < 0.001);
                assert!((albedo[i + c] - expected).abs() < 0.001);
            }
            Ok(())
        });
    }
}

#[test]
fn caustic_glass_respects_volume_absorption_and_surface_coverage() {
    // The camera stays below a horizontal pane. Only light paths cross
    // the glass. Unit index eliminates Fresnel and focusing.
    let s = receiver_below_glass_slab();
    let mut r = Renderer::new(24, 24).expect("GPU");
    // Measure the first diffuse arrival only. A partially transmissive
    // sheet also reflects some of the floor's light back onto the floor.
    r.sampling_policy.diffuse_bounces = 1;
    let mut worst = 0f32;
    for (casts, coverage, transmission, target) in [
        (true, 1., 1., [0.25, 0.5, 1.]),
        // Each of the two interfaces passes three quarters of the light.
        (true, 1., 0.75, [0.140625, 0.28125, 0.5625]),
        (true, 0., 1., [1.; 3]),
        (false, 1., 1., [1.; 3]),
    ] {
        let mut p = s.prepare();
        let glass = &mut p.materials[1];
        set_absorbing_glass(glass);
        glass.extra[2] = coverage;
        glass.spec[3] = transmission;
        if !casts {
            glass.policy[1] = (glass.policy[1] as u32 & !1) as f32;
        }
        r.set_scene(&s, &p);
        r.set_precomputed_caustics(true);
        r.trace(32, 5, true, 1000000);
        let image = r.linear_beauty();
        let gain = [0, 1, 2].map(|i| {
            image.chunks_exact(4).map(|px| px[i]).sum::<f32>() * std::f32::consts::PI
                / (0.7 * 24. * 24.)
        });
        eprintln!("caustic gain {gain:?}, expected {target:?}");
        for (actual, expected) in gain.into_iter().zip(target) {
            assert!(actual.is_finite());
            worst = worst.max((actual - expected).abs());
        }
    }
    assert!(worst < 0.04, "worst energy error {worst}");
}

#[test]
fn narrow_spot_on_a_large_emitter_preserves_energy_without_speckles() {
    // From this small patch the entire 4 degree beam fits inside the bulb.
    // Integrate 2*cos(theta)*smoothstep(outer,inner,cos(theta)) over d(cos).
    let outer = 4_f32.to_radians().cos();
    let inner = 3.8_f32.to_radians().cos();
    let width = inner - outer;
    let expected = 0.7 * 100. * (1. - inner * inner + width * (outer + 0.7 * width));
    let mut s = receiver();
    s.camera = Camera::lens(v3(0., 0.5, 0.), Vec3::ZERO, 45., 0.);
    let mut r = Renderer::new(24, 24).expect("GPU");
    for hardware in [false, true] {
        r.hardware_rt = hardware;
        for x in [0., 2.5] {
            s.extra_lights = vec![GpuLight::spot(
                v3(x, 3., 0.), 1.5, -Vec3::Y, outer, inner, Vec3::splat(100.),
            )];
            r.set_scene(&s, &s.prepare());
            r.trace(16, 2, true, 1000000);
            let pixels = r.linear_beauty();
            let target = if x == 0. { expected } else { 0. };
            let mean = pixels.chunks_exact(4).map(|px| px[0]).sum::<f32>() / (24. * 24.);
            let rms = (pixels.chunks_exact(4)
                .map(|px| (px[0] - target).powi(2)).sum::<f32>() / (24. * 24.)).sqrt();
            eprintln!("spot hardware={hardware}, x={x}, expected={target}, mean={mean}, rms={rms}");
            // Moving the bulb sideways leaves the beam parallel to the
            // normal, but none of those directions can hit the emitter.
            assert!(rms < if x == 0. { 0.03 } else { 1e-5 });
        }
    }
}

#[test]
fn a_partial_spot_beam_agrees_with_the_visible_solid_angle() {
    // The lamp centre is (radius, height, 0). A direction at polar angle
    // theta intersects it iff cos(phi) >= height/radius * tan(theta/2).
    // Integrate the visible fraction of each ring on a diffuse receiver.
    let (radius, height) = (2.5, 3.);
    let outer = 35_f32.to_radians().cos();
    let inner = 31_f32.to_radians().cos();
    let step = (1. - outer) / 4096.;
    let mut expected = 0.;
    for i in 0..4096 {
        let c = outer + (i as f32 + 0.5) * step;
        let edge = height / radius * ((1. - c) / (1. + c)).sqrt();
        let visible = edge.acos() / std::f32::consts::PI;
        let t = ((c - outer) / (inner - outer)).min(1.);
        expected += 2. * 0.7 * c * visible * t * t * (3. - 2. * t) * step;
    }
    let mut s = receiver();
    s.camera = Camera::lens(Vec3::Y * 0.05, Vec3::ZERO, 2400., 0.);
    s.extra_lights = vec![GpuLight::spot(
        v3(radius, height, 0.), radius, -Vec3::Y, outer, inner, Vec3::splat(1.),
    )];
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.set_scene(&s, &s.prepare());
    r.trace(64, 2, true, 1000000);
    let actual = r.linear_beauty().chunks_exact(4).map(|px| px[0]).sum::<f32>() / (24. * 24.);
    eprintln!("partial beam {actual}, expected {expected}");
    assert!((actual - expected).abs() < 0.01 * expected);
}

#[test]
fn motion_shadow_switch_only_affects_the_edited_panel() {
    let mut s = receiver();
    s.camera = Camera::lens(Vec3::Y * 0.5, Vec3::ZERO, 50., 0.);
    let mut blocker = s.objects[0].clone();
    for p in &mut blocker.mesh.positions {
        p.y = 1.;
    }
    blocker.material = 1;
    s.materials.push(Material::dielectric(Vec3::ZERO, 1.));
    s.objects.push(blocker);
    let panel = |x, color| GpuLight::from(&Softbox {
        center: v3(x, 3., 0.),
        u: v3(0.5, 0., 0.),
        v: v3(0., 0., 0.5),
        radiance: color,
    });
    let red = panel(-1., v3(1., 0., 0.));
    let green = panel(1., Vec3::Y);
    let mut r = Renderer::new(16, 16).expect("GPU");
    r.resampled_gi = false;
    // Keep count, geometry and kind fixed, including when returning to the
    // cached all-shadow-casting pipeline after a single lamp was edited.
    for off in [false, true, false] {
        s.extra_lights = vec![red, if off { green.without_shadows() } else { green }];
        r.set_scene(&s, &s.prepare());
        r.trace_instant_neural(4, 2, 1000, true);
        let mean = r.linear_beauty().chunks_exact(4)
            .fold(Vec3::ZERO, |sum, p| sum + v3(p[0], p[1], p[2])) / 256.;
        assert!(mean.x < 1e-5 && mean.z < 1e-5, "{mean:?}");
        assert!(if off { mean.y > 0.005 } else { mean.y < 1e-5 }, "{mean:?}");
    }
}

#[test]
fn disabling_direct_shadows_keeps_the_unblocked_light_level() {
    let mut s = receiver();
    s.camera = Camera::lens(Vec3::Y * 0.5, Vec3::ZERO, 50., 0.);
    let mut blocker = s.objects[0].clone();
    for p in &mut blocker.mesh.positions {
        p.y = 1.;
    }
    blocker.material = 1;
    s.materials.push(Material {
        specular: 0.,
        ..Material::dielectric(Vec3::ZERO, 1.)
    });
    let mut r = Renderer::new(16, 16).expect("GPU");
    let mut measure = |scene: &Scene| {
        r.set_scene(scene, &scene.prepare());
        r.trace(64, 2, true, 1000000);
        r.linear_beauty().chunks_exact(4).map(|p| p[0]).sum::<f32>() / 256.
    };
    let white = Vec3::splat(1.);
    for light in [
        GpuLight {
            pos: [0., 3., 0., 0.], u: [1., 0., 0., 4.],
            v: [0., 0., 1., 0.], radiance: [1., 1., 1., 0.],
        },
        GpuLight::sphere(Vec3::Y * 3., 0.5, white),
        GpuLight::sphere(Vec3::Y * 3., 1.9, white),
        GpuLight::spot(Vec3::Y * 3., 0.5, -Vec3::Y, 0.9, 0.95, white),
        GpuLight::sun(Vec3::Y, 0.1, white),
    ] {
        s.extra_lights = vec![light];
        s.objects.truncate(1);
        let clear = measure(&s);
        s.objects.push(blocker.clone());
        let blocked = measure(&s);
        s.extra_lights[0] = light.without_shadows();
        let unshadowed = measure(&s);
        s.objects.truncate(1);
        let clear_off = measure(&s);
        eprintln!("kind={} clear={clear} blocked={blocked} unshadowed={unshadowed} clear_off={clear_off}", light.pos[3]);
        assert!(clear > 0.001 && blocked < 1e-5 && (clear - unshadowed).abs() < 0.02 * clear);
        assert!((clear - clear_off).abs() < 0.02 * clear);
    }
}

#[test]
fn finite_bulb_range_applies_to_reflected_rays_and_caustics() {
    // Every point on the receiver lies beyond the light's cut-off.
    // A large angular radius makes the BSDF-hit estimator significant.
    let mut s = receiver();
    s.camera = Camera::lens(v3(0., 0.5, 0.), Vec3::ZERO, 60., 0.);
    let mut lamp = GpuLight::sphere(v3(0., 3., 0.), 1.5, Vec3::splat(1.));
    lamp.u[1] = 2.5;
    s.extra_lights = vec![lamp];
    let mut r = Renderer::new(24, 24).expect("GPU");
    let mut measure = |scene: &Scene| {
        r.set_scene(scene, &scene.prepare());
        r.set_precomputed_caustics(true);
        r.trace(64, 4, true, 1000000);
        r.linear_beauty().chunks_exact(4).map(|p| p[0]).sum::<f32>() / (24. * 24.)
    };
    let direct = measure(&s);
    let mut face = s.objects[0].clone();
    face.material = 1;
    for p in &mut face.mesh.positions {
        p.y = 1.;
    }
    s.objects.push(face);
    s.materials.push(Material {
        ior: 1.,
        ..Material::glass(Vec3::splat(1.), 0.)
    });
    let through = measure(&s);
    eprintln!("outside light range, direct {direct}, through pane {through}");
    assert!(direct.abs() < 1e-5 && through.abs() < 1e-5);
}

#[test]
fn an_uncovered_shadow_sample_carries_no_glass_tint() {
    // This thin filter is below the photon threshold. Its uncovered half
    // transmits white and its covered half transmits 25% of the tint.
    let mut s = receiver();
    s.camera = Camera::lens(v3(0., 0.5, 0.), Vec3::ZERO, 60., 0.);
    let mut filter = s.objects[0].clone();
    filter.material = 1;
    for p in &mut filter.mesh.positions {
        p.y = 1.;
    }
    s.objects.push(filter);
    s.materials.push(Material {
        ior: 1.,
        transmission: 0.25,
        ..Material::glass(v3(0.25, 0.5, 1.), 0.)
    });
    let mut p = s.prepare();
    p.materials[1].extra[2] = 0.5;
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.sampling_policy.diffuse_bounces = 1;
    r.set_scene(&s, &p);
    r.trace(16, 2, true, 64);
    let image = r.linear_beauty();
    let gain = [0, 1, 2].map(|i| {
        image.chunks_exact(4).map(|px| px[i]).sum::<f32>() * std::f32::consts::PI
            / (0.7 * 24. * 24.)
    });
    eprintln!("half-covered filter {gain:?}");
    for (actual, expected) in gain.into_iter().zip([0.53125, 0.5625, 0.625]) {
        assert!((actual - expected).abs() < 0.01);
    }
}

#[test]
fn sunlight_caustics_include_extinction_on_both_sides_of_a_pane() {
    let mut s = receiver();
    s.camera = Camera::lens(v3(0., 0.3, 0.), Vec3::ZERO, 60., 0.);
    let mut pane = s.objects[0].clone();
    pane.material = 1;
    for p in &mut pane.mesh.positions {
        p.y = 1.5;
    }
    s.objects.push(pane);
    s.materials.push(Material {
        ior: 1.,
        ..Material::glass(Vec3::splat(1.), 0.)
    });
    // Both half-unit absorbers transmit 50%. The upper one lies beyond
    // the artificial launch plane used to sample the distant sun.
    for y in [0.9, 20.] {
        s.world.volumes.push(Volume {
            shape: VolumeShape::Box,
            center: v3(0., y, 0.),
            size: v3(4., 0.25, 4.),
            density: 2. * std::f32::consts::LN_2,
            color: Vec3::ZERO,
            anisotropy: 0.,
        });
    }
    let mut r = Renderer::new(24, 24).expect("GPU");
    r.set_scene(&s, &s.prepare());
    r.set_precomputed_caustics(true);
    r.trace(32, 4, true, 1000000);
    let gain = r
        .linear_beauty()
        .chunks_exact(4)
        .map(|px| px[0])
        .sum::<f32>()
        * std::f32::consts::PI
        / (0.7 * 24. * 24.);
    eprintln!("caustic fog transmission {gain}");
    assert!((gain - 0.25).abs() < 0.01);
}

#[test]
fn a_glass_metal_blend_matches_the_weighted_interfaces() {
    // Transmission applies to the dielectric fraction. With full
    // transmission there is no diffuse substrate at any metal fraction.
    let mut scene = receiver();
    scene.camera = Camera::lens(v3(0., 1., 0.), Vec3::ZERO, 300., 0.);
    let mut renderer = Renderer::new(24, 24).expect("GPU");
    let mut worst = 0.0_f32;
    for angle in [0.0f32, 0.7] {
        scene.extra_lights = vec![GpuLight::sun(
            v3(angle.sin(), angle.cos(), 0.),
            0.15,
            Vec3::splat(1.),
        )];
        let mut measure = |metallic| {
            scene.materials[0] = Material {
                metallic,
                ..Material::glass(v3(0.9, 0.6, 0.3), 0.23)
            };
            renderer.set_scene(&scene, &scene.prepare());
            renderer.caustics = false;
            renderer.trace(256, 2, true, 0);
            let mut mean = [0.; 3];
            for p in renderer.linear_beauty().chunks_exact(4) {
                for c in 0..3 {
                    mean[c] += p[c] / (24. * 24.);
                }
            }
            mean
        };
        let metal = measure(1.);
        let glass = measure(0.);
        for amount in [0.25, 0.5, 0.75] {
            let blend = measure(amount);
            let target =
                std::array::from_fn::<_, 3, _>(|i| glass[i] * (1. - amount) + metal[i] * amount);
            eprintln!("angle {angle}, metal {amount}: blend {blend:?} vs {target:?}");
            for i in 0..3 {
                let tolerance = 0.0002 + 0.03 * target[i];
                worst = worst.max((blend[i] - target[i]).abs() / tolerance);
            }
        }
    }
    assert!(worst < 1., "mixed interface error {worst} times tolerance");
}

#[test]
fn mixed_glass_samples_fresnel_independently_of_surface_selection() {
    // Blue sees only the 50% dielectric area. The other half is red
    // metal, and transmitted blue is absorbed by the red glass tint.
    let mut s = receiver();
    s.camera = Camera::lens(v3(0., 1., 0.), Vec3::ZERO, 300., 0.);
    s.environment = (Vec3::splat(1.), Vec3::splat(1.));
    s.extra_lights = vec![GpuLight::sun(Vec3::Y, 0.05, Vec3::ZERO)];
    s.materials[0] = Material {
        metallic: 0.5,
        ior: 2.,
        ..Material::glass(v3(1., 0., 0.), 0.005)
    };
    let mut r = Renderer::new(24, 24).expect("GPU");
    for (dispersion, count, tolerance) in [(0., 256, 0.01), (0.5, 64, 0.017), (0.5, 1536, 0.002)] {
        s.materials[0].dispersion = dispersion;
        r.set_scene(&s, &s.prepare());
        r.caustics = true;
        r.set_precomputed_caustics(true);
        r.trace(count, 2, true, 0);
        let index = 2. + 0.04 * dispersion;
        let target = 0.5 * ((index - 1.) / (index + 1.)).powi(2);
        let mut energy = 0.;
        let mut error = 0.;
        for pixel in r.linear_beauty().chunks_exact(4) {
            energy += pixel[2] / 576.;
            error += (pixel[2] - target).powi(2) / 576.;
        }
        eprintln!(
            "mixed blue, dispersion {dispersion}: {energy} vs {target}, RMS {}",
            error.sqrt()
        );
        assert!((energy - target).abs() < 0.003 && error.sqrt() < tolerance);
    }
}

#[test]
fn frosted_glass_spreads_a_line_along_the_authored_tangent() {
    // A 34 mm slit one metre behind glass. At near-normal incidence,
    // the small-angle width of the transmitted GGX slope distribution
    // is approximately roughness² * (1 ± k) * (1 - 1 / IOR).
    let mut s = receiver();
    s.extra_lights.clear();
    s.camera = Camera::lens(v3(0., 1., 0.), Vec3::ZERO, 2400., 0.);
    s.objects[0].mesh.uvs = vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
    let mut slit = s.objects[0].clone();
    slit.material = 1;
    for p in &mut slit.mesh.positions {
        p.x = 0.017 * p.x.signum();
        p.y = -1.;
    }
    s.objects.push(slit);
    s.materials[0] = Material::glass(Vec3::splat(1.), 0.3);
    s.materials.push(Material {
        emission: Vec3::splat(1.),
        specular: 0.,
        ..Material::dielectric(Vec3::ZERO, 1.)
    });
    let mut r = Renderer::new(16, 16).expect("GPU");
    for hardware in [false, true] {
        r.hardware_rt = hardware;
        let mut values = vec![];
        for k in [0.8, 0., -0.8] {
            s.materials[0].anisotropy = k;
            r.set_scene(&s, &s.prepare());
            r.trace(256, 2, true, 0);
            let pixels = r.linear_beauty();
            let mean = pixels.chunks_exact(4).map(|p| p[0]).sum::<f32>() / 256.;
            values.push(mean);
        }
        eprintln!("slit throughput, hardware {hardware}: {values:?}");
        assert!(values[0] < 0.36 && (0.4..0.56).contains(&values[1]) && values[2] > 0.8);
    }
}

#[test]
fn moving_highlight_through_frosted_glass_converges_at_fixed_cost() {
    // Nearly parallel rays. A luminous slit moves behind a rough pane.
    // The first-interface reference integrates the GGX distribution at
    // normal incidence, refracting each facet by Snell's law.
    let mut s = receiver();
    s.extra_lights.clear();
    s.camera = Camera::lens(v3(0., 1., 0.), Vec3::ZERO, 24000., 0.);
    s.materials[0] = Material::glass(Vec3::splat(1.), 0.3);
    s.materials.push(Material {
        emission: Vec3::splat(1.),
        specular: 0.,
        ..Material::dielectric(Vec3::ZERO, 1.)
    });
    let mut slit = s.objects[0].clone();
    slit.material = 1;
    s.objects.push(slit);
    let mut r = Renderer::new(24, 24).expect("GPU");
    let mut previous = vec![];
    let mut error = 0.;
    let mut flicker = 0.;
    let mut bias = 0.;
    for frame in 0..9 {
        let offset = (frame as f32 - 4.) * 0.0125;
        for (i, p) in s.objects[1].mesh.positions.iter_mut().enumerate() {
            p.x = offset + if i == 1 || i == 2 { 0.017 } else { -0.017 };
            p.y = -1.;
        }
        r.set_scene(&s, &s.prepare());
        r.trace(64, 2, true, 0);
        let mut expected = 0.;
        for sample in 0..8192 {
            let u = (sample as f32 + 0.5) / 8192.;
            let slope = 0.09 * (u / (1. - u)).sqrt();
            let c = (1. + slope * slope).sqrt().recip();
            let ct = (1. - (1. - c * c) / 2.25).sqrt();
            let rs = (c - 1.5 * ct) / (c + 1.5 * ct);
            let rp = (1.5 * c - ct) / (1.5 * c + ct);
            let radius = (ct - c / 1.5) * slope * c / (1. / 1.5 + (ct - c / 1.5) * c);
            let arc = |x: f32| (x / radius).clamp(-1., 1.).asin();
            expected += (1. - 0.5 * (rs * rs + rp * rp))
                * (arc(offset + 0.017) - arc(offset - 0.017))
                / (std::f32::consts::PI * 8192.);
        }
        let residual: Vec<_> = r
            .linear_beauty()
            .chunks_exact(4)
            .map(|p| p[0] - expected)
            .collect();
        for (i, &e) in residual.iter().enumerate() {
            error += e * e;
            bias += e;
            if frame > 0 {
                let change: f32 = e - previous[i];
                flicker += change * change;
            }
        }
        previous = residual;
    }
    let rms = (error / (9. * 576.)).sqrt();
    let temporal = (flicker / (8. * 576.)).sqrt();
    let mean = bias / (9. * 576.);
    eprintln!("sliding slit RMS {rms}, temporal {temporal}, bias {mean}");
    assert!(rms < 0.04 && temporal < 0.05 && mean.abs() < 0.004);
}

#[test]
fn a_double_sided_thin_sheet_has_no_inside_critical_angle() {
    // A zero-thickness glTF pane has air on both sides. At 60 degrees
    // reversing its winding must not turn refraction into total reflection.
    let mut s = receiver();
    s.extra_lights.clear();
    s.camera = Camera::lens(v3(3f32.sqrt(), 1., 0.), Vec3::ZERO, 600., 0.);
    s.materials[0] = Material::glass(v3(0.25, 0.5, 1.), 0.);
    s.materials.push(Material {
        emission: Vec3::splat(1.),
        specular: 0.,
        ..Material::dielectric(Vec3::ZERO, 1.)
    });
    let mut wall = s.objects[0].clone();
    wall.material = 1;
    for p in &mut wall.mesh.positions {
        p.y = -0.5;
    }
    s.objects.push(wall);
    let mut r = Renderer::new(16, 16).expect("GPU");
    let mut worst = 0f32;
    for back in [false, true] {
        if back {
            for t in &mut s.objects[0].mesh.indices {
                t.swap(1, 2);
            }
            s.objects[0].mesh.normals.fill(-Vec3::Y);
        }
        for dispersion in [0., 0.5] {
            s.materials[0].dispersion = dispersion;
            let mut p = s.prepare();
            let pane = &mut p.materials[0];
            pane.policy[1] = (pane.policy[1] as u32 | 4) as f32;
            // Use the same zero thickness that marks a thin imported pane.
            set_absorbing_glass(pane);
            pane.imported[3][0] = 0.;
            r.set_scene(&s, &p);
            r.trace(192, 2, true, 0);
            let mut rgb = [0.; 3];
            for pixel in r.linear_beauty().chunks_exact(4) {
                for c in 0..3 {
                    rgb[c] += pixel[c] / 256.;
                }
            }
            eprintln!("back {back}, dispersion {dispersion}: {rgb:?}");
            for c in 0..3 {
                let eta = 1.5 + dispersion * 0.04 * (c as f32 - 1.);
                let ct = (1. - 0.75 / (eta * eta)).sqrt();
                let rs = (0.5 - eta * ct) / (0.5 + eta * ct);
                let rp = (0.5 * eta - ct) / (0.5 * eta + ct);
                let expected = [0.25, 0.5, 1.][c] * (1. - 0.5 * (rs * rs + rp * rp));
                worst = worst.max((rgb[c] - expected).abs());
            }
        }
    }
    assert!(worst < 0.005, "worst sheet transmission error {worst}");
}

#[test]
fn direct_shadows_respect_absorption_between_glass_interfaces() {
    // Only the direct shadow ray visits this slab. Isolate attenuation
    // from bending and Fresnel loss with a unit index of refraction.
    let mut r = Renderer::new(16, 16).expect("GPU");
    r.sampling_policy.diffuse_bounces = 1;
    let mut worst = 0f32;
    for (thickness, transmission, coverage) in [
        (1., 1., 1.),
        (0.5, 0.25, 1.),
        (0.25, 0.5, 0.5),
        (1., 1., 0.),
    ] {
        let mut s = receiver_below_glass_slab();
        for p in &mut s.objects[1].mesh.positions {
            p.y = 1. + thickness;
        }
        let mut p = s.prepare();
        let glass = &mut p.materials[1];
        set_absorbing_glass(glass);
        glass.extra[2] = coverage;
        glass.spec[3] = transmission;
        for hardware in [false, true] {
            r.hardware_rt = hardware;
            r.set_scene(&s, &p);
            r.caustics = false;
            r.trace(8, 2, true, 0);
            let image = r.linear_beauty();
            let gain = [0, 1, 2].map(|i| {
                image.chunks_exact(4).map(|px| px[i]).sum::<f32>() * std::f32::consts::PI
                    / (0.7 * 16. * 16.)
            });
            // Holes at entry stay white. The exit's coverage is independent.
            let hole = 1. - coverage;
            let clear = coverage * transmission;
            let target =
                [0.25f32, 0.5, 1.].map(|t| (hole + clear * t.powf(thickness)) * (hole + clear));
            eprintln!("shadow, hardware {hardware}, height {thickness}: {gain:?} vs {target:?}");
            for (actual, expected) in gain.into_iter().zip(target) {
                assert!(actual.is_finite());
                worst = worst.max((actual - expected).abs());
            }
        }
    }
    assert!(worst < 0.003, "worst absorber error {worst}");
}

#[test]
fn a_clear_half_sheet_does_not_add_light_at_its_projected_edge() {
    // Direct sunlight on the open half and photons under the unit-index
    // sheet must meet without an energy jump. Shift the edge across cells.
    let mut s = receiver();
    s.shadow_catcher = true;
    s.backdrop = Vec3::splat(0.5);
    s.camera = Camera::lens(v3(0., 0.8, 0.), Vec3::ZERO, 24., 0.);
    s.materials[0] = Material {
        ior: 1.,
        ..Material::glass(Vec3::splat(1.), 0.)
    };
    let mut r = Renderer::new(96, 64).expect("GPU");
    for shift in [-0.093, 0., 0.072] {
        for (i, p) in s.objects[0].mesh.positions.iter_mut().enumerate() {
            if i == 1 || i == 2 {
                p.x = shift;
            }
            p.y = 1.;
        }
        r.set_scene(&s, &s.prepare());
        r.set_precomputed_caustics(true);
        r.trace(64, 4, true, 1_000_000);
        // Check the raw matte. Clipping to white hides light leaking
        // beyond the edge. At this height one pixel spans 0.8 / 64 m.
        r.finish_with_layers(&|_, shade, _, _| {
            let k = (48. + shift * 64. / 0.8).round() as usize;
            let mut excess = 0.;
            let mut square = 0.;
            for x in k - 16..k + 16 {
                let column = (8..56).map(|y| shade[(y * 96 + x) * 4]).sum::<f32>() / 48.;
                excess += column - 1.;
                square += (column - 1.).powi(2);
            }
            let rms = (square / 32.).sqrt();
            eprintln!("sheet edge at {shift}, excess {excess} pixels, RMS {rms}");
            assert!(excess.abs() < 0.5 && rms < 0.11);
            Ok(())
        });
    }
}

#[test]
fn a_larger_diffuse_floor_does_not_amplify_a_glass_focus() {
    // A ball lens of radius 0.6 and IOR 1.5 focuses axial sunlight
    // 0.9 from its centre. Keep the camera below the lens and integrate
    // the same central disk as the receiver grows outside the frame.
    let mut scene = receiver();
    scene.camera = Camera::lens(Vec3::Y * 0.25, Vec3::ZERO, 12., 0.);
    scene.materials.push(Material::glass(Vec3::splat(1.), 0.));
    scene.objects.push(Object {
        mesh: pm_studio::mesh::sphere(Vec3::Y * 0.9, 0.6, 64, 128),
        material: 1,
    });
    let mut renderer = Renderer::new(80, 80).expect("GPU");
    renderer.set_precomputed_caustics(true);
    let mut reference = None;
    for extent in [1.1, 4., 6., 8.] {
        for p in &mut scene.objects[0].mesh.positions {
            p.x = p.x.signum() * extent;
            p.z = p.z.signum() * extent;
        }
        renderer.set_scene(&scene, &scene.prepare());
        renderer.trace(16, 4, true, 1_000_000);
        // The 0.5-wide film covers 80 pixels, so 24 pixels span 0.15.
        let energy = renderer
            .linear_beauty()
            .chunks_exact(4)
            .enumerate()
            .filter(|(i, _)| {
                let x = (i % 80) as f32 - 39.5;
                let y = (i / 80) as f32 - 39.5;
                x * x + y * y < 24. * 24.
            })
            .map(|(_, p)| p[0])
            .sum::<f32>()
            / 160_f32.powi(2);
        let gain = energy / *reference.get_or_insert(energy);
        eprintln!("floor half-width {extent}, focused energy {energy}, gain {gain}");
        assert!((gain - 1.).abs() < 0.03);
    }
}

#[test]
fn moving_shutter_samples_the_visible_bulb_at_fixed_cost() {
    // At normal incidence cos(theta) dOmega is uniform on the projected
    // direction disk. The bulb at 2 m has radius 0.1 in that disk. An edge
    // at (x,1) clips it along u = x*sqrt((1-v²)/(1+x²)). Integrate the
    // exposed strip to the circle crossing at v. The camera covers 0.5 mm.
    let mut s = receiver();
    s.camera = Camera::lens(Vec3::Y * 0.05, Vec3::ZERO, 2400., 0.);
    s.extra_lights = vec![GpuLight::sphere(Vec3::Y * 2., 0.2, Vec3::splat(100.))];
    let mut flag = s.objects[0].clone();
    flag.material = 1;
    for point in &mut flag.mesh.positions {
        point.y = 1.;
    }
    s.materials.push(Material {
        specular: 0.,
        ..Material::dielectric(Vec3::ZERO, 1.)
    });
    s.objects.push(flag);

    let mut r = Renderer::new(24, 24).expect("GPU");
    let mut previous = vec![0.; 24 * 24];
    let mut spatial = 0.;
    let mut motion = 0.;
    for (step, x) in [-0.08_f32, -0.04, 0., 0.04, 0.08].into_iter().enumerate() {
        for j in [1, 2] {
            s.objects[1].mesh.positions[j].x = x;
        }
        r.set_scene(&s, &s.prepare());
        r.trace(64, 3, true, 1_000_000);
        let radius = 0.1;
        let q = x.abs() / (1. + x * x).sqrt();
        let v = ((radius * radius - q * q) / (1. - q * q)).sqrt();
        let fraction =
            ((v / radius).asin() - q * v.asin() / (radius * radius)) / std::f32::consts::PI;
        let expected = if x < 0. { 1. - fraction } else { fraction };
        let image = r.linear_beauty();
        assert_eq!(image.len(), 24 * 24 * 4);
        let mut mean = 0.;
        for (last, pixel) in previous.iter_mut().zip(image.chunks_exact(4)) {
            let error = pixel[0] / 0.7 - expected;
            mean += error;
            spatial += error * error;
            if step > 0 {
                motion += (error - *last).powi(2);
            }
            *last = error;
        }
        assert!(
            (mean / 576.).abs() < 0.01,
            "shutter {x}, mean error {}",
            mean / 576.
        );
    }
    let rms = (spatial / (576. * 5.)).sqrt();
    let delta = (motion / (576. * 4.)).sqrt();
    eprintln!("bulb visibility RMS {rms}, frame change RMS {delta}");
    assert!(rms < 0.024 && delta < 0.032);
}

#[test]
fn polished_wall_reflects_a_moving_bulb_onto_the_floor_once() {
    // An almost black Lambertian floor isolates the first return from a
    // vertical glossy reflector. Independent camera paths resolve this
    // broad reflection even without a photon map. Enabling the map should
    // preserve that energy for both a finite lamp and a narrow sun.
    let mut s = receiver();
    s.camera = Camera::lens(v3(0.48, 0.65, 0.), v3(0.48, 0., 0.), 50., 0.);
    s.materials[0].base = Vec3::splat(0.01);
    for p in &mut s.objects[0].mesh.positions {
        p.x = 0.8 + 0.2 * p.x;
        p.z *= 0.25;
    }
    let mut wall = s.objects[0].clone();
    wall.material = 1;
    for p in &mut wall.mesh.positions {
        *p = v3(0., 1.6 - p.x, p.z);
    }
    wall.mesh.normals.fill(v3(1., 0., 0.));
    s.materials.push(Material::metal(Vec3::splat(1.), 0.22));
    s.objects.push(wall);
    let mut r = Renderer::new(48, 48).expect("GPU");
    r.set_precomputed_caustics(true);
    let bulb = |x| GpuLight::sphere(v3(x, 1.25, 0.), 0.12, Vec3::splat(1. / 0.12_f32.powi(2)));
    let sun = GpuLight::sun(
        v3(0.8, 0.6, 0.),
        0.01,
        Vec3::splat(1. / 0.01_f32.sin().powi(2)),
    );
    for light in [bulb(0.35), bulb(0.6), bulb(0.85), sun] {
        s.extra_lights = vec![light];
        r.set_scene(&s, &s.prepare());
        assert!(r.caustics);
        let mut measure = |photons| {
            r.caustics_enabled = photons;
            r.trace(256, 4, true, 1_000_000);
            r.linear_beauty()
                .chunks_exact(4)
                .map(|p| f64::from(p[0]))
                .sum::<f64>()
                / (48. * 48.)
        };
        let paths = measure(false);
        let combined = measure(true);
        let gain = combined / paths;
        eprintln!(
            "light {:?}, path {paths}, combined {combined}, gain {gain}",
            light.pos
        );
        assert!(paths > 0.006 && (gain - 1.).abs() < 0.04);
    }
}

fn reflected_rgb(r: &mut Renderer, s: &Scene) -> Vec3 {
    r.set_scene(s, &s.prepare());
    r.caustics = false;
    r.trace(128, 3, true, 1000);
    let a = r.linear_beauty();
    a.chunks_exact(4)
        .fold(Vec3::ZERO, |sum, p| sum + v3(p[0], p[1], p[2]))
        / (a.len() / 4) as f32
}

#[test]
fn moving_explicit_light_preserves_the_other_reflection() {
    // A moving red bulb fully covers the green one at x=0, crosses its
    // rim at x=.2, then clears it. Neither bulb casts a shadow on the other.
    let mut s = receiver();
    s.camera = Camera::lens(Vec3::Y * 0.1, Vec3::ZERO, 2400., 0.);
    let mut r = Renderer::new(16, 16).expect("GPU");
    let green = GpuLight::sphere(Vec3::Y * 2., 0.3, Vec3::Y);
    for roughness in [1., 0.2, 0.075, 0.05] {
        if roughness < 1. {
            s.materials[0] = Material::metal(Vec3::splat(1.), roughness);
        }
        s.extra_lights = vec![green];
        let alone = reflected_rgb(&mut r, &s).y;
        // Lambert: albedo * sin²(angular radius). GGX at normal incidence:
        // the cap contains nearly all the mirror lobe and about 78% at .2.
        let expected = if roughness == 1. {
            0.7 * (0.3_f32 / 2.).powi(2)
        } else {
            let tan_half = 0.15 / (1. + (1. - 0.15_f32.powi(2)).sqrt());
            tan_half.powi(2) / (tan_half.powi(2) + roughness.powi(4))
        };
        assert!((alone / expected - 1.).abs() < 0.01, "{roughness}, {alone}");
        for x in [0., 0.2, 0.4] {
            let red = GpuLight::sphere(v3(x, 1., 0.), 0.2, v3(1., 0., 0.));
            s.extra_lights = vec![red, green];
            let both = reflected_rgb(&mut r, &s);
            assert!(
                (both.y / alone - 1.).abs() < 0.005 && (x != 0. || both.x > alone * 0.95),
                "roughness {roughness}, x {x}, alone {alone}, both {both:?}"
            );
        }
        // Coincident bulbs in the light tree each have their own selection
        // probabilities. Every bulb contributes once, even at equal depth.
        s.extra_lights = vec![green; 9];
        let group = reflected_rgb(&mut r, &s).y;
        assert!(
            (group / (9. * alone) - 1.).abs() < 0.015,
            "{roughness}, {alone}, {group}"
        );
    }
}

#[test]
fn motion_reflections_follow_light_kind_edits_at_constant_count() {
    let mut s = receiver();
    s.materials[0] = Material::metal(Vec3::splat(1.), 0.02);
    s.camera = Camera::lens(Vec3::Y * 0.1, Vec3::ZERO, 2400., 0.);
    let panel = Softbox {
        center: Vec3::Y,
        u: v3(0.5, 0., 0.),
        v: v3(0., 0., 0.5),
        radiance: v3(1., 0., 0.),
    };
    // A second panel stays outside the mirror's field of view throughout.
    s.lights.push(Softbox { center: v3(3., 1., 0.), ..panel });
    let mut r = Renderer::new(16, 16).expect("GPU");
    r.resampled_gi = false;
    let mut check = |s: &Scene, expected: Vec3| {
        r.set_scene(s, &s.prepare());
        r.caustics = false;
        r.trace_instant_neural(4, 3, 1000, true);
        let pixels = r.linear_beauty();
        let mean = pixels.chunks_exact(4)
            .fold(Vec3::ZERO, |sum, p| sum + v3(p[0], p[1], p[2]))
            / (pixels.len() / 4) as f32;
        assert!((mean - expected).length() < 0.01, "{mean:?} vs {expected:?}");
    };
    s.extra_lights.clear();
    s.lights.push(panel);
    check(&s, panel.radiance);
    s.lights.pop();
    let blue = v3(0., 0., 1.);
    s.extra_lights.push(GpuLight::sphere(Vec3::Y, 0.2, Vec3::Y));
    check(&s, Vec3::Y);
    s.extra_lights[0] = GpuLight::spot(Vec3::Y, 0.2, -Vec3::Y, 0.9, 0.95, blue);
    check(&s, blue);
    s.extra_lights[0] = GpuLight::sun(Vec3::Y, 0.15, Vec3::splat(1.));
    check(&s, Vec3::splat(1.));
    s.extra_lights.clear();
    s.lights.push(panel);
    check(&s, panel.radiance);
}

#[test]
fn overlapping_lights_keep_their_own_visibility_through_fog() {
    // The mirror sees a red bulb, a green spot and a blue sun in line.
    // Only the two farther lights pass through half a metre of black fog.
    let mut s = receiver();
    s.materials[0] = Material::metal(Vec3::splat(1.), 0.02);
    s.camera = Camera::lens(Vec3::Y * 0.1, Vec3::ZERO, 2400., 0.);
    s.world.volumes.push(Volume {
        shape: VolumeShape::Box,
        center: v3(0., 1.4, 0.),
        size: v3(10., 0.25, 10.),
        density: 0.8,
        color: Vec3::ZERO,
        anisotropy: 0.,
    });
    s.extra_lights = vec![
        GpuLight::sun(Vec3::Y, 0.15, v3(0., 0., 1.)),
        GpuLight::spot(Vec3::Y * 2., 0.3, -Vec3::Y, 0.9, 0.95, Vec3::Y),
        GpuLight::sphere(Vec3::Y * 0.8, 0.2, v3(1., 0., 0.)),
    ];
    let mut r = Renderer::new(16, 16).expect("GPU");
    let tr = (-0.8_f32 * 0.5).exp();
    let check = |actual: Vec3, expected: Vec3| {
        assert!(
            (actual - expected).length() < 0.01,
            "actual {actual:?}, expected {expected:?}"
        );
    };
    check(reflected_rgb(&mut r, &s), v3(1., tr, tr));
    s.extra_lights.reverse();
    r.hardware_rt = false;
    check(reflected_rgb(&mut r, &s), v3(1., tr, tr));
    // Exercise the spatial hierarchy as well as the small-rig loop.
    for x in 2..8 {
        s.extra_lights
            .push(GpuLight::sphere(v3(x as f32, 1., 0.), 0.1, Vec3::Y));
    }
    check(reflected_rgb(&mut r, &s), v3(1., tr, tr));
    // Even in a mixed rig, the unlit side of a panel terminates the
    // reflection. The bulb in front of the panel remains visible.
    s.lights.push(Softbox {
        center: v3(0., 1.1, 0.),
        u: v3(2., 0., 0.),
        v: v3(0., 0., -2.),
        radiance: Vec3::splat(4.),
    });
    check(reflected_rgb(&mut r, &s), v3(1., 0., 0.));
    s.lights[0].v = -s.lights[0].v;
    check(reflected_rgb(&mut r, &s), v3(5., 4., 4.));
    s.lights.clear();
    // A real opaque surface still cuts off both farther emitters.
    let mut flag = s.objects[0].clone();
    flag.material = 1;
    for p in &mut flag.mesh.positions {
        p.y = 1.1;
    }
    s.materials.push(Material {
        specular: 0.,
        ..Material::dielectric(Vec3::ZERO, 1.)
    });
    s.objects.push(flag);
    check(reflected_rgb(&mut r, &s), v3(1., 0., 0.));
}

fn reflection_quad(center: Vec3, u: Vec3, v: Vec3, material: usize) -> Object {
    Object {
        material,
        mesh: Mesh {
            positions: vec![
                center - u - v,
                center + u - v,
                center + u + v,
                center - u + v,
            ],
            normals: vec![u.cross(v).normalize(); 4],
            uvs: vec![[0., 0.]; 4],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        },
    }
}

fn folded_highlight(mesh_light: bool) {
    // A glass sheet at 45 degrees sends the camera ray along +X. A second,
    // rough metal sheet turns it toward a narrow light along +Z. Removing
    // the glass and reflecting the eye across its plane gives the same view
    // of the metal, apart from the glass Fresnel factor.
    let mut scene = receiver();
    scene.extra_lights.clear();
    let metal = v3(4., 0., 0.);
    let pane = reflection_quad(Vec3::ZERO, v3(1., 0., -1.), Vec3::Y, 1);
    scene.objects = vec![reflection_quad(metal, v3(1., 0., 1.), Vec3::Y, 0)];
    scene.materials = vec![
        Material::metal(Vec3::splat(1.), 0.2),
        Material::glass(Vec3::splat(1.), 0.),
        Material {
            emission: Vec3::splat(1.),
            specular: 0.,
            ..Material::dielectric(Vec3::ZERO, 1.)
        },
    ];
    let mut r = Renderer::new(32, 32).expect("GPU");
    // Read linear RGB before reconstruction, on the same twofold Native
    // sampling scale used for glass. Only the direct control uses 128 spp.
    let mut measure = |scene: &Scene, folded| {
        r.set_scene(scene, &scene.prepare());
        r.caustics = false;
        r.instant_cycles = folded;
        r.trace(if folded { 2 } else { 128 }, 4, true, 64);
        let pixels = r.linear_beauty();
        assert!(pixels.iter().all(|v| v.is_finite()));
        pixels.chunks_exact(4).map(|p| p[0]).sum::<f32>() / 1024.
    };
    // Unpolarized air/glass Fresnel at 45 degrees, IOR 1.5.
    const F: f32 = 0.05023991;
    let mut previous = None;
    for offset in [0.4, 0.16, 0., -0.16, -0.4] {
        let center = v3(4. + offset, 0., 4.);
        let u = v3(-0.08, 0., 0.);
        let v = Vec3::Y;
        scene.objects.truncate(1);
        if mesh_light {
            scene.objects.push(reflection_quad(center, u, v, 2));
        } else {
            scene.lights = vec![Softbox {
                center,
                u,
                v,
                radiance: Vec3::splat(1.),
            }];
        }
        scene.camera = Camera::lens(-metal, metal, 24000., 0.);
        let direct = measure(&scene, false);
        scene.objects.push(pane.clone());
        scene.camera = Camera::lens(v3(0., 0., 4.), Vec3::ZERO, 24000., 0.);
        let reflected = measure(&scene, true) / F;
        let error = reflected - direct;
        let change: f32 = error - previous.unwrap_or(error);
        assert!(
            direct > 0.025 && error.abs() < 0.015 && change.abs() < 0.02,
            "mesh {mesh_light}, offset {offset}, direct {direct}, reflected {reflected}, change error {change}"
        );
        previous = Some(error);
    }
}

#[test]
fn a_moving_softbox_is_counted_once_in_a_second_reflection() {
    folded_highlight(false);
}

#[test]
fn a_moving_emissive_mesh_is_visible_in_a_second_reflection() {
    folded_highlight(true);
}

#[test]
fn a_thin_softbox_moves_smoothly_in_a_second_reflection() {
    // Parallel camera and softbox planes, separated by 12 units along
    // the folded optical path. Two 45-degree turns reverse horizontal motion.
    let mut scene = receiver();
    scene.extra_lights.clear();
    scene.materials = vec![
        Material::glass(Vec3::splat(1.), 0.),
        Material::metal(Vec3::splat(1.), 0.08),
    ];
    scene.objects = vec![
        reflection_quad(Vec3::ZERO, v3(2., 0., -2.), Vec3::Y * 2., 0),
        reflection_quad(v3(4., 0., 0.), v3(2., 0., 2.), Vec3::Y * 2., 1),
    ];
    scene.camera = Camera::lens(v3(0., 0., 4.), Vec3::ZERO, 72., 0.);
    let mut r = Renderer::new(64, 48).expect("GPU");
    r.instant_cycles = true;

    // At 72 mm on a 24 mm high sensor, 1/8 unit at this distance
    // moves by 1.5 pixels. Track the raw centroid across two seeds.
    let mut previous: Option<f32> = None;
    let mut squared_error = 0.;
    for step in -3..=3 {
        scene.lights = vec![Softbox {
            center: v3(4. + step as f32 * 0.125, 0., 4.),
            u: v3(-0.045, 0., 0.),
            v: v3(0.55, 1.45, 0.),
            radiance: Vec3::splat(1.),
        }];
        r.set_scene(&scene, &scene.prepare());
        r.caustics = false;
        let mut measure = |seed| {
            r.set_time_seed(seed);
            r.trace(2, 4, true, 64);
            let frame = r.linear_beauty();
            assert!(frame.iter().all(|x| x.is_finite()));
            let mut energy = 0.;
            let mut moment = 0.;
            for (i, pixel) in frame.chunks_exact(4).enumerate() {
                energy += pixel[0];
                moment += pixel[0] * (i % 64) as f32;
            }
            (moment / energy, energy)
        };
        let (a, ea) = measure(0);
        let (b, eb) = measure(187);
        let x = (a + b) * 0.5;
        assert!(
            (ea / eb - 1.).abs() < 0.07,
            "step {step}, flux {ea} vs {eb}"
        );
        if let Some(last) = previous {
            let delta = last - x;
            squared_error += (delta - 1.5).powi(2);
        }
        previous = Some(x);
    }

    let rms = (squared_error / 6.).sqrt();
    assert!(rms < 0.12, "highlight motion RMS error {rms} px");

    // Widen the panel so it covers almost the entire GGX lobe.
    // At roughness .02 the squared slope width is only 1.6e-7.
    scene.materials[1] = Material::metal(Vec3::splat(1.), 0.02);
    scene.camera = Camera::lens(v3(0., 0., 4.), Vec3::ZERO, 24000., 0.);
    scene.lights[0].center = v3(4., 0., 4.);
    scene.lights[0].u = v3(-0.4, 0., 0.);
    r.set_scene(&scene, &scene.prepare());
    r.caustics = false;
    r.trace(2, 4, true, 64);
    let mean = r.linear_beauty().chunks_exact(4).map(|p| p[0]).sum::<f32>() / (64. * 48.);
    // Unpolarized glass Fresnel at 45 degrees and IOR 1.5.
    let ratio = mean / 0.05023991;
    assert!((ratio - 1.).abs() < 0.015, "near-mirror radiance {ratio}");
}
