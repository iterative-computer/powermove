//! Run explicitly on a Metal-enabled OIDN install; CPU-only builders skip.
#![cfg(feature = "oidn")]
use pm_studio::oidn::{Backend, Denoiser, DevicePreference, Quality};
fn metal() -> Option<Denoiser> {
    match Denoiser::new_with_device(DevicePreference::Metal) {
        Ok(d) => Some(d),
        Err(error) => {
            assert!(
                std::env::var_os("PM_STUDIO_REQUIRE_METAL").is_none(),
                "{error}"
            );
            eprintln!("SKIP Metal denoiser: {error}");
            None
        }
    }
}
#[test]
fn metal_cpu_picture_tolerance_rebinding_and_padded_channels() {
    let Some(gpu) = metal() else {
        return;
    };
    let cpu = Denoiser::new_with_device(DevicePreference::Cpu).unwrap();
    assert_eq!(
        Denoiser::new_with_device(DevicePreference::Auto)
            .unwrap()
            .backend(),
        Backend::Metal,
        "automatic selection did not prefer an available Metal device"
    );
    for (w, h, stride, half, quality) in [
        (97, 65, 4, false, Quality::High),
        (513, 257, 5, true, Quality::Balanced),
        (97, 65, 4, true, Quality::Fast),
    ] {
        let mut state = 19u32;
        let input: Vec<f32> = (0..w * h)
            .flat_map(|i| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = (state >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
                let base = if i % w < w / 2 { 0.3 } else { 1.2 };
                let mut p = vec![
                    base + 0.2 * noise,
                    base * 0.8 + 0.15 * noise,
                    base * 0.6 + 0.1 * noise,
                    0.25,
                ];
                if stride == 5 {
                    p.push(0.875);
                }
                p
            })
            .collect();
        let albedo: Vec<f32> = (0..w * h)
            .flat_map(|i| {
                let v = if i % w < w / 2 { 0.3 } else { 1.2 };
                let mut p = vec![v, v * 0.8, v * 0.6, 0.];
                if stride == 5 {
                    p.push(0.);
                }
                p
            })
            .collect();
        let normal: Vec<f32> = (0..w * h)
            .flat_map(|_| {
                let mut p = vec![0., 0., 1., 0.];
                if stride == 5 {
                    p.push(0.);
                }
                p
            })
            .collect();
        let mut a = input.clone();
        let mut b = input.clone();
        for (d, c) in [(&gpu, &mut a), (&cpu, &mut b)] {
            d.set_quality(quality);
            d.set_half_resolution_guides(half);
            d.run(c, &albedo, &normal, stride, w, h).unwrap();
        }
        assert_eq!(gpu.backend(), Backend::Metal);
        assert_eq!(gpu.timings().backend, Backend::Metal);
        assert_eq!(cpu.backend(), Backend::Cpu);
        let display = |v: f32| v.max(0.) / (1. + v.max(0.));
        let mut differences: Vec<f32> = a
            .chunks_exact(stride)
            .zip(b.chunks_exact(stride))
            .flat_map(|(a, b)| (0..3).map(move |i| (display(a[i]) - display(b[i])).abs()))
            .collect();
        let rms =
            (differences.iter().map(|d| d * d).sum::<f32>() / differences.len() as f32).sqrt();
        differences.sort_by(f32::total_cmp);
        let p99 = differences[differences.len() * 99 / 100];
        println!(
            "OIDN_DEVICE_TOLERANCE {w}x{h} half={half} rms={rms} p99={p99} metal={:?} cpu={:?}",
            gpu.timings(),
            cpu.timings()
        );
        assert!(rms < 0.003 && p99 < 0.01, "CPU/Metal picture mismatch");
        assert!(
            a.chunks_exact(stride)
                .all(|p| p[3] == 0.25 && (stride == 4 || p[4] == 0.875))
        );
    }
}
#[test]
fn cancelled_metal_frame_keeps_original_and_next_frame_renders() {
    use std::sync::atomic::AtomicU64;
    let Some(gpu) = metal() else {
        return;
    };
    let (w, h) = (96, 64);
    let input: Vec<f32> = (0..w * h)
        .flat_map(|i| [0.4 + 0.1 * (i % 3) as f32, 0.3, 0.2, 0.75])
        .collect();
    let albedo = vec![0.5; w * h * 4];
    let normal: Vec<f32> = (0..w * h).flat_map(|_| [0., 0., 1., 0.]).collect();
    let mut out = input.clone();
    let revision = AtomicU64::new(2);
    assert!(
        gpu.run_interruptible(&mut out, &albedo, &normal, 4, w, h, Some((&revision, 1)))
            .is_err()
    );
    assert_eq!(out, input);
    gpu.run(&mut out, &albedo, &normal, 4, w, h).unwrap();
    assert_eq!(gpu.backend(), Backend::Metal);
    let fresh = metal().unwrap();
    let mut expected = input;
    fresh.run(&mut expected, &albedo, &normal, 4, w, h).unwrap();
    assert!(out.iter().zip(expected).all(|(a, b)| (a - b).abs() < 1e-6));
}

