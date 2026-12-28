//! A white emitter in every direction must remain white after reflection
//! from a lossless metal. The tangent of this plane is world +X.
use pm_studio::{
    environment::EnvironmentMap,
    gpu::Renderer,
    math::{Vec3, v3},
    mesh::Mesh,
    scene::{Camera, GpuLight, Material, Object, Scene},
};

fn furnace() -> Scene {
    let mesh = Mesh {
        positions: vec![
            v3(-1., 0., -1.),
            v3(1., 0., -1.),
            v3(1., 0., 1.),
            v3(-1., 0., 1.),
        ],
        normals: vec![Vec3::Y; 4],
        uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
        indices: vec![[0, 2, 1], [0, 3, 2]],
        ..Default::default()
    };
    let mut scene = Scene {
        meters_per_unit: 1.,
        world: Default::default(),
        objects: vec![Object { mesh, material: 0 }],
        materials: vec![Material::metal(Vec3::splat(1.), 0.3)],
        camera: Camera::lens(Vec3::Y, Vec3::ZERO, 2400., 0.),
        lights: vec![],
        extra_lights: vec![],
        environment: (Vec3::ZERO, Vec3::ZERO),
        backdrop: Vec3::ZERO,
        exposure: 1.,
        shadow_catcher: false,
        layers: None,
        instances: vec![],
        scatters: vec![],
        terrains: vec![],
        displacements: vec![],
    };
    scene.world.hdri = Some(EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(1.); 32],
        ..Default::default()
    });
    scene
}

fn reflected(
    r: &mut Renderer,
    scene: &mut Scene,
    roughness: f32,
    k: f32,
    cosine: f32,
    axis: Vec3,
) -> f64 {
    scene.camera.position = Vec3::Y * cosine + axis * (1. - cosine * cosine).sqrt();
    scene.materials[0].anisotropy = k;
    scene.materials[0].roughness = roughness;
    trace_rgb(r, scene).into_iter().sum::<f64>() / 3.
}

fn trace_rgb(r: &mut Renderer, scene: &Scene) -> [f64; 3] {
    r.set_scene(scene, &scene.prepare());
    // One plane, no focused light or secondary occluders.
    r.caustics = false;
    r.trace(512, 3, true, 1_000_000);
    let image = r.linear_beauty();
    assert_eq!(image.len(), 16 * 16 * 4);
    let mut sum = [0.; 3];
    for px in image.chunks_exact(4) {
        assert_eq!(px[3], 1., "camera rays must all hit the test plane");
        assert!(px[..3].iter().all(|c| c.is_finite() && *c >= 0.));
        for c in 0..3 {
            sum[c] += f64::from(px[c]);
        }
    }
    sum.map(|v| v / (16. * 16.))
}

#[test]
fn chrome_and_lightly_brushed_metal_conserve_energy_at_grazing_incidence() {
    let mut scene = furnace();
    let mut r = Renderer::new(16, 16).expect("GPU");
    for (rough, k) in [(0.02, 0.), (0.30, 0.), (0.48, 0.08)] {
        for axis in [v3(1., 0., 0.), v3(0., 0., 1.)] {
            let mean = reflected(&mut r, &mut scene, rough, k, 0.1, axis);
            assert!(
                (mean - 1.).abs() < 0.03,
                "roughness={rough} k={k} axis={axis:?} got {mean}"
            );
        }
    }
}

#[test]
fn negating_anisotropy_exchanges_the_two_brush_axes() {
    let mut scene = furnace();
    let mut r = Renderer::new(16, 16).expect("GPU");
    // Swapping the two authored roughness widths and rotating the eye 90°
    // describes the same optical setup. This checks symmetry independently
    // from the absolute-energy test.
    for (rough, cosine) in [(0.30, 0.5), (0.60, 0.1), (0.90, 0.1)] {
        let x = reflected(&mut r, &mut scene, rough, 0.85, cosine, v3(1., 0., 0.));
        let z = reflected(&mut r, &mut scene, rough, -0.85, cosine, v3(0., 0., 1.));
        assert!(
            (x - z).abs() < 0.02,
            "roughness={rough} cosine={cosine} x={x} z={z}"
        );
    }
}

