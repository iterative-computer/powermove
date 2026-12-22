//! Small real-GPU image regressions. No saved renders or external project needed.
#![cfg(feature = "oidn")]
use pm_studio::{
    environment::{AdaptiveSampling, EnvironmentMap, World},
    gpu::Renderer,
    math::{Vec3, v3},
    mesh::{self, Mesh},
    oidn::Denoiser,
    scene::{Camera, Material, Object, Scene},
};
use std::cell::RefCell;

fn glass_detail() -> Scene {
    let mut wall = Mesh::default();
    // A sharp colored join behind the glass is real refracted detail.
    for (left, right) in [(-5., 0.), (0., 5.)] {
        let offset = wall.positions.len() as u32;
        wall.positions.extend([
            v3(left, -5., -2.),
            v3(right, -5., -2.),
            v3(right, 5., -2.),
            v3(left, 5., -2.),
        ]);
        wall.normals.extend([v3(0., 0., 1.); 4]);
        wall.uvs.extend([[0., 0.], [1., 0.], [1., 1.], [0., 1.]]);
        wall.indices.extend([
            [offset, offset + 1, offset + 2],
            [offset, offset + 2, offset + 3],
        ]);
    }
    wall.triangle_materials = vec![1, 1, 2, 2];
    Scene {
        meters_per_unit: 1.,
        world: World {
            hdri: Some(EnvironmentMap {
                width: 8,
                height: 4,
                pixels: vec![Vec3::splat(1.); 32],
                ..Default::default()
            }),
            ..Default::default()
        },
        objects: vec![
            Object {
                mesh: mesh::sphere(Vec3::ZERO, 1., 24, 48),
                material: 0,
            },
            Object {
                mesh: wall,
                material: 1,
            },
        ],
        materials: vec![
            Material::glass(Vec3::splat(1.), 0.025),
            Material::dielectric(v3(0.8, 0.025, 0.015), 1.),
            Material::dielectric(v3(0.015, 0.04, 0.8), 1.),
        ],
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

fn tile_ssim(a: &[u8], b: &[u8], width: usize, height: usize) -> f64 {
    let luma =
        |p: &[u8]| (0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64) / 255.;
    let mut total = 0.;
    let mut count = 0.;
    for y in (0..height - 7).step_by(8) {
        for x in (0..width - 7).step_by(8) {
            let mut aa = Vec::new();
            let mut bb = Vec::new();
            for dy in 0..8 {
                for dx in 0..8 {
                    let i = ((y + dy) * width + x + dx) * 4;
                    aa.push(luma(&a[i..i + 4]));
                    bb.push(luma(&b[i..i + 4]));
                }
            }
            let ma = aa.iter().sum::<f64>() / 64.;
            let mb = bb.iter().sum::<f64>() / 64.;
            let va = aa.iter().map(|v| (v - ma).powi(2)).sum::<f64>() / 64.;
            let vb = bb.iter().map(|v| (v - mb).powi(2)).sum::<f64>() / 64.;
            let covariance = aa
                .iter()
                .zip(&bb)
                .map(|(a, b)| (a - ma) * (b - mb))
                .sum::<f64>()
                / 64.;
            total += (2. * ma * mb + 0.0001) * (2. * covariance + 0.0009)
                / ((ma * ma + mb * mb + 0.0001) * (va + vb + 0.0009));
            count += 1.;
        }
    }
    total / count
}

#[test]
fn guides_describe_the_wall_through_glass_in_both_traversal_paths() {
    let scene = glass_detail();
    let mut renderer = Renderer::new(48, 32).expect("GPU");
    for hardware in [false, true] {
        renderer.hardware_rt = hardware;
        renderer.set_scene(&scene, &scene.prepare());
        renderer.trace(4, 8, true, 0);
        renderer.finish_with(&|_, albedo, normal| {
            let i = (16 * 48 + 20) * 4;
            assert!(
                albedo[i] > 0.5 && albedo[i + 1] < 0.15,
                "glass must guide the red wall, not white front glass: {:?}",
                &albedo[i..i + 3]
            );
            assert!(
                normal[i + 2] > 0.8,
                "normal must follow refraction to the wall"
            );
            Ok(())
        });
    }
}

#[test]
fn denoised_glass_preserves_refracted_detail_against_2048_spp() {
    let scene = glass_detail();
    let (w, h) = (96, 64);
    let mut r = Renderer::new(w, h).expect("GPU");
    r.set_scene(&scene, &scene.prepare());
    r.trace(2048, 8, true, 0);
    let reference = r.finish(0).0;
    r.trace(256, 8, true, 64);
    let d = Denoiser::new().unwrap();
    let actual = r
        .finish_with_layers(&|color, shade, a, n| {
            d.run_layers_interruptible(&mut [color, shade], a, n, 4, w as usize, h as usize, None)
        })
        .0;
    let score = tile_ssim(&actual, &reference, w as usize, h as usize);
    let mae = actual
        .chunks_exact(4)
        .zip(reference.chunks_exact(4))
        .flat_map(|(a, b)| (0..3).map(move |i| (a[i] as f64 - b[i] as f64).abs() / 255.))
        .sum::<f64>()
        / (w * h * 3) as f64;
    assert!(
        score > 0.94 && mae < 0.025,
        "refracted detail regression: tile SSIM={score}, mean error={mae}"
    );
}

#[test]
fn temporal_export_never_reuses_front_surface_motion_for_glass() {
    let scene = glass_detail();
    let mut r = Renderer::new(48, 32).expect("GPU");
    r.set_scene(&scene, &scene.prepare());
    r.quality_temporal = true;
    let color = RefCell::new([0.2, 0.1, 0.1]);
    let filter = |c: &mut [f32], _: &mut [f32], _: &[f32], _: &[f32]| {
        for pixel in c.chunks_exact_mut(4) {
            pixel[..3].copy_from_slice(&*color.borrow());
        }
        Ok(())
    };
    r.trace(8, 8, true, 64);
    r.finish_with_layers(&filter);
    *color.borrow_mut() = [0.1, 0.1, 0.2];
    r.trace(8, 8, true, 64);
    let temporal = r.finish_with_layers(&filter).0;
    r.quality_temporal = false;
    let fresh = r.finish_with_layers(&filter).0;
    let i = (16 * 48 + 24) * 4;
    assert_eq!(
        &temporal[i..i + 4],
        &fresh[i..i + 4],
        "glass must reject temporal history even when its front geometry agrees"
    );
}

#[test]
fn shadow_matte_cannot_overexpose_the_composited_backdrop() {
    let mut scene = glass_detail();
    scene.objects.clear();
    scene.shadow_catcher = true;
    scene.backdrop = v3(0.4, 0.6, 0.8);
    scene.camera = Camera::lens(v3(0., 2., 5.), Vec3::ZERO, 50., 0.);
    let mut r = Renderer::new(48, 32).expect("GPU");
    r.set_scene(&scene, &scene.prepare());
    r.trace(4, 8, true, 64);
    let frame = r
        .finish_with_layers(&|_, shadow, _, _| {
            // Simulate a focused caustic in the floating-point shadow pass.
            for p in shadow.chunks_exact_mut(4) {
                p[..3].fill(2.0);
            }
            Ok(())
        })
        .0;
    assert!(frame.chunks_exact(4).all(|p| p == [102, 153, 204, 255]));
}

#[test]
fn temporal_export_stabilizes_shadow_catcher_caustics_too() {
    let mut scene = glass_detail();
    scene.objects.clear();
    scene.shadow_catcher = true;
    scene.backdrop = Vec3::splat(0.8);
    scene.camera = Camera::lens(v3(0., 2., 5.), Vec3::ZERO, 50., 0.);
    let mut r = Renderer::new(48, 32).expect("GPU");
    r.set_scene(&scene, &scene.prepare());
    r.quality_temporal = true;
    let phase = RefCell::new(false);
    let filter = |_: &mut [f32], shade: &mut [f32], _: &[f32], _: &[f32]| {
        for (i, pixel) in shade.chunks_exact_mut(4).enumerate() {
            pixel[..3].fill(if (i % 2 == 0) ^ *phase.borrow() {
                0.4
            } else {
                0.6
            });
        }
        Ok(())
    };
    r.trace(4, 8, true, 64);
    r.finish_with_layers(&filter);
    *phase.borrow_mut() = true;
    r.trace(4, 8, true, 64);
    let temporal = r.finish_with_layers(&filter).0;
    r.quality_temporal = false;
    let fresh = r.finish_with_layers(&filter).0;
    let spread = |pixels: &[u8]| {
        let row = &pixels[(24 * 48 * 4)..(25 * 48 * 4)];
        let values: Vec<f64> = row.chunks_exact(4).map(|p| p[0] as f64).collect();
        let mean = values.iter().sum::<f64>() / 48.;
        values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / 48.
    };
    assert!(
        spread(&temporal) < spread(&fresh) * 0.1,
        "analytic catcher history must filter shading, not empty RGB"
    );
}

#[test]
fn oidn_guides_include_the_diffuse_shadow_catcher() {
    let mut scene = glass_detail();
    scene.objects.clear();
    scene.shadow_catcher = true;
    scene.backdrop = Vec3::splat(0.8);
    scene.camera = Camera::lens(v3(0., 2., 5.), Vec3::ZERO, 50., 0.);
    let mut r = Renderer::new(48, 32).expect("GPU");
    r.set_scene(&scene, &scene.prepare());
    r.trace(4, 8, true, 64);
    r.finish_with(&|_, albedo, normal| {
        let i = (24 * 48 + 24) * 4;
        assert!(
            albedo[i] > 0.8 && normal[i + 1] > 0.9,
            "OIDN must see the catcher's diffuse albedo and up normal"
        );
        Ok(())
    });
}

#[test]
fn adaptive_caustics_preserve_the_fixed_budget_image() {
    // A partially filled photon map can look locally quiet while its estimate
    // is still changing. Early per-pixel stopping used to freeze bright floor
    // patches here, even though the frame continued to its sample ceiling.
    let scene = pm_studio::scene::preset("chrome", "starlight", 0.).unwrap();
    let (w, h) = (320, 180);
    let mut r = Renderer::new(w, h).expect("GPU");
    r.set_scene(&scene, &scene.prepare());
    r.trace(512, 8, true, 64);
    let fixed = r.finish(0).0;
    r.set_adaptive_sampling(AdaptiveSampling {
        enabled: true,
        min_samples: 64,
        relative_error: 0.015,
        absolute_error: 0.0005,
    });
    r.trace(512, 8, true, 64);
    let adaptive = r.finish(0).0;
    let score = tile_ssim(&adaptive, &fixed, w as usize, h as usize);
    assert!(
        score > 0.98,
        "adaptive caustics changed the converged image: SSIM={score}"
    );
}

#[test]
fn quiet_pixels_stop_at_the_requested_floor_and_end_the_frame_early() {
    let mut scene=glass_detail();scene.objects.clear();scene.shadow_catcher=false;
    let mut r=Renderer::new(48,32).unwrap();r.set_scene(&scene,&scene.prepare());
    r.set_adaptive_sampling(AdaptiveSampling{enabled:true,min_samples:8,relative_error:0.03,absolute_error:0.0005});
    r.trace_budgeted_interruptible(512,8,true,64,8,0,&||false);
    let counts=r.sample_counts();
    assert!(r.samples<512,"a quiet image must finish before its ceiling");
    assert!(counts.iter().all(|&n|n>=8. && n<=12.),"no hidden 128/256/512 sample floor: {counts:?}");
    r.set_adaptive_sampling(AdaptiveSampling{enabled:true,min_samples:1,relative_error:0.03,absolute_error:0.0005});
    r.budget_batch_samples=1;
    r.trace_budgeted_interruptible(512,8,true,64,1,100000,&||false);
    assert!(r.sample_counts().iter().all(|&n|n==2.),"one observation cannot estimate variance");
    r.set_adaptive_sampling(AdaptiveSampling{enabled:false,..Default::default()});
    r.trace(32,8,true,64);
    assert!(r.sample_counts().iter().all(|&n|n==32.));
    // Even with the progressive photon mode active, an explicit saved floor
    // controls error stopping. A black emitter keeps this empty image quiet.
    scene.lights.push(pm_studio::scene::Softbox {center:v3(0.,5.,0.),u:v3(1.,0.,0.),v:v3(0.,0.,1.),radiance:Vec3::ZERO});
    r.set_scene(&scene,&scene.prepare());assert!(r.caustics);
    r.set_adaptive_sampling_with_floor(AdaptiveSampling{enabled:true,min_samples:8,relative_error:0.03,absolute_error:0.0005},true);
    r.trace_budgeted_interruptible(512,8,true,64,8,0,&||false);
    assert!(r.samples<512 && r.sample_counts().iter().all(|&n|n>=8. && n<=12.),"saved floors must override the legacy caustic minimum");
}


#[test]
fn adaptive_glass_observations_keep_a_floor_for_rare_specular_paths() {
    let scene=glass_detail();
    let mut r=Renderer::new(64,48).unwrap();
    for hardware in [false,true] {
        r.hardware_rt=hardware;r.set_scene(&scene,&scene.prepare());r.caustics_enabled=false;
        r.set_adaptive_sampling_with_floor(AdaptiveSampling{enabled:true,min_samples:8,relative_error:0.12,absolute_error:0.001},true);
        r.sampling_policy=Default::default();r.trace(128,8,true,64);
        let legacy=r.sample_counts();let ids=r.first_hit_ids();
        assert!(legacy.iter().zip(&ids).any(|(&n,&id)|id==1 && n<128.),"the rare-path guard was not exercised");
        r.sampling_policy=pm_studio::sampling::SamplingPolicy::PRODUCTION;r.trace(128,8,true,64);
        let guarded=r.sample_counts();let ids=r.first_hit_ids();
        let glass:Vec<_>=guarded.iter().zip(ids).filter_map(|(&n,id)|(id==1).then_some(n)).collect();
        assert!(glass.len()>100 && glass.iter().all(|&n|n==128.),"glass stopped on an unreliable first variance estimate: {glass:?}");
        r.trace(32,8,true,64);
        assert!(r.sample_counts().iter().all(|&n|n<=32.),"the requested ceiling remains authoritative");
    }
}

#[test]
fn adaptive_polished_and_catcher_pixels_keep_enough_observations() {
    let mut mirror=glass_detail();mirror.materials[0]=Material::metal(Vec3::splat(0.95),0.02);
    let mut floor=mirror.clone();
    floor.objects=vec![Object{mesh:mesh::sphere(v3(1000.,0.,0.),1.,12,24),material:0}];
    floor.shadow_catcher=true;floor.backdrop=Vec3::splat(0.9);
    floor.camera=Camera::lens(v3(0.,6.,8.),Vec3::ZERO,50.,0.);
    let mut r=Renderer::new(64,48).unwrap();
    for hardware in [false,true] {
        r.hardware_rt=hardware;r.caustics_enabled=false;
        r.sampling_policy=pm_studio::sampling::SamplingPolicy::PRODUCTION;
        for (scene,object,minimum) in [(&mirror,1,32.),(&floor,0,16.)] {
            r.set_scene(scene,&scene.prepare());
            r.set_adaptive_sampling_with_floor(AdaptiveSampling{enabled:true,min_samples:8,relative_error:0.12,absolute_error:0.001},true);
            r.trace(128,8,true,64);
            let counts=r.sample_counts();let ids=r.first_hit_ids();
            let visible:Vec<_>=counts.iter().zip(ids).filter_map(|(&n,id)|(id==object).then_some(n)).collect();
            assert!(visible.len()>100 && visible.iter().all(|&n|n>=minimum),"undersampled reflection/catcher: {visible:?}");
            assert!(visible.iter().any(|&n|n<128.),"quiet regions must still converge");
        }
    }
}

#[test]
fn a_far_clipped_catcher_miss_never_shades_an_invalid_surface_at_the_horizon() {
    let mut scene=glass_detail();scene.world=World::default();
    scene.objects=vec![Object{mesh:mesh::sphere(v3(0.,70.,0.),30.,24,48),material:1}];
    scene.shadow_catcher=true;scene.backdrop=Vec3::splat(0.9);
    scene.environment=(Vec3::splat(0.08),Vec3::splat(0.08));
    scene.camera=Camera::lens(v3(170.,140.,420.),v3(0.,70.,0.),60.,0.);
    let (w,h)=(256u32,144u32);let mut renderer=Renderer::new(w,h).unwrap();
    for hardware in [false,true] {for far in [600.,10000.] {
        renderer.hardware_rt=hardware;renderer.set_scene(&scene,&scene.prepare());
        renderer.set_clip_planes(Some(0.01),Some(far));renderer.caustics_enabled=false;
        renderer.trace(16,8,true,0);let pixels=renderer.finish(0).0;
        let minimum=(0..h/3).flat_map(|y|(0..w/5).map(move|x|((y*w+x)*4) as usize))
            .map(|i|pixels[i].min(pixels[i+1]).min(pixels[i+2])).min().unwrap();
        eprintln!("CATCHER_HORIZON hardware={hardware} far={far} min={minimum}");
        assert!(minimum>=220,"far-clipped empty backdrop turned dark: hardware={hardware} far={far} min={minimum}");
    }}
}

#[test]
fn a_front_facing_polygon_never_goes_black_when_its_smooth_normal_faces_away() {
    // A low camera sees a terrain ridge's front polygon while its averaged
    // vertex normal can point behind the view. Rejecting that BSDF creates
    // black triangles along the hilltop, even under a uniform white sky.
    let mut scene=glass_detail();
    let mut ridge=Mesh::default();
    ridge.positions=vec![v3(-4.,-2.,8./3.),v3(4.,-2.,8./3.),v3(4.,2.,-8./3.),v3(-4.,2.,-8./3.)];
    ridge.uvs=vec![[0.,0.],[1.,0.],[1.,1.],[0.,1.]];
    ridge.indices=vec![[0,1,2],[0,2,3]];
    scene.materials=vec![Material::dielectric(Vec3::splat(0.7),1.)];
    scene.camera=Camera::lens(v3(0.,0.,5.),Vec3::ZERO,50.,0.);
    let mut renderer=Renderer::new(48,48).unwrap();
    for hardware in [false,true] {
        renderer.hardware_rt=hardware;
        for normal in [v3(0.,0.8,0.6),v3(0.,0.95,-0.3).normalize()] {
            ridge.normals=vec![normal;4];
            scene.objects=vec![Object{mesh:ridge.clone(),material:0}];
            renderer.set_scene(&scene,&scene.prepare());renderer.caustics_enabled=false;
            renderer.trace(32,8,true,0);let pixels=renderer.finish(0).0;
            let center=&pixels[(24*48+24)*4..(24*48+24)*4+4];
            eprintln!("RIDGE_NORMAL hardware={hardware} normal={normal:?} center={center:?}");
            assert!(center[..3].iter().all(|&v|v>120),"a visible front polygon lost all environment light: {center:?}");
        }
    }
}


#[test]
fn adaptive_matte_caustic_receivers_preserve_reference_policy_and_sample_ceiling() {
    let mut scene=glass_detail();
    scene.lights.push(pm_studio::scene::Softbox::aimed(Vec3::ZERO,-30.,45.,6.,3.,3.,Vec3::splat(4.)));
    let mut r=Renderer::new(64,48).unwrap();
    for hardware in [false,true] {
        r.hardware_rt=hardware;r.caustics_enabled=true;
        r.set_scene(&scene,&scene.prepare());r.set_precomputed_caustics(true);
        r.set_adaptive_sampling_with_floor(AdaptiveSampling{enabled:true,min_samples:8,relative_error:0.12,absolute_error:0.001},true);
        r.sampling_policy=pm_studio::sampling::SamplingPolicy::PRODUCTION;
        r.trace(128,8,true,64);
        let counts=r.sample_counts();let ids=r.first_hit_ids();
        let matte:Vec<_>=counts.iter().zip(ids).filter_map(|(&n,id)|(id==2).then_some(n)).collect();
        assert!(matte.len()>100 && matte.iter().all(|&n|n>=24.),"undersampled finite caustic receiver: {matte:?}");
        assert!(matte.iter().any(|&n|n<128.),"quiet receivers must still converge");
        r.sampling_policy=Default::default();r.trace(128,8,true,64);
        let counts=r.sample_counts();let ids=r.first_hit_ids();
        assert!(counts.iter().zip(ids).any(|(&n,id)|id==2 && n<24.),"legacy/reference policy changed");
        r.sampling_policy=pm_studio::sampling::SamplingPolicy::PRODUCTION;r.trace(16,8,true,64);
        assert!(r.sample_counts().iter().all(|&n|n<=16.),"explicit sample ceiling must remain authoritative");
    }
}

#[test]
fn visible_environment_has_a_denoising_guide_but_the_void_does_not() {
    let mut scene = glass_detail();
    scene.objects.clear();
    scene.shadow_catcher = false;
    let mut r = Renderer::new(48, 32).expect("GPU");
    for visible in [true, false] {
        scene.world.hdri.as_mut().unwrap().visible = visible;
        r.set_scene(&scene, &scene.prepare());
        r.trace(4, 3, true, 64);
        r.finish_with(&|_, albedo, normal| {
            let i = (16 * 48 + 24) * 4;
            if visible {
                assert!(albedo[i] > 0.99 && normal[i + 2] > 0.9);
            } else {
                assert_eq!(albedo[i], 0.);
                assert_eq!(normal[i + 2], 0.);
            }
            Ok(())
        });
    }
}

#[test]
fn denoised_catcher_rejects_silhouette_speckle_without_softening_the_object() {
    let mut scene = glass_detail();
    scene.objects.truncate(1);
    scene.objects[0].mesh = mesh::sphere(v3(0., 0.75, 0.), 0.75, 24, 48);
    scene.objects[0].material = 1;
    scene.world = World::default();
    scene.environment = (Vec3::splat(0.5), Vec3::splat(0.5));
    scene.shadow_catcher = true;
    scene.backdrop = Vec3::splat(0.8);
    scene.camera = Camera::lens(v3(0., 3., 5.), v3(0., 0.75, 0.), 50., 0.);
    let (w, h) = (128usize, 96usize);
    let mut r = Renderer::new(w as u32, h as u32).expect("GPU");
    r.set_scene(&scene, &scene.prepare());
    r.trace(16, 4, true, 64);

    // Feed a known residual to the real compositor. This isolates the matte
    // reconstruction from changes to the OIDN model and GPU noise sequence.
    let beauty = r.linear_beauty();
    let coverage = |i: usize| beauty[4 * i + 3];
    let mut edge = Vec::new();
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let i = y * w + x;
            if coverage(i) == 0.
                && [i - 1, i + 1, i - w, i + w]
                    .into_iter()
                    .any(|j| coverage(j) > 0.)
            {
                edge.push(i);
            }
        }
    }
    assert!(edge.len() > 80);
    let mut render = |amplitude: f32| {
        r.finish_with_layers(&|_, shade, _, _| {
            shade.fill(0.65);
            for &i in &edge {
                let sign = if (i % w + i / w) % 2 == 0 { 1. } else { -1. };
                shade[4 * i..4 * i + 3].fill(0.65 + sign * amplitude);
            }
            Ok(())
        })
        .0
    };
    let clean = render(0.);
    let noisy = render(0.09);
    let sharp = render(0.35);
    let error = |frame: &[u8]| {
        edge.iter()
            .map(|&i| clean[4 * i].abs_diff(frame[4 * i]) as usize)
            .sum::<usize>()
    };
    assert!(
        error(&noisy) < edge.len() * 6,
        "contact band absolute error {} on {} pixels",
        error(&noisy),
        edge.len()
    );
    assert!(error(&sharp) > edge.len() * 50, "strong contrast was lost");
    // The denoising guide can hit a surface at a partly covered pixel.
    // Only actual sample coverage identifies fully opaque pixels.
    assert!(beauty.chunks_exact(4).filter(|p| p[3] == 1.).count() > 100);
    for (i, (a, b)) in clean.chunks_exact(4).zip(noisy.chunks_exact(4)).enumerate() {
        assert_eq!(a[3], b[3]);
        if coverage(i) == 1. {
            assert_eq!(a, b);
        }
    }
    r.set_void(None);
    let transparent = |r: &mut Renderer, value: f32| {
        r.finish_with_layers(&|_, shade, _, _| {
            shade.fill(value);
            Ok(())
        })
        .0
    };
    assert_eq!(transparent(&mut r, 0.), transparent(&mut r, 1.));
}