#[test]
fn stable_multi_layer_metal_filters_match_fresh_filters_after_input_and_crop_changes() {
    let Some(reused) = metal() else { return };
    let (w, h, stride) = (768, 512, 4);
    let albedo = vec![0.5; w * h * stride];
    let normal: Vec<f32> = (0..w * h).flat_map(|_| [0., 0., 1., 0.]).collect();
    for phase in 0..3 {
        let right = 500 + if phase == 2 { 8 } else { 0 };
        let color: Vec<f32> = (0..w * h)
            .flat_map(|i| {
                let x = i % w;
                let y = i / w;
                if (220..right).contains(&x) && (160..350).contains(&y) {
                    [
                        0.5 + (i % 13) as f32 * 0.005 + phase as f32 * 0.03,
                        0.3,
                        0.2,
                        0.25,
                    ]
                } else {
                    [0., 0., 0., 0.25]
                }
            })
            .collect();
        let shade: Vec<f32> = (0..w * h)
            .flat_map(|i| {
                let v = 0.7 + ((i + phase) % 17) as f32 * 0.005;
                [v, v, v, 0.75]
            })
            .collect();
        let mut actual = [color.clone(), shade.clone()];
        let mut expected = [color, shade];
        let fresh = metal().unwrap();
        for (d, images) in [(&reused, &mut actual), (&fresh, &mut expected)] {
            d.set_quality(Quality::Balanced);
            d.set_half_resolution_guides(true);
            let (a, b) = images.split_at_mut(1);
            d.run_layers_interruptible(
                &mut [&mut a[0], &mut b[0]],
                &albedo,
                &normal,
                stride,
                w,
                h,
                None,
            )
            .unwrap();
        }
        for (layer, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
            let max = actual
                .iter()
                .zip(expected)
                .map(|(a, b)| (a - b).abs())
                .fold(0f32, f32::max);
            assert!(
                max < 1e-6,
                "stale layer/filter binding, phase={phase} layer={layer}: {max}"
            );
            assert!(
                actual
                    .chunks_exact(stride)
                    .all(|p| p[3] == if layer == 0 { 0.25 } else { 0.75 })
            );
        }
        assert_eq!(reused.backend(), Backend::Metal);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn native_export_keeps_single_pixel_emission_and_edge_coverage() {
    use pm_studio::{
        gpu::Renderer,
        math::{Vec3, v3},
        mesh::Mesh,
        scene::{self, Camera, Material, Object},
    };
    if metal().is_none() {
        return;
    }
    // At this distance and focal length the image is exactly 20 × 10 units.
    // Shift a one-pixel luminous strip by a quarter pixel horizontally.
    let mut r = Renderer::new(128, 64).unwrap();
    let mut scene = scene::preset("hero", "blue", 0.).unwrap();
    scene.camera = Camera::lens(v3(0., 0., 10.), Vec3::ZERO, 24., 0.);
    scene.lights.clear();
    scene.environment = (Vec3::ZERO, Vec3::ZERO);
    scene.shadow_catcher = false;
    let pixel = 10. / 64.;
    let (left, right) = (0.25 * pixel, 1.25 * pixel);
    scene.objects = vec![Object {
        mesh: Mesh {
            positions: vec![
                v3(left, -3., 0.),
                v3(right, -3., 0.),
                v3(right, 3., 0.),
                v3(left, 3., 0.),
            ],
            normals: vec![v3(0., 0., 1.); 4],
            uvs: vec![[0., 0.]; 4],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        },
        material: 0,
    }];
    scene.materials = vec![Material {
        emission: v3(0.5, 0., 0.),
        specular: 0.,
        ..Material::dielectric(Vec3::ZERO, 0.6)
    }];
    r.set_scene(&scene, &scene.prepare());
    r.set_void(None);
    for salt in [0, 91] {
        r.set_time_seed(salt);
        let (rgba, _) = r.render_instant_cycles(1, 3, Quality::Fast).unwrap();
        for row in rgba.chunks_exact(128 * 4).skip(18).take(28) {
            assert_eq!(&row[63 * 4..64 * 4], &[0; 4]);
            assert_eq!(&row[66 * 4..67 * 4], &[0; 4]);
            for (x, alpha) in [(64, 191u8), (65, 64)] {
                let p = &row[x * 4..x * 4 + 4];
                assert!(p[3].abs_diff(alpha) <= 1, "coverage {p:?}");
                assert!(p[0] > alpha / 2 && p[1] < 2 && p[2] < 2, "emission {p:?}");
            }
        }
    }

    // The same lettering over a solid key should exchange linear energy with
    // its immediate neighbours. A transparent layer above must never do so.
    let mut backing = scene.objects[0].clone();
    for p in &mut backing.mesh.positions {
        p.x = if p.x < pixel { -12. } else { 12. };
        p.z = -0.1;
    }
    backing.material = 1;
    scene.materials.push(Material {
        emission: Vec3::ZERO,
        ..scene.materials[0]
    });
    scene.objects.push(backing);
    r.set_scene(&scene, &scene.prepare());
    r.set_void(None);
    let (filtered, _) = r.render_instant_cycles(1, 3, Quality::Fast).unwrap();
    r.set_pixel_filter(pm_studio::film::PixelFilter::Box)
        .unwrap();
    let (unfiltered, _) = r.render_instant_cycles(1, 3, Quality::Fast).unwrap();
    let red = |pixels: &[u8], x: usize| pixels[(32 * 128 + x) * 4];
    assert_eq!(red(&unfiltered, 63), 0);
    assert!(red(&filtered, 63) > 0);
    assert!(red(&filtered, 64) < red(&unfiltered, 64));
    assert_eq!(red(&filtered, 62), 0);
    assert_eq!(red(&filtered, 67), 0);

    // A narrow backlit marking moves inside a single pixel. Its energy
    // should favour the closer neighbour and reverse as it crosses centre.
    if r.uses_hardware_rt() {
        r.set_pixel_filter(Default::default()).unwrap();
        for (offset, near, far) in [(0., 63, 65), (0.625, 65, 63)] {
            for (i, p) in scene.objects[0].mesh.positions.iter_mut().enumerate() {
                p.x = pixel * (offset + if i == 1 || i == 2 { 0.375 } else { 0. });
            }
            r.set_scene(&scene, &scene.prepare());
            r.set_void(None);
            let (frame, _) = r.render_instant_cycles(1, 3, Quality::Fast).unwrap();
            assert!(red(&frame, near) > red(&frame, far), "stroke at {offset}");
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn native_droplet_guides_count_defocused_emission_once() {
    use pm_studio::{
        gpu::Renderer,
        math::{Vec3, v3},
        mesh::Mesh,
        scene::{self, Camera, Material, Object},
    };
    if metal().is_none() {
        return;
    }
    let mut s = scene::preset("hero", "blue", 0.).unwrap();
    s.shadow_catcher = true;
    s.lights.clear();
    s.environment = (Vec3::ZERO, Vec3::ZERO);
    s.camera = Camera::lens(v3(0., 200., 100.), v3(0., 200., 0.), 48., 2.);
    s.camera.focus = Some(v3(0., 200., -100.));
    s.objects = vec![Object {
        mesh: Mesh {
            positions: vec![
                v3(-100., 100., 0.), v3(100., 100., 0.),
                v3(100., 300., 0.), v3(-100., 300., 0.),
            ],
            normals: vec![v3(0., 0., 1.); 4],
            uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        },
        material: 0,
    }];
    // With no reflective layer, perturbing the normals cannot change
    // the radiance of this uniform, self-lit surface.
    s.materials = vec![Material {
        specular: 0.,
        emission: Vec3::splat(0.3),
        ..Material::dielectric(Vec3::ZERO, 1.)
    }];
    let mut r = Renderer::new(96, 64).expect("GPU");
    let mut brightness = |r: &mut Renderer, amount| {
        s.materials[0].droplets = amount;
        r.set_scene(&s, &s.prepare());
        let frame = r.render_instant_cycles(1, 3, Quality::High).unwrap().0;
        frame.chunks_exact(4).map(|p| p[0] as f32).sum::<f32>() / (96. * 64.)
    };
    let dry = brightness(&mut r, 0.);
    let wet = brightness(&mut r, 0.55);
    assert!(dry > 50. && (wet - dry).abs() < 1., "wet {wet}, dry {dry}");
    r.hardware_rt = false;
    let software = brightness(&mut r, 0.55);
    assert!((software - dry).abs() < 1., "software {software}, dry {dry}");
}

#[cfg(target_os = "macos")]
#[test]
fn native_glass_reflects_dome_light_from_the_floor() {
    use pm_studio::{
        gpu::Renderer,
        math::{Vec3, v3},
        mesh::Mesh,
        scene::{self, Camera, Material, Object},
    };
    if metal().is_none() {
        return;
    }
    // The black tint removes transmission. The centre ray sees only a
    // reflection of the floor, which is lit by a uniform dome without lamps.
    let mut s = scene::preset("hero", "blue", 0.).unwrap();
    s.camera = Camera::lens(v3(0., 2.5, 4.), v3(0., 1.5, 0.), 70., 0.);
    s.lights.clear();
    s.shadow_catcher = true;
    s.backdrop = Vec3::ZERO;
    s.exposure = 1.;
    s.environment = (Vec3::splat(2.), Vec3::splat(2.));
    s.materials = vec![Material::glass(Vec3::ZERO, 0.)];
    s.objects = vec![Object {
        mesh: Mesh {
            positions: vec![
                v3(-2., 0.2, 0.), v3(2., 0.2, 0.),
                v3(2., 2.8, 0.), v3(-2., 2.8, 0.),
            ],
            normals: vec![v3(0., 0., 1.); 4],
            uvs: vec![[0., 0.]; 4],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        },
        material: 0,
    }];
    let mut r = Renderer::new(96, 64).expect("GPU");
    r.set_scene(&s, &s.prepare());
    let pixels = r.render_instant_cycles(2, 4, Quality::High).unwrap().0;
    let mean = (24..40)
        .flat_map(|y| (32..64).map(move |x| (y * 96 + x) * 4))
        .map(|i| pixels[i] as f32)
        .sum::<f32>() / (16. * 32.);
    assert!((25.0..70.0).contains(&mean), "glass reflection {mean}");
}

#[cfg(target_os = "macos")]
/// In an evenly grey world clear glass is invisible, whether or not it parts
/// colours, also where one ball mirrors the other.
#[test]
fn colour_splitting_glass_reflected_in_glass_keeps_its_brightness() {
    use pm_studio::{
        environment::EnvironmentMap,
        gpu::Renderer,
        math::{Vec3, v3},
        mesh,
        scene::{self, Camera, Material, Object},
    };
    if metal().is_none() {
        return;
    }
    let (w, h) = (192u32, 96u32);
    let mut r = Renderer::new(w, h).unwrap();
    let mut scene = scene::preset("hero", "blue", 0.).unwrap();
    scene.camera = Camera::lens(v3(0., 0., 6.), Vec3::ZERO, 60., 0.);
    scene.lights.clear();
    scene.shadow_catcher = false;
    scene.world.hdri = Some(EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(0.25); 32],
        ..Default::default()
    });
    scene.materials = vec![Material::glass(Vec3::splat(1.), 0.)];
    scene.objects = [-0.52, 0.52]
        .map(|x| Object { mesh: mesh::sphere(v3(x, 0., 0.), 0.5, 64, 128), material: 0 })
        .into();
    let mut view = |dispersion: f32| {
        scene.materials[0].dispersion = dispersion;
        r.set_scene(&scene, &scene.prepare());
        r.set_void(None);
        r.render_instant_cycles(4, 8, Quality::High).unwrap().0
    };
    let (plain, parted) = (view(0.), view(1.));
    let difference = |channel: usize| {
        let pixels = plain.chunks_exact(4).zip(parted.chunks_exact(4));
        let glass = pixels.filter(|(p, _)| p[3] == 255).collect::<Vec<_>>();
        assert!(glass.len() > 2000);
        glass.iter().map(|(a, b)| f64::from(b[channel]) - f64::from(a[channel])).sum::<f64>() / glass.len() as f64
    };
    for channel in 0..3 {
        let d = difference(channel);
        assert!(d.abs() < 1., "channel {channel} changed by {d}");
    }
}

#[test]
fn defocused_native_edge_matches_display_compositing() {
    use pm_studio::{
        gpu::Renderer,
        math::{Vec3, v3},
        mesh::Mesh,
        scene::{self, Camera, Material, Object},
    };
    if metal().is_none() {
        return;
    }
    // A black flag halfway to the focal plane cuts the aperture in half.
    // Its coverage can be measured independently by rendering over transparency.
    let mut s = scene::preset("hero", "blue", 0.).unwrap();
    s.camera = Camera::lens(v3(0., 200., 100.), v3(0., 200., 0.), 48., 2.);
    s.camera.focus = Some(v3(0., 200., -100.));
    s.lights.clear();
    s.environment = (Vec3::ZERO, Vec3::ZERO);
    s.backdrop = Vec3::splat(0.9);
    s.objects = vec![Object {
        mesh: Mesh {
            positions: vec![
                v3(-100., 100., 0.), v3(0., 100., 0.),
                v3(0., 300., 0.), v3(-100., 300., 0.),
            ],
            normals: vec![v3(0., 0., 1.); 4],
            uvs: vec![[0., 0.]; 4],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        },
        material: 0,
    }];
    s.materials = vec![Material {
        specular: 0.,
        ..Material::dielectric(Vec3::ZERO, 1.)
    }];
    let mut r = Renderer::new(160, 96).unwrap();
    s.shadow_catcher = false;
    r.set_scene(&s, &s.prepare());
    r.set_void(None);
    let alpha = r.render_instant_cycles(1, 3, Quality::High).unwrap().0;
    s.shadow_catcher = true;
    r.set_camera(&s);
    let solid = r.render_instant_cycles(1, 3, Quality::High).unwrap().0;
    let mut count = 0;
    let mut error = 0.;
    for (a, b) in alpha.chunks_exact(4).zip(solid.chunks_exact(4)) {
        assert_eq!(b[3], 255);
        if (32..224).contains(&a[3]) {
            count += 1;
            error += (b[0] as f32 - (255 - a[3]) as f32 * 0.9).abs();
        }
    }
    assert!(count > 500, "expected a broad optical transition");
    let mae = error / count as f32;
    assert!(mae < 9., "defocused edge error {mae} out of 255");

    // The flag is 100 units from the lens. Neither a near nor a far cut
    // should leave its silhouette in the higher-sample coverage pass.
    if r.uses_hardware_rt() {
        s.shadow_catcher = false;
        for (near, far) in [(110., 300.), (1., 90.)] {
            r.set_camera(&s);
            r.set_void(None);
            r.set_clip_planes(Some(near), Some(far));
            let clipped = r.render_instant_cycles(1, 3, Quality::High).unwrap().0;
            assert!(clipped.chunks_exact(4).all(|p| p[3] == 0), "clip {near}..{far}");
        }
    }
}