#[test]
fn strongly_brushed_lossless_metal_preserves_energy_through_rotation() {
    let mut scene = furnace();
    let mut r = Renderer::new(16, 16).expect("GPU");
    let mut worst = 0.0_f64;
    for rough in [0.30, 0.60, 0.90] {
        for cosine in [1.0, 0.50, 0.10] {
            for axis in [v3(1., 0., 0.), v3(0., 0., 1.)] {
                let mean = reflected(&mut r, &mut scene, rough, 0.85, cosine, axis);
                eprintln!("rough={rough} cosine={cosine} axis={axis:?} mean={mean:.6}");
                worst = worst.max((1. - mean).abs());
                if cosine == 1. {
                    break;
                }
            }
        }
    }
    assert!(worst < 0.03, "worst white furnace error {worst:.4}");
}

fn direction(cosine: f32, azimuth: f32) -> Vec3 {
    let (sin, cos) = azimuth.to_radians().sin_cos();
    Vec3::Y * cosine + v3(cos, 0., sin) * (1. - cosine * cosine).sqrt()
}

#[test]
fn brushed_metal_samples_the_broad_return_without_an_environment_map() {
    let mut scene = furnace();
    scene.world.hdri = None;
    scene.environment = (Vec3::splat(1.), Vec3::splat(1.));
    let mut r = Renderer::new(16, 16).expect("GPU");
    // No direct environment sampling. A visible-normal-only continuation
    // misses almost all the recovered energy when one slope is very narrow.
    for (rough, k, cosine, angle) in [
        (0.247, 0.99, 0.213, 0.),
        (0.539, 0.935, 0.58, 165.),
        (1., 1., 0.1, 90.),
        (1., 1., 0.32, 43.),
    ] {
        let mean = reflected(&mut r, &mut scene, rough, k, cosine, direction(0., angle));
        assert!(
            (mean - 1.).abs() < 0.03,
            "rough={rough} k={k} angle={angle} mean={mean}"
        );
    }
}

fn gradient_furnace() -> Scene {
    let mut scene = furnace();
    let map = scene.world.hdri.as_mut().unwrap();
    map.width = 64;
    map.height = 32;
    map.pixels = (0..64 * 32)
        .map(|i| {
            let phi = (i % 64) as f32 + 0.5;
            let theta = (i / 64) as f32 + 0.5;
            let step = std::f32::consts::PI / 32.;
            Vec3::splat(1. + (phi * step).cos() * (theta * step).sin())
        })
        .collect();
    scene
}

#[test]
fn parallel_grooves_preserve_the_light_direction_along_the_groove() {
    let mut scene = gradient_furnace();
    let mut r = Renderer::new(16, 16).expect("GPU");
    // At zero Z slope, each reflection keeps the ray's Z component. Under
    // radiance 1 + Z the result must be 1 - view.z regardless of how many
    // times the light bounces. Allow the finite width and angular fit.
    for sign in [-1., 1.] {
        let mean = reflected(&mut r, &mut scene, 0.9, 1., 0.6, v3(0., 0., sign));
        let target = 1. - 0.8 * f64::from(sign);
        eprintln!("gradient {mean} vs {target}");
        assert!((mean - target).abs() < 0.04, "gradient {mean} vs {target}");
    }
}

#[test]
fn colored_brush_absorbs_energy_between_reflections() {
    let mut scene = furnace();
    let mut r = Renderer::new(16, 16).expect("GPU");
    scene.materials[0].base = v3(0.92, 0.54, 0.17);
    // Independent integrals of one Smith GGX reflection with Schlick's Fresnel,
    // over two million visible normals each, times what Cycles scales it by:
    // 1 + Fms (1 - E) / E, with Fms = Favg Eavg / (1 - Favg (1 - Eavg)).
    for (rough, k, mu, angle, target) in [
        (0.539, 0.935, 0.076, 97., [0.94407, 0.70690, 0.51324]),
        (0.784, -0.75, 0.32, 43., [0.87855, 0.43482, 0.13014]),
        (0.921, 0.867, 0.58, 165., [0.82954, 0.33760, 0.08407]),
    ] {
        scene.materials[0].roughness = rough;
        scene.materials[0].anisotropy = k;
        scene.camera.position = direction(mu, angle);
        let rgb = trace_rgb(&mut r, &scene);
        eprintln!("colored {rgb:?} vs {target:?}");
        for c in 0..3 {
            assert!(
                (rgb[c] - target[c]).abs() < 0.012,
                "rough={rough} k={k} RGB {rgb:?} vs {target:?}"
            );
        }
    }
}

#[test]
fn light_that_bounces_between_facets_follows_the_reflection() {
    // Spread evenly over every direction instead, it veils metal seen from low
    // down: the side of a phone came out a quarter brighter than in Cycles.
    let mut scene = furnace();
    scene.world.hdri = None;
    let mut r = Renderer::new(16, 16).expect("GPU");
    // The formula of the test above for one pair of directions, by itself.
    for (rough, k, eye, sun, target) in [
        (0.34, 0., (0.06, 90.), (0.29, 150.), [0.04127, 0.02339, 0.00712]),
        (0.34, 0., (0.20, 0.), (0.60, 120.), [0.02615, 0.01485, 0.00467]),
        (0.784, -0.75, (0.14, 90.), (0.625, 125.), [0.12103, 0.06492, 0.01923]),
    ] {
        scene.materials[0] = Material::metal(v3(0.92, 0.54, 0.17), rough);
        scene.materials[0].anisotropy = k;
        scene.camera = Camera::lens(direction(eye.0, eye.1), Vec3::ZERO, 24000., 0.);
        let sun = direction(sun.0, sun.1);
        scene.extra_lights = vec![GpuLight::sun(sun, 0.003, Vec3::splat(10000.))];
        let power = std::f64::consts::PI * 0.003 * 0.003 * 10000. * f64::from(sun.y);
        let brdf = trace_rgb(&mut r, &scene).map(|value| value / power);
        eprintln!("r={rough} k={k} got {brdf:?} vs {target:?}");
        for c in 0..3 {
            assert!((brdf[c] - target[c]).abs() < 0.02 * target[c], "r={rough} k={k} {brdf:?} vs {target:?}");
        }
    }
}

#[test]
fn a_surface_smoothed_past_the_horizon_has_no_seam() {
    // The flat end of a pencil shares its rim with the round side, and there its
    // smooth normal turns away from the eye. Going over to the flat face's own
    // drew a crescent on it, and a dark arc where only the coat did.
    let mut scene = furnace();
    let mesh = &mut scene.objects[0].mesh;
    for (normal, at) in mesh.normals.iter_mut().zip(&mesh.positions) {
        if at.x > 0. { *normal = v3(1., 0.02, 0.).normalize(); }
    }
    // Light from above, so that every tilt of the matte layer shows.
    let map = scene.world.hdri.as_mut().unwrap();
    for (i, pixel) in map.pixels.iter_mut().enumerate() {
        *pixel = Vec3::splat([2., 1., 0.3, 0.1][i / 8]);
    }
    scene.materials[0] = Material { specular: 1., coat: 0.6, coat_roughness: 0.04, ..Material::dielectric(Vec3::splat(0.9), 0.32) };
    scene.camera = Camera::lens(v3(-8., 6., 0.), Vec3::ZERO, 220., 0.);
    let mut r = Renderer::new(64, 64).expect("GPU");
    r.set_scene(&scene, &scene.prepare());
    r.caustics = false;
    r.trace(1024, 4, true, 1_000_000);
    let image = r.linear_beauty();
    // The view is along the tilt: every row has one normal.
    let rows: Vec<f32> = image.chunks_exact(64 * 4)
        .filter(|row| row.chunks_exact(4).all(|p| p[3] >= 1.))
        .map(|row| row.chunks_exact(4).map(|p| p[1]).sum::<f32>() / 64.).collect();
    assert!(rows.len() > 30, "only {} rows are full", rows.len());
    let bend = rows.windows(3).map(|r| (r[0] + r[2] - 2. * r[1]).abs() / r[1]).fold(0., f32::max);
    eprintln!("{} rows, sharpest bend {bend:.4}: {rows:.3?}", rows.len());
    assert!(bend < 0.04, "the shading jumps by {:.1}% from one row to the next", bend * 100.);
}

fn upright_metal() -> Scene {
    let mut scene = furnace();
    // One vertical triangle, tangent +X. The eye is above the target and
    // almost parallel to the metal, so its mirror ray points at the floor.
    let mesh = &mut scene.objects[0].mesh;
    mesh.positions = vec![v3(-0.5, 0.5, 0.), v3(0.5, 0.5, 0.), v3(0., 1.5, 0.)];
    mesh.normals = vec![v3(0., 0., 1.); 3];
    mesh.uvs = vec![[0., 0.], [1., 0.], [0.5, 1.]];
    mesh.indices = vec![[0, 1, 2]];
    scene.camera = Camera::lens(v3(0.78, 1.6, 0.15), Vec3::Y, 2400., 0.);
    scene.shadow_catcher = true;
    scene
}

#[test]
fn grazing_mirror_sees_the_full_sky_irradiance_on_the_floor() {
    let mut scene = upright_metal();
    scene.materials[0].roughness = 0.02;
    let mut r = Renderer::new(16, 16).expect("GPU");
    // Radiance 2 in a 45-degree zenith cap integrates to the same
    // irradiance as a uniform unit sky (2 sin²(45°) = 1). The floor
    // reflects 82%. Allow for bilinear filtering at the cap boundary.
    let sky = scene.world.hdri.as_mut().unwrap();
    sky.height = 32;
    sky.width = 64;
    sky.pixels = (0..2048)
        .map(|i| v3(1., if i / 64 < 8 { 2. } else { 0. }, 0.))
        .collect();
    for hardware in [false, true] {
        r.hardware_rt = hardware;
        let rgb = trace_rgb(&mut r, &scene);
        eprintln!("reflected sky {hardware} {rgb:?}");
        assert!(
            (rgb[0] - 0.82).abs() < 0.02 && (rgb[1] - 0.82).abs() < 0.02,
            "{rgb:?}"
        );
    }
}

#[test]
fn brushed_reflection_matches_a_real_diffuse_floor_under_a_colored_sky() {
    let mut scene = upright_metal();
    scene.camera = Camera::lens(v3(0.65, 1.35, 0.45), Vec3::Y, 120., 0.);
    let sky = scene.world.hdri.as_mut().unwrap();
    sky.height = 32;
    sky.width = 64;
    // A green source far below the horizon cannot reach the eye.
    sky.pixels = (0..2048)
        .map(|i| match i / 64 {
            0..8 => v3(2., 0., 0.),
            8..20 => v3(0., 0., 1.),
            _ => v3(0., 4., 0.),
        })
        .collect();
    let mut r = Renderer::new(16, 16).expect("GPU");
    for k in [0.85, -0.85] {
        scene.materials[0].roughness = 0.45;
        scene.materials[0].anisotropy = k;
        let mut physical = scene.clone();
        physical.shadow_catcher = false;
        let mut plane = furnace().objects.remove(0);
        for p in &mut plane.mesh.positions {
            *p = *p * 256.;
        }
        plane.material = 1;
        physical.objects.push(plane);
        physical.materials.push(Material {
            specular: 0.,
            ..Material::dielectric(Vec3::splat(0.82), 1.)
        });
        let mut render = |s: &Scene| {
            r.set_scene(s, &s.prepare());
            r.caustics = false;
            r.trace(512, 4, true, 1_000_000);
            r.linear_beauty()
        };
        let reference = render(&physical);
        let image = render(&scene);
        assert_eq!(image.len(), 16 * 16 * 4);
        assert_eq!(reference.len(), image.len());
        let mut squared = 0.;
        let mut sum = [0.; 3];
        for (a, b) in image.chunks_exact(4).zip(reference.chunks_exact(4)) {
            assert_eq!(a[3], 1.);
            assert_eq!(b[3], 1.);
            for c in 0..3 {
                squared += (a[c] - b[c]).powi(2);
                sum[c] += a[c] / 256.;
            }
        }
        let rms = (squared / (256. * 3.)).sqrt();
        eprintln!("k {k} reflection {sum:?}, RMS {rms}");
        assert!(sum[0] > 0.3 && sum[2] > 0.25, "missing sky light: {sum:?}");
        assert!(sum[1] < 0.001, "light from below the floor: {sum:?}");
        assert!(rms < 0.055, "k={k} reflected floor RMS {rms}");
    }
}

#[test]
fn brushed_dielectric_returns_the_light_that_reaches_the_diffuse_base() {
    let mut scene = furnace();
    let mut r = Renderer::new(16, 16).expect("GPU");
    // Red is lossless. Black underneath green isolates the interface.
    // Blue returns 40% of the rest. Reference green uses 2^19 independent
    // GGX visible normals, exact dielectric Fresnel and Smith G2/G1.
    for (roughness, k, mu, angle, ior, green) in [
        (0.44, 0.72, 0.10, 90., 1.5, 0.40167),
        (0.44, 0.72, 0.10, 0., 1.5, 0.13329),
        (0.63, -0.58, 0.19, 71., 1.333, 0.04860),
        (0.82, -0.87, 0.09, 16., 2., 0.21030),
    ] {
        scene.camera.position = direction(mu, angle);
        scene.materials[0] = Material {
            anisotropy: k,
            ior,
            ..Material::dielectric(v3(1., 0., 0.4), roughness)
        };
        let rgb = trace_rgb(&mut r, &scene);
        let expected = [1., green, 0.4 + 0.6 * green];
        eprintln!("brushed dielectric {rgb:?} vs {expected:?}");
        for c in 0..3 {
            assert!(
                (rgb[c] - expected[c]).abs() < 0.02,
                "roughness={roughness} k={k} angle={angle} got {rgb:?} vs {expected:?}"
            );
        }
    }
}

#[test]
fn animating_the_brush_through_zero_keeps_the_base_continuous() {
    let mut scene = furnace();
    let mut r = Renderer::new(16, 16).expect("GPU");
    let axis = direction(0., 45.);
    for sheen in [0., 0.45] {
        scene.materials[0] = Material {
            sheen,
            ..Material::dielectric(Vec3::splat(1.), 0.44)
        };
        let center = reflected(&mut r, &mut scene, 0.44, 0., 0.03, axis);
        assert!((center - 1.).abs() < 0.04, "sheen={sheen} got {center}");
        for k in [-0.001, 0.001] {
            let side = reflected(&mut r, &mut scene, 0.44, k, 0.03, axis);
            assert!(
                (side - center).abs() < 0.01,
                "sheen={sheen} k={k} jumped from {center} to {side}"
            );
        }
    }
}

#[test]
fn microfiber_preserves_a_grazing_mirror_return() {
    let mut scene = furnace();
    let mut r = Renderer::new(16, 16).expect("GPU");
    scene.camera = Camera::lens(direction(0.03, 0.), Vec3::ZERO, 200000., 0.);
    for seed in [0, 187] {
        r.set_time_seed(seed);
        for (roughness, k, mu, angle) in [
            (0.07, 0.72, 0.03, 0.),
            (0.07, -0.72, 0.10, 0.),
            (0.25, 0.85, 0.10, 90.),
            (0.60, -0.60, 0.25, 45.),
        ] {
            scene.camera.position = direction(mu, angle);
            for sheen in [0.45, 1.] {
                // Red is lossless, green isolates surface reflection and
                // blue returns 40% of whatever reaches the substrate.
                scene.materials[0] = Material {
                    anisotropy: k,
                    sheen,
                    ..Material::dielectric(v3(1., 0., 0.4), roughness)
                };
                let [red, green, blue] = trace_rgb(&mut r, &scene);
                assert!(
                    (red - 1.).abs() < 0.02 && (blue - (0.4 + 0.6 * green)).abs() < 0.01,
                    "r={roughness} k={k} sheen={sheen} seed={seed} RGB={red} {green} {blue}"
                );
            }
        }
    }
}

#[test]
fn microfiber_tracks_directional_light_over_a_black_base() {
    let mut scene = gradient_furnace();
    let mut r = Renderer::new(16, 16).expect("GPU");
    // Red measures albedo, green adds a world +Z gradient and blue
    // measures the first moment along the normal. No base or GGX light.
    let map = scene.world.hdri.as_mut().unwrap();
    for (i, p) in map.pixels.iter_mut().enumerate() {
        let theta = (i / 64) as f32 + 0.5;
        *p = v3(1., p.x, (theta * std::f32::consts::PI / 32.).cos().max(0.));
    }
    // Independent 384x384 quadrature of the SIGGRAPH 2022 volumetric
    // LTC table (tizian/ltc-sheen). Allow for the analytic fit and map filter.
    for hardware in [false, true] {
        r.hardware_rt = hardware;
        for (roughness, mu, albedo, along, up) in [
            (0.44, 0.12, 0.49647, 0.04628, 0.16286),
            (0.44, 0.50, 0.10683, 0.00283, 0.04525),
            (0.75, 0.03, 0.68602, 0.05828, 0.32300),
            (1., 1., 0.34188, 0., 0.21602),
        ] {
            scene.materials[0] = Material {
                sheen: 1.,
                specular: 0.,
                ..Material::dielectric(Vec3::ZERO, roughness)
            };
            for sign in [-1., 1.] {
                scene.camera.position = direction(mu, sign * 90.);
                let rgb = trace_rgb(&mut r, &scene);
                let expected = [albedo, albedo + f64::from(sign) * along, up];
                for c in 0..3 {
                    assert!(
                        (rgb[c] - expected[c]).abs() < 0.02,
                        "roughness={roughness} mu={mu} got {rgb:?} vs {expected:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn imported_sheen_retains_charlie_tint_and_independent_roughness() {
    let mut scene = furnace();
    scene.materials[0] = Material {
        sheen: 1.,
        specular: 0.,
        ..Material::dielectric(Vec3::ZERO, 0.8)
    };
    let mut r = Renderer::new(16, 16).expect("GPU");
    for roughness in [0.5, 1.] {
        let mut prepared = scene.prepare();
        let m = &mut prepared.materials[0];
        m.imported[0] = [1., 1., 1., roughness];
        m.imported[1] = [1., 0.25, 0., 0.];
        m.imported[5][3] = 1.;
        for map in &mut m.physical_maps {
            map.info[0] = -1.;
        }
        r.set_scene(&scene, &prepared);
        r.caustics = false;
        r.trace(1536, 3, true, 1_000_000);
        let image = r.linear_beauty();
        // Charlie at normal incidence integrates to 2^(-p/2)/(4+p).
        let p = 1. / f64::from(roughness);
        let energy = 2_f64.powf(-0.5 * p) / (4. + p);
        for (c, expected) in [energy, 0.25 * energy, 0.].into_iter().enumerate() {
            let mean = image
                .chunks_exact(4)
                .map(|px| f64::from(px[c]))
                .sum::<f64>()
                / 256.;
            assert!(
                (mean - expected).abs() < 0.003,
                "roughness={roughness} channel={c} got {mean} vs {expected}"
            );
        }
    }
}
