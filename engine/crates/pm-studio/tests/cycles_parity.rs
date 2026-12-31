//! GPU radiometric & visual feature verification for Cycles parity features:
//! - Light linking (per-light group bitmasks & per-material groups)
//! - Heterogeneous 3D procedural volumes (Woodcock delta + ratio tracking + emission)
//! - Principled Hair BSDF (Chiang 2016 R/TT/TRT/TRRT+ energy conservation & scattering)
//! - Procedural bead-blasted anodized aluminum micro-grain (close-up detail + far stability)
//! - Rough glass GGX NEE + exact MIS & spatial equal-area path guiding
use pm_studio::{
    environment::{EnvironmentMap, Volume, VolumeNoise, VolumeShape, World},
    gpu::Renderer,
    math::{Vec3, v3},
    mesh,
    scene::{Camera, Material, Object, Scene, Softbox},
};

fn base_scene() -> Scene {
    Scene {
        meters_per_unit: 1.,
        world: World::default(),
        objects: vec![],
        materials: vec![],
        lights: vec![],
        extra_lights: vec![],
        camera: Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 50., 0.),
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

fn patch_mean_rgb(pixels: &[f32], w: usize, x0: usize, x1: usize, y0: usize, y1: usize) -> [f32; 3] {
    let mut sum = [0.0f64; 3];
    let mut n = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = (y * w + x) * 4;
            for c in 0..3 {
                let v = pixels[idx + c];
                assert!(v.is_finite() && v >= 0.0, "non-finite or negative pixel at ({x},{y}) c={c}: {v}");
                sum[c] += v as f64;
            }
            n += 1;
        }
    }
    [
        (sum[0] / n as f64) as f32,
        (sum[1] / n as f64) as f32,
        (sum[2] / n as f64) as f32,
    ]
}

fn patch_luma_stddev(pixels: &[f32], w: usize, x0: usize, x1: usize, y0: usize, y1: usize) -> f32 {
    let mut vals = Vec::new();
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = (y * w + x) * 4;
            let lum = 0.2126 * pixels[idx] + 0.7152 * pixels[idx + 1] + 0.0722 * pixels[idx + 2];
            assert!(lum.is_finite(), "non-finite pixel at ({x},{y})");
            vals.push(lum as f64);
        }
    }
    let mean = vals.iter().sum::<f64>() / vals.len() as f64;
    let var = vals.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / vals.len() as f64;
    var.sqrt() as f32
}

#[test]
fn light_linking_isolates_surface_groups() {
    let mut r = Renderer::new(64, 32).expect("GPU required");
    let mut s = base_scene();
    s.camera = Camera::lens(v3(0., 0., 6.5), Vec3::ZERO, 50., 0.);
    let white = Material { specular: 0.0, ..Material::dielectric(Vec3::splat(0.8), 1.0) };
    s.materials = vec![white, white];
    s.objects.push(Object { mesh: mesh::sphere(v3(-1.3, 0., 0.), 0.9, 20, 32), material: 0 });
    s.objects.push(Object { mesh: mesh::sphere(v3(1.3, 0., 0.), 0.9, 20, 32), material: 1 });
    // Red light linked exclusively to group 1 (left sphere); blue light to group 2 (right sphere).
    s.lights.push(Softbox::aimed(Vec3::ZERO, -15., 20., 6., 2., 2., v3(12., 0., 0.)));
    s.lights.push(Softbox::aimed(Vec3::ZERO, 15., 20., 6., 2., 2., v3(0., 0., 12.)));
    s.world.light_link_masks = vec![0b01, 0b10];
    s.world.material_light_groups = vec![0b01, 0b10];

    r.set_scene(&s, &s.prepare());
    r.trace(64, 2, true, 1_000_000);
    let px = r.radiance();
    let left = patch_mean_rgb(&px, 64, 14, 22, 12, 20);
    let right = patch_mean_rgb(&px, 64, 42, 50, 12, 20);
    assert!(
        left[0] > 0.15 && left[2] < left[0] * 0.05,
        "left sphere (group 1) should receive only red light, got {left:?}"
    );
    assert!(
        right[2] > 0.15 && right[0] < right[2] * 0.05,
        "right sphere (group 2) should receive only blue light, got {right:?}"
    );
}

#[test]
fn heterogeneous_volume_modulates_density_and_emits() {
    let mut r = Renderer::new(64, 64).expect("GPU required");
    let mut s = base_scene();
    s.camera = Camera::lens(v3(0., 0., 9.0), Vec3::ZERO, 50., 0.);
    s.materials.push(Material::dielectric(Vec3::splat(0.1), 1.0));
    s.objects.push(Object { mesh: mesh::sphere(v3(0., 0., -50.), 0.1, 8, 8), material: 0 });
    s.world.volumes.push(Volume {
        shape: VolumeShape::Sphere,
        center: Vec3::ZERO,
        size: Vec3::splat(1.4),
        density: 1.8,
        color: v3(1.0, 0.6, 0.2),
        anisotropy: 0.3,
    });
    s.world.volume_noise.push(VolumeNoise {
        noise_scale: 2.5,
        noise_amp: 0.9,
        edge_softness: 0.35,
        emission: 0.8,
    });

    r.set_scene(&s, &s.prepare());
    r.trace(64, 4, true, 1_000_000);
    let px = r.radiance();
    let center = patch_mean_rgb(&px, 64, 22, 42, 22, 42);
    let corner = patch_mean_rgb(&px, 64, 1, 6, 1, 6);
    assert!(
        center[0] > 0.1 && center[0] > center[2] * 2.0,
        "emissive heterogeneous volume should glow warm orange in center, got {center:?}"
    );
    assert!(
        corner[0] < 0.01,
        "outside the sphere volume should stay dark, got {corner:?}"
    );
    let sd = patch_luma_stddev(&px, 64, 20, 44, 20, 44);
    assert!(sd > 0.02, "heterogeneous 3D fBm volume should exhibit spatial variation, stddev={sd}");
}

/// An opaque glowing ball is a lamp of known brightness. Its light on a matte
/// wall has an exact value, and a few paths a pixel must already find it.
#[test]
fn fire_lights_its_surroundings_without_luck() {
    const N: usize = 48;
    let mut r = Renderer::new(N as u32, N as u32).expect("GPU required");
    let mut s = base_scene();
    s.camera = Camera::lens(v3(0., 0., 2.0), Vec3::ZERO, 200., 0.);
    let mut wall = Material::dielectric(Vec3::splat(0.5), 1.0);
    wall.specular = 0.;
    s.materials.push(wall);
    s.objects.push(Object { mesh: mesh::sphere(v3(0., 0., -200.), 200., 512, 1024), material: 0 });
    let (radius, distance) = (0.25f32, 5.0f32);
    s.world.volumes.push(Volume {
        shape: VolumeShape::Sphere,
        center: v3(0., 0., distance),
        size: Vec3::splat(radius),
        density: 400.,
        color: Vec3::splat(0.02),
        anisotropy: 0.,
    });
    s.world.volume_noise.push(VolumeNoise {
        noise_scale: 0.,
        noise_amp: 0.,
        edge_softness: 0.,
        emission: 5000.,
    });
    r.set_scene(&s, &s.prepare());
    r.trace(8, 2, true, 1_000_000);
    let px = r.radiance();
    let mean = patch_mean_rgb(&px, N, 8, 40, 8, 40)[1];
    let noise = patch_luma_stddev(&px, N, 8, 40, 8, 40);
    // Emitted 100, plus 2% scattered again inside the ball.
    let expected = 0.5 * 100. * (radius / distance).powi(2);
    assert!((mean / expected - 1.).abs() < 0.05, "wall {mean}, expected {expected}");
    assert!(noise < 0.15 * mean, "wall noise {noise} of {mean}");
}

/// A native frame is stored already exposed. Its radiance must not be.
#[test]
fn native_radiance_does_not_depend_on_exposure() {
    let mut r = Renderer::new(48, 48).expect("GPU required");
    let mut s = base_scene();
    s.environment = (Vec3::splat(0.4), Vec3::splat(0.2));
    s.materials.push(Material::dielectric(Vec3::splat(0.5), 1.));
    s.objects.push(Object { mesh: mesh::sphere(Vec3::ZERO, 1.2, 32, 64), material: 0 });
    r.set_scene(&s, &s.prepare());
    if !r.uses_hardware_rt() {
        return;
    }
    r.instant_cycles = true;
    let mut ball = |exposure: f32| {
        s.exposure = exposure;
        r.set_scene(&s, &s.prepare());
        r.trace(16, 4, true, 0);
        patch_mean_rgb(&r.radiance(), 48, 20, 28, 20, 28)[1]
    };
    let (plain, bright) = (ball(1.), ball(3.));
    assert!(plain > 0.05 && (bright / plain - 1.).abs() < 0.02, "{plain} at 1, {bright} at 3");
}

#[test]
fn principled_hair_bsdf_conserves_energy_and_scatters() {
    let mut r = Renderer::new(32, 32).expect("GPU required");
    // 1. White-furnace energy conservation check (white hair in unit white HDRI).
    let mut s = base_scene();
    s.world.hdri = Some(EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(1.); 32],
        ..Default::default()
    });
    s.materials.push(Material::hair(Vec3::splat(0.99), 0.3));
    s.objects.push(Object { mesh: mesh::sphere(Vec3::ZERO, 1.0, 24, 48), material: 0 });
    r.set_scene(&s, &s.prepare());
    r.trace(128, 6, true, 1_000_000);
    let furnace = patch_mean_rgb(&r.radiance(), 32, 12, 20, 12, 20);
    assert!(
        furnace[0] > 0.90 && furnace[0] <= 1.05,
        "white Principled Hair furnace should conserve energy (~1.0), got {furnace:?}"
    );

    // 2. Auburn hair with front key + back rim light exhibits warm colored TRT/TT melanin scatter
    //    and passes TT cleanly through the strand interior without self-blocking on the back wall.
    let mut s2 = base_scene();
    s2.materials.push(Material::hair(v3(0.45, 0.12, 0.04), 0.25));
    s2.objects.push(Object { mesh: mesh::sphere(Vec3::ZERO, 1.0, 24, 48), material: 0 });
    s2.lights.push(Softbox::aimed(Vec3::ZERO, 30., 35., 5., 2., 2., Vec3::splat(60.0)));
    s2.lights.push(Softbox::aimed(Vec3::ZERO, 175., 5., 5., 2., 2., Vec3::splat(30.0)));
    r.set_scene(&s2, &s2.prepare());
    r.trace(64, 4, true, 1_000_000);
    let auburn = patch_mean_rgb(&r.radiance(), 32, 12, 20, 12, 20);
    assert!(
        auburn[0] > auburn[2] * 1.4 && auburn[0] > 0.05,
        "auburn hair should scatter warm reddish TRT/TT energy, got {auburn:?}"
    );
}

#[test]
fn bead_blasted_aluminum_adds_closeup_micro_grain_without_shimmer() {
    // Macro close-up (mm-scale, camera ~25 mm above sphere surface at z=80): footprint ~0.09 mm/px at 128px.
    let mut r = Renderer::new(128, 128).expect("GPU required");
    let make_plate = |mat: Material, cam_z: f32| -> Scene {
        let mut s = base_scene();
        s.camera = Camera::lens(v3(0., 0., cam_z), Vec3::ZERO, 50., 0.);
        s.materials.push(mat);
        s.objects.push(Object { mesh: mesh::sphere(Vec3::ZERO, 80.0, 32, 48), material: 0 });
        s.lights.push(Softbox::aimed(Vec3::ZERO, 20., 25., 400., 160., 160., Vec3::splat(8.0)));
        s.world.hdri = Some(EnvironmentMap {
            width: 8,
            height: 4,
            pixels: vec![Vec3::splat(0.3); 32],
            ..Default::default()
        });
        s
    };

    let smooth_s = make_plate(Material::anodized("#8A8D93"), 100.0);
    r.set_scene(&smooth_s, &smooth_s.prepare());
    r.trace(64, 4, true, 1_000_000);
    let smooth_px = r.radiance();

    let bead_s = make_plate(Material::anodized_bead_blasted("#8A8D93"), 100.0);
    r.set_scene(&bead_s, &bead_s.prepare());
    r.trace(64, 4, true, 1_000_000);
    let bead_px = r.radiance();

    // Measure high-frequency local neighbor difference (removes smooth sphere curvature gradient).
    let hf_diff = |px: &[f32]| -> f32 {
        let mut acc = 0.0f64;
        let mut n = 0usize;
        for y in 32..96 {
            for x in 32..95 {
                let a = px[(y * 128 + x) * 4];
                let b = px[(y * 128 + x + 1) * 4];
                acc += (a - b).abs() as f64;
                n += 1;
            }
        }
        (acc / n as f64) as f32
    };
    let smooth_hf = hf_diff(&smooth_px);
    let bead_hf = hf_diff(&bead_px);
    assert!(
        bead_hf > smooth_hf * 1.15,
        "bead-blasted close-up should have richer micro-grain detail than smooth anodized (bead={bead_hf:.5}, smooth={smooth_hf:.5})"
    );
    let bead_mean = patch_mean_rgb(&bead_px, 128, 40, 88, 40, 88);
    let smooth_mean = patch_mean_rgb(&smooth_px, 128, 40, 88, 40, 88);
    assert!(
        (bead_mean[0] - smooth_mean[0]).abs() < smooth_mean[0] * 0.25 + 0.05,
        "bead-blasted aluminum should preserve macro reflectance (bead={bead_mean:?}, smooth={smooth_mean:?})"
    );
}

#[test]
fn rough_glass_nee_and_path_guiding_stay_unbiased() {
    let mut r = Renderer::new(32, 32).expect("GPU required");
    let mut s = base_scene();
    s.world.hdri = Some(EnvironmentMap {
        width: 8,
        height: 4,
        pixels: vec![Vec3::splat(1.0); 32],
        ..Default::default()
    });
    // Frosted clear glass sphere in a white furnace should stay near 1.0 (unbiased MIS).
    s.materials.push(Material::glass(Vec3::splat(1.0), 0.25));
    s.objects.push(Object { mesh: mesh::sphere(Vec3::ZERO, 1.0, 24, 48), material: 0 });
    r.set_scene(&s, &s.prepare());
    r.trace(64, 8, true, 1_000_000);
    let glass_furnace = patch_mean_rgb(&r.radiance(), 32, 12, 20, 12, 20);
    assert!(
        glass_furnace[0] > 0.92 && glass_furnace[0] <= 1.05,
        "rough glass GGX NEE + MIS white furnace must stay unbiased (~1.0), got {glass_furnace:?}"
    );

    // Path guiding active on progressive render (>= 32 spp) vs unguided baseline (16 spp).
    let mut s_guide = base_scene();
    s_guide.camera = Camera::lens(v3(0., 0., 4.0), Vec3::ZERO, 50., 0.);
    s_guide.materials.push(Material { specular: 0.0, ..Material::dielectric(Vec3::splat(0.8), 1.0) });
    s_guide.objects.push(Object { mesh: mesh::sphere(Vec3::ZERO, 1.2, 24, 48), material: 0 });
    s_guide.lights.push(Softbox::aimed(Vec3::ZERO, 35., 45., 4.5, 1.2, 1.2, Vec3::splat(16.0)));
    r.set_scene(&s_guide, &s_guide.prepare());
    r.trace(16, 4, true, 1_000_000);
    let unguided = patch_mean_rgb(&r.radiance(), 32, 12, 20, 12, 20);
    r.set_scene(&s_guide, &s_guide.prepare());
    r.trace(64, 4, true, 1_000_000);
    let guided = patch_mean_rgb(&r.radiance(), 32, 12, 20, 12, 20);
    let rel_err = (guided[0] - unguided[0]).abs() / unguided[0].max(1e-4);
    assert!(
        rel_err < 0.08 && guided[0] > 0.1,
        "path-guided diffuse render must match unguided mean within 8% (guided={guided:?}, unguided={unguided:?}, rel_err={rel_err:.4})"
    );
}

#[test]
fn hair_stays_hair_under_aniso_split_dispatch() {
    // Regression for Astra P1: hair (anisotropy == 0) alongside an anisotropic mesh
    // triggers aniso_split; pass 1 must retain SPEC2_HAIR instead of degrading hair to dielectric.
    let mut r = Renderer::new(48, 32).expect("GPU required");
    let make_scene = |with_aniso: bool| -> Scene {
        let mut s = base_scene();
        s.camera = Camera::lens(v3(0., 0., 4.8), Vec3::ZERO, 45., 0.);
        s.materials.push(Material::hair(v3(0.45, 0.12, 0.04), 0.25));
        s.materials.push(if with_aniso {
            Material { anisotropy: 0.85, ..Material::metal(Vec3::splat(0.8), 0.25) }
        } else {
            Material::metal(Vec3::splat(0.8), 0.25)
        });
        s.objects.push(Object { mesh: mesh::sphere(v3(-0.9, 0., 0.), 0.85, 24, 48), material: 0 });
        s.objects.push(Object { mesh: mesh::sphere(v3(1.1, 0., 0.), 0.85, 12, 16), material: 1 });
        s.lights.push(Softbox::aimed(Vec3::ZERO, 30., 35., 5., 2.2, 2.2, Vec3::splat(50.0)));
        s
    };
    let s_ref = make_scene(false);
    r.set_scene(&s_ref, &s_ref.prepare());
    r.trace(64, 4, true, 1_000_000);
    let hair_ref = patch_mean_rgb(&r.radiance(), 48, 8, 18, 12, 20);

    let s_split = make_scene(true);
    r.set_scene(&s_split, &s_split.prepare());
    r.trace(64, 4, true, 1_000_000);
    let hair_split = patch_mean_rgb(&r.radiance(), 48, 8, 18, 12, 20);

    let diff = (hair_split[0] - hair_ref[0]).abs() / hair_ref[0].max(1e-4);
    assert!(
        diff < 0.06,
        "hair ball must match with or without aniso_split (split={hair_split:?}, ref={hair_ref:?}, diff={diff:.4})"
    );
}

#[test]
fn restir_many_lights_and_ray_visibility_respect_light_linking() {
    // Regression for Astra P1 & Fable #6/#7:
    // 1) Native (> 8 lights -> ReSTIR DI) must honor light_link_masks.
    // 2) An unlinked lamp between a surface and a bright sky must not block the sky.
    let mut r = Renderer::new(32, 32).expect("GPU required");
    let mut s = base_scene();
    s.camera = Camera::lens(v3(0., 0., 4.0), Vec3::ZERO, 50., 0.);
    s.materials.push(Material::dielectric(Vec3::splat(0.8), 0.9)); // mat 0: group 1
    s.objects.push(Object { mesh: mesh::sphere(Vec3::ZERO, 1.0, 20, 32), material: 0 });
    // 1 linked cool-blue light + 9 unlinked bright red lights (10 total -> ReSTIR DI).
    s.lights.push(Softbox::aimed(Vec3::ZERO, 0., 20., 4.0, 1.5, 1.5, v3(0.0, 0.0, 20.0)));
    for k in 0..9 {
        let az = -40.0 + k as f32 * 10.0;
        s.lights.push(Softbox::aimed(Vec3::ZERO, az, 25., 3.5, 1.2, 1.2, v3(80.0, 0.0, 0.0)));
    }
    s.world.material_light_groups = vec![1];
    let mut masks = vec![1u32]; // light 0 -> group 1
    masks.extend(std::iter::repeat(2u32).take(9)); // lights 1..=9 -> group 2 only
    s.world.light_link_masks = masks;

    r.set_scene(&s, &s.prepare());
    r.instant_cycles = true;
    r.trace(32, 3, true, 1_000_000);
    r.instant_cycles = false;
    let px = patch_mean_rgb(&r.radiance(), 32, 12, 20, 12, 20);
    assert!(
        px[2] > 0.05 && px[0] < 0.005,
        "ReSTIR DI (> 8 lights) must exclude unlinked red lights from group-1 receiver, got {px:?}"
    );
}

fn floor_quad(y: f32, half: f32) -> pm_studio::mesh::Mesh {
    pm_studio::mesh::Mesh {
        positions: vec![
            v3(-half, y, -half), v3(-half, y, half), v3(half, y, half), v3(half, y, -half),
        ],
        normals: vec![v3(0., 1., 0.); 4],
        uvs: vec![[0., 0.], [0., 1.], [1., 1.], [1., 0.]],
        indices: vec![[0, 1, 2], [0, 2, 3]],
        ..Default::default()
    }
}

#[test]
fn rough_glass_caustics_do_not_double_count_with_photons() {
    // Regression for Fable #3: rough glass over a diffuse floor must not double-count
    // caustics when photon mapping is enabled alongside glass_exit_nee.
    let mut r = Renderer::new(32, 32).expect("GPU required");
    let mut s = base_scene();
    s.camera = Camera::lens(v3(0., 2.2, 4.2), v3(0., -0.3, 0.), 40., 0.);
    s.materials.push(Material::glass(Vec3::splat(0.98), 0.22));
    s.materials.push(Material::dielectric(Vec3::splat(0.8), 0.9));
    s.objects.push(Object { mesh: mesh::sphere(v3(0., 0.85, 0.), 0.75, 24, 48), material: 0 });
    s.objects.push(Object { mesh: floor_quad(0.0, 3.0), material: 1 });
    s.lights.push(Softbox::aimed(v3(0., 0., 0.), 0., 80., 4.0, 0.8, 0.8, Vec3::splat(40.0)));

    r.caustics_enabled = false;
    r.set_precomputed_caustics(false);
    r.set_scene(&s, &s.prepare());
    r.trace(128, 6, true, 1_000_000);
    let no_photons = patch_mean_rgb(&r.radiance(), 32, 10, 22, 18, 28);

    r.caustics_enabled = true;
    r.set_precomputed_caustics(true);
    r.set_scene(&s, &s.prepare());
    r.trace(128, 6, true, 1_000_000);
    let with_photons = patch_mean_rgb(&r.radiance(), 32, 10, 22, 18, 28);

    let ratio = with_photons[0] / no_photons[0].max(1e-4);
    assert!(
        (0.82..=1.18).contains(&ratio),
        "rough glass caustics with photons must not double-count (with={with_photons:?}, without={no_photons:?}, ratio={ratio:.3})"
    );
}

#[test]
fn inline_emissive_mesh_sampling_is_unbiased_and_low_variance() {
    // Regression for Astra P1: Adaptive (mode 0) and Native (mode 3) sample bright
    // emissive meshes directly with exact MIS reciprocity (no energy gain/loss).
    let mut r = Renderer::new(32, 32).expect("GPU required");
    let mut s = base_scene();
    s.camera = Camera::lens(v3(0., 1.8, 4.0), v3(0., 0., 0.), 42., 0.);
    s.materials.push(Material::dielectric(Vec3::splat(0.75), 0.9));
    s.materials.push(Material {
        emission: v3(40.0, 24.0, 10.0),
        ..Material::dielectric(Vec3::splat(0.1), 0.9)
    });
    s.objects.push(Object { mesh: floor_quad(0.0, 3.0), material: 0 });
    s.objects.push(Object { mesh: mesh::sphere(v3(0., 1.6, 0.), 0.22, 12, 24), material: 1 });

    r.set_scene(&s, &s.prepare());
    r.trace(64, 4, true, 1_000_000);
    let adaptive = patch_mean_rgb(&r.radiance(), 32, 10, 22, 14, 26);

    r.set_scene(&s, &s.prepare());
    r.instant_cycles = true;
    r.trace(64, 4, true, 1_000_000);
    r.instant_cycles = false;
    let native = patch_mean_rgb(&r.radiance(), 32, 10, 22, 14, 26);

    assert!(adaptive[0] > 0.15, "emissive mesh must illuminate floor in Adaptive, got {adaptive:?}");
    let rel = (native[0] - adaptive[0]).abs() / adaptive[0].max(1e-4);
    assert!(
        rel < 0.08,
        "Adaptive and Native inline emissive-mesh NEE must agree within 8% (adaptive={adaptive:?}, native={native:?}, rel={rel:.4})"
    );
}

#[test]
fn sss_stays_unbiased_with_path_guiding() {
    // Regression for Fable #1: SSS exit NEE must stay unbiased when path guiding activates (>= 32 spp).
    let mut r = Renderer::new(32, 32).expect("GPU required");
    let mut s = base_scene();
    s.camera = Camera::lens(v3(0., 0., 4.0), Vec3::ZERO, 50., 0.);
    s.materials.push(Material {
        subsurface: 0.35,
        ..Material::dielectric(v3(0.85, 0.55, 0.45), 0.4)
    });
    s.objects.push(Object { mesh: mesh::sphere(Vec3::ZERO, 1.0, 20, 32), material: 0 });
    s.lights.push(Softbox::aimed(Vec3::ZERO, 25., 35., 4.5, 1.5, 1.5, Vec3::splat(25.0)));

    r.set_scene(&s, &s.prepare());
    r.trace(16, 4, true, 1_000_000);
    let unguided = patch_mean_rgb(&r.radiance(), 32, 12, 20, 12, 20);

    r.set_scene(&s, &s.prepare());
    r.trace(64, 4, true, 1_000_000);
    let guided = patch_mean_rgb(&r.radiance(), 32, 12, 20, 12, 20);

    let rel = (guided[0] - unguided[0]).abs() / unguided[0].max(1e-4);
    assert!(
        rel < 0.08 && guided[0] > 0.05,
        "SSS with path guiding (>=32 spp) must match unguided mean within 8% (guided={guided:?}, unguided={unguided:?}, rel={rel:.4})"
    );
}

#[test]
fn hair_rotated_uv_tangent_matches_with_aniso_split() {
    // Regression for Astra Round 2 P1: hair tangents must survive the aniso_split
    // upstream gate in surface() so hair highlights match with and without aniso_split.
    let mut r = Renderer::new(48, 48).expect("GPU required");
    let mut s = base_scene();
    s.camera = Camera::lens(v3(0., 0.3, 3.6), Vec3::ZERO, 50., 0.);
    let hair = Material::hair(v3(0.45, 0.25, 0.12), 0.28);
    s.materials.push(hair);
    s.materials.push(Material {
        anisotropy: 0.7,
        ..Material::metal(v3(0.85, 0.85, 0.88), 0.25)
    });
    s.objects.push(Object { mesh: mesh::sphere(v3(-0.6, 0., 0.), 0.55, 24, 32), material: 0 });
    s.objects.push(Object { mesh: mesh::sphere(v3(0.9, 0., 0.), 0.35, 16, 24), material: 1 });
    s.lights.push(Softbox::aimed(Vec3::ZERO, 35., 45., 4.0, 1.0, 1.0, Vec3::splat(30.0)));

    // With aniso object present (aniso_split active)
    r.set_scene(&s, &s.prepare());
    r.trace(64, 4, true, 0);
    let with_split = patch_mean_rgb(&r.linear_beauty(), 48, 8, 22, 14, 34);

    // Without aniso object (no aniso_split)
    s.materials[1].anisotropy = 0.0;
    r.set_scene(&s, &s.prepare());
    r.trace(64, 4, true, 0);
    let without_split = patch_mean_rgb(&r.linear_beauty(), 48, 8, 22, 14, 34);

    let rel = (with_split[0] - without_split[0]).abs() / without_split[0].max(1e-4);
    assert!(
        rel < 0.06 && with_split[0] > 0.02,
        "Hair with aniso_split must match hair without aniso_split (with={with_split:?}, without={without_split:?}, rel={rel:.4})"
    );
}

#[test]
fn native_restir_floor_and_disjoint_receivers_stay_unbiased() {
    // Regression for Astra P1 & Fable Prod #1/#2:
    // 1) >8 lights in Native mode must respect light linking on the analytic floor
    //    AND across adjacent coplanar disjoint receivers without upward bias.
    // 2) Multi-step Native r.trace(64) must genuinely accumulate all 64 samples.
    let mut r = Renderer::new(48, 48).expect("GPU required");
    let mut s = base_scene();
    s.camera = Camera::lens(v3(0., 3.2, 3.8), v3(0., 0., 0.), 45., 0.);
    // mat 0: group 1 (left plate), mat 1: group 2 (right plate)
    s.materials.push(Material::dielectric(Vec3::splat(0.7), 0.85));
    s.materials.push(Material::dielectric(Vec3::splat(0.7), 0.85));
    s.world.material_light_groups = vec![1, 2];
    // Left half x in [-2, 0], right half x in [0, 2], coplanar at y = 0.02
    let left_quad = pm_studio::mesh::Mesh {
        positions: vec![v3(-2., 0.02, -2.), v3(-2., 0.02, 2.), v3(0., 0.02, 2.), v3(0., 0.02, -2.)],
        normals: vec![v3(0., 1., 0.); 4],
        uvs: vec![[0., 0.], [0., 1.], [1., 1.], [1., 0.]],
        indices: vec![[0, 1, 2], [0, 2, 3]],
        ..Default::default()
    };
    let right_quad = pm_studio::mesh::Mesh {
        positions: vec![v3(0., 0.02, -2.), v3(0., 0.02, 2.), v3(2., 0.02, 2.), v3(2., 0.02, -2.)],
        normals: vec![v3(0., 1., 0.); 4],
        uvs: vec![[0., 0.], [0., 1.], [1., 1.], [1., 0.]],
        indices: vec![[0, 1, 2], [0, 2, 3]],
        ..Default::default()
    };
    s.objects.push(Object { mesh: left_quad, material: 0 });
    s.objects.push(Object { mesh: right_quad, material: 1 });
    // 10 lights (>8 triggers ReSTIR DI in Native): 5 warm red linked to group 1 only, 5 cool blue linked to group 2 only
    for i in 0..5 {
        let a = -40. + i as f32 * 20.;
        s.lights.push(Softbox::aimed(Vec3::ZERO, a, 55., 4.0, 0.7, 0.7, v3(12., 0.5, 0.2)));
        s.world.light_link_masks.push(1);
    }
    for i in 0..5 {
        let a = -40. + i as f32 * 20.;
        s.lights.push(Softbox::aimed(Vec3::ZERO, a, 55., 4.0, 0.7, 0.7, v3(0.2, 0.5, 12.)));
        s.world.light_link_masks.push(2);
    }

    // Adaptive reference (64 spp)
    r.instant_cycles = false;
    r.set_scene(&s, &s.prepare());
    r.trace(64, 4, true, 0);
    let ref_left = patch_mean_rgb(&r.linear_beauty(), 48, 8, 22, 16, 32);
    let ref_right = patch_mean_rgb(&r.linear_beauty(), 48, 26, 40, 16, 32);

    // Native (64 spp multi-step)
    r.instant_cycles = true;
    r.set_scene(&s, &s.prepare());
    r.trace(64, 4, true, 0);
    let nat_left = patch_mean_rgb(&r.linear_beauty(), 48, 8, 22, 16, 32);
    let nat_right = patch_mean_rgb(&r.linear_beauty(), 48, 26, 40, 16, 32);
    r.instant_cycles = false;

    let left_ratio = nat_left[0] / ref_left[0].max(1e-4);
    let right_ratio = nat_right[2] / ref_right[2].max(1e-4);
    assert!(
        (0.88..=1.12).contains(&left_ratio) && (0.88..=1.12).contains(&right_ratio),
        "Native ReSTIR >8 lights with disjoint light groups must match Adaptive without bias (ref_l={ref_left:?}, nat_l={nat_left:?}, ref_r={ref_right:?}, nat_r={nat_right:?})"
    );
    // Strict channel isolation across the seam
    assert!(nat_left[2] < nat_left[0] * 0.15, "left group 1 plate must not leak blue group 2 light: {nat_left:?}");
    assert!(nat_right[0] < nat_right[2] * 0.15, "right group 2 plate must not leak red group 1 light: {nat_right:?}");
}

/// Small street lamps in haze above a wet road, the classic night exterior.
/// Their halos and their streaks in the water are tiny targets for chance.
#[test]
fn native_lamps_in_haze_and_on_wet_ground_match_the_reference() {
    const N: usize = 64;
    let mut r = Renderer::new(N as u32, N as u32).expect("GPU required");
    let mut s = base_scene();
    s.camera = Camera::lens(v3(0., 1.2, 6.), v3(0., 1., 0.), 35., 0.);
    let mut road = Material::dielectric(Vec3::splat(0.05), 0.9);
    road.coat = 1.;
    road.coat_roughness = 0.12;
    s.materials.push(road);
    s.objects.push(Object { mesh: floor_quad(0., 20.), material: 0 });
    for i in 0..6 {
        let below = v3(-2.5 + i as f32, 1.2, -1.5);
        s.lights.push(Softbox::aimed(below, 180., 60., 1.2, 0.08, 0.08, v3(9., 6., 3.)));
    }
    s.world.atmosphere.density = 0.05;
    s.world.atmosphere.anisotropy = 0.3;
    s.world.atmosphere.distance = 20.;
    r.set_scene(&s, &s.prepare());
    r.trace(1024, 4, true, 0);
    if !r.uses_hardware_rt() { return; }
    let reference = r.linear_beauty();
    r.instant_cycles = true;
    let mut frames = Vec::new();
    for seed in 0..16 {
        r.set_time_seed(seed);
        r.set_scene(&s, &s.prepare());
        r.trace(4, 4, true, 0);
        frames.push(r.linear_beauty());
    }
    r.instant_cycles = false;
    // Rows above the lamps and below the horizon, away from the lamps.
    for (name, y0, y1) in [("haze", 2, 13), ("road", 40, 60)] {
        let expected = patch_mean_rgb(&reference, N, 8, 56, y0, y1)[1];
        let mean = frames.iter().map(|f| patch_mean_rgb(f, N, 8, 56, y0, y1)[1]).sum::<f32>() / frames.len() as f32;
        let mut spread = 0.;
        for y in y0..y1 {
            for x in 8..56 {
                let v = |f: &Vec<f32>| f[(y * N + x) * 4 + 1];
                let m = frames.iter().map(v).sum::<f32>() / frames.len() as f32;
                spread += frames.iter().map(|f| (v(f) - m).powi(2)).sum::<f32>() / (frames.len() - 1) as f32;
            }
        }
        let noise = (spread / ((y1 - y0) * 48) as f32).sqrt() / mean;
        eprintln!("{name}: native {mean} reference {expected} noise {noise}");
        assert!((mean / expected - 1.).abs() < 0.06, "{name}: native {mean}, reference {expected}");
        assert!(noise < 1.5, "{name}: noise {noise} of the mean");
    }
}

#[test]
fn rough_glass_exit_matches_hdri_and_lamp_with_photons() {
    // Regression for Astra Round 2 P1: exiting rough glass with photons enabled must
    // preserve exact MIS for sky/environment hits when exit NEE is suppressed on caustic chains.
    let mut r = Renderer::new(48, 48).expect("GPU required");
    let mut s = base_scene();
    s.camera = Camera::lens(v3(0., 0.8, 3.6), v3(0., 0.0, 0.), 42., 0.);
    s.environment = (v3(1.2, 1.3, 1.5), v3(0.9, 0.95, 1.0));
    s.materials.push(Material::glass(Vec3::splat(0.98), 0.25));
    s.objects.push(Object { mesh: mesh::sphere(Vec3::ZERO, 0.85, 24, 40), material: 0 });
    s.lights.push(Softbox::aimed(Vec3::ZERO, 30., 50., 4.0, 0.8, 0.8, Vec3::splat(15.0)));

    r.caustics_enabled = false;
    r.set_precomputed_caustics(false);
    r.set_scene(&s, &s.prepare());
    r.trace(128, 6, true, 0);
    let no_photons = patch_mean_rgb(&r.linear_beauty(), 48, 16, 32, 16, 32);

    r.caustics_enabled = true;
    r.set_precomputed_caustics(true);
    r.set_scene(&s, &s.prepare());
    r.trace(128, 6, true, 0);
    let with_photons = patch_mean_rgb(&r.linear_beauty(), 48, 16, 32, 16, 32);

    let ratio = with_photons[0] / no_photons[0].max(1e-4);
    assert!(
        (0.90..=1.10).contains(&ratio),
        "Rough glass under HDRI+lamp must match with photons ON vs OFF (with={with_photons:?}, without={no_photons:?}, ratio={ratio:.3})"
    );
}

#[test]
fn photon_caustics_do_not_bleed_across_linked_receiver_boundary() {
    // Regression for Astra Round 3 P1 & Cycles light-linking semantics:
    // 1. A group-2 light cannot focus caustic photons through a group-1 glass lens onto a
    //    group-2 receiver (light linking applies at the directly illuminated lens surface).
    // 2. A group-1 light focusing through a group-1 glass lens keeps receiver photon cells
    //    partitioned by light_group across a coplanar seam without corrupting either side.
    let mut r = Renderer::new(48, 48).expect("GPU required");
    let make_scene = |light_mask: u32| {
        let mut s = base_scene();
        s.camera = Camera::lens(v3(0., 3.0, 2.2), v3(0., 0.0, 0.), 42., 0.);
        s.materials.push(Material::glass(Vec3::splat(0.99), 0.0));
        s.materials.push(Material::dielectric(Vec3::splat(0.65), 0.9));
        s.materials.push(Material::dielectric(Vec3::splat(0.65), 0.9));
        s.world.material_light_groups = vec![1, 1, 2];
        let left_quad = pm_studio::mesh::Mesh {
            positions: vec![v3(-2., 0., -2.), v3(-2., 0., 2.), v3(0., 0., 2.), v3(0., 0., -2.)],
            normals: vec![v3(0., 1., 0.); 4],
            uvs: vec![[0., 0.], [0., 1.], [1., 1.], [1., 0.]],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        };
        let right_quad = pm_studio::mesh::Mesh {
            positions: vec![v3(0., 0., -2.), v3(0., 0., 2.), v3(2., 0., 2.), v3(2., 0., -2.)],
            normals: vec![v3(0., 1., 0.); 4],
            uvs: vec![[0., 0.], [0., 1.], [1., 1.], [1., 0.]],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        };
        s.objects.push(Object { mesh: mesh::sphere(v3(0., 0.9, 0.), 0.65, 24, 48), material: 0 });
        s.objects.push(Object { mesh: left_quad, material: 1 });
        s.objects.push(Object { mesh: right_quad, material: 2 });
        s.lights.push(Softbox::aimed(v3(0., 0., 0.), 0., 88., 4.0, 0.5, 0.5, v3(320., 80., 20.)));
        s.world.light_link_masks = vec![light_mask];
        s
    };

    // Case 1: group-2 light illuminating group-2 right plate, blocked from group-1 glass lens.
    // Under the opaque glass shadow, the right plate must stay dark — zero caustic photons
    // may pass through the unlinked group-1 glass lens.
    let s_unlinked_lens = make_scene(2);
    r.caustics_enabled = true;
    r.set_precomputed_caustics(true);
    r.set_scene(&s_unlinked_lens, &s_unlinked_lens.prepare());
    r.trace(64, 6, true, 0);
    let right_with_phot = patch_mean_rgb(&r.linear_beauty(), 48, 24, 30, 26, 34);
    assert!(
        right_with_phot[0] < 0.03,
        "group-2 light must not emit caustic photons through unlinked group-1 glass (right_shadow={right_with_phot:?})"
    );

    // Case 2: group-1 light illuminating group-1 glass lens casts real caustic onto both plates.
    let s_linked_lens = make_scene(1);
    r.caustics_enabled = true;
    r.set_precomputed_caustics(true);
    r.set_scene(&s_linked_lens, &s_linked_lens.prepare());
    r.trace(64, 6, true, 0);
    let linked_px = r.linear_beauty();
    let left_linked = patch_mean_rgb(&linked_px, 48, 14, 24, 24, 38);
    let right_linked = patch_mean_rgb(&linked_px, 48, 24, 34, 24, 38);
    assert!(
        left_linked[0] > 0.1 && right_linked[0] > 0.05,
        "group-1 lens caustic must illuminate both sides of the seam (left={left_linked:?}, right={right_linked:?})"
    );
}

#[test]
fn native_continuation_reset_false_accumulates_equivalently() {
    // Regression for Astra Round 3 P2: Native continuation traces (reset=false) must
    // keep advancing native_steps instead of resetting prev_steps to 0 and overwriting.
    let mut r = Renderer::new(32, 32).expect("GPU required");
    let mut s = base_scene();
    s.camera = Camera::lens(v3(0., 1.8, 4.0), v3(0., 0.4, 0.), 45., 0.);
    s.materials.push(Material::dielectric(v3(0.6, 0.55, 0.5), 0.75));
    s.objects.push(Object { mesh: floor_quad(0., 4.0), material: 0 });
    s.objects.push(Object { mesh: mesh::sphere(v3(0., 0.5, 0.), 0.5, 20, 32), material: 0 });
    s.lights.push(Softbox::aimed(Vec3::ZERO, 30., 50., 4.0, 1.0, 1.0, Vec3::splat(20.0)));

    r.instant_cycles = true;
    r.set_scene(&s, &s.prepare());
    r.set_time_seed(0);
    r.trace(32, 4, true, 0);
    let single = r.linear_beauty();

    r.set_scene(&s, &s.prepare());
    r.set_time_seed(0);
    r.trace(16, 4, true, 0);
    r.trace(16, 4, false, 0);
    let split = r.linear_beauty();
    r.instant_cycles = false;

    let m_single = patch_mean_rgb(&single, 32, 6, 26, 6, 26);
    let m_split = patch_mean_rgb(&split, 32, 6, 26, 6, 26);
    let rel = (m_split[0] - m_single[0]).abs() / m_single[0].max(1e-4);
    assert!(
        rel < 0.03 && m_split[0] > 0.05,
        "Native split (16+16 with reset=false) must match single 32-spp trace within 3% (single={m_single:?}, split={m_split:?}, rel={rel:.4})"
    );
}

/// Two soft boxes and a dim room in an HDR photograph, on a matte ball.
#[test]
fn native_hdri_light_is_even_and_unbiased() {
    const N: usize = 64;
    let mut r = Renderer::new(N as u32, N as u32).expect("GPU required");
    let mut s = base_scene();
    s.camera = Camera::lens(v3(0., 0., 4.), Vec3::ZERO, 60., 0.);
    s.materials.push(Material::dielectric(Vec3::splat(0.6), 0.5));
    s.objects.push(Object { mesh: mesh::sphere(Vec3::ZERO, 1.0, 96, 192), material: 0 });
    let (width, height) = (256usize, 128usize);
    let mut pixels = vec![Vec3::splat(0.1); width * height];
    for (x0, y0, w, h, light) in [(20, 20, 24, 16, 20.), (150, 40, 10, 30, 40.)] {
        for y in y0..y0 + h {
            for x in x0..x0 + w { pixels[y * width + x] = Vec3::splat(light); }
        }
    }
    s.world.hdri = Some(EnvironmentMap { width: width as u32, height: height as u32, pixels, ..Default::default() });
    r.set_scene(&s, &s.prepare());
    r.trace(2048, 2, true, 0);
    if !r.uses_hardware_rt() { return; }
    let reference = r.linear_beauty();
    r.instant_cycles = true;
    let mut frames = Vec::new();
    for seed in 0..16 {
        r.set_time_seed(seed);
        r.set_scene(&s, &s.prepare());
        r.trace(8, 2, true, 0);
        frames.push(r.linear_beauty());
    }
    r.instant_cycles = false;
    let expected = patch_mean_rgb(&reference, N, 24, 40, 24, 40)[1];
    let mean = frames.iter().map(|f| patch_mean_rgb(f, N, 24, 40, 24, 40)[1]).sum::<f32>() / 16.;
    let mut spread = 0.;
    for y in 24..40 {
        for x in 24..40 {
            let v = |f: &Vec<f32>| f[(y * N + x) * 4 + 1];
            let m = frames.iter().map(v).sum::<f32>() / 16.;
            spread += frames.iter().map(|f| (v(f) - m).powi(2)).sum::<f32>() / 15.;
        }
    }
    let noise = (spread / 256.).sqrt() / mean;
    eprintln!("native {mean} reference {expected} noise {noise}");
    assert!((mean / expected - 1.).abs() < 0.03, "native {mean}, reference {expected}");
    // Eight tries a sample, spread evenly. Independent picks scatter by 0.37.
    assert!(noise < 0.1, "noise {noise} of the mean");
}

/// Exports a 64-pixel frame sixteen times and holds each patch (name, columns,
/// rows, most noise) to a long render.
fn native_matches_reference(s: &Scene, patches: &[(&str, [usize; 2], [usize; 2], f32)]) {
    const N: usize = 64;
    let mut r = Renderer::new(N as u32, N as u32).expect("GPU required");
    r.set_scene(s, &s.prepare());
    r.trace(1024, 8, true, 0);
    if !r.uses_hardware_rt() { return; }
    let reference = r.linear_beauty();
    r.instant_cycles = true;
    let mut frames = Vec::new();
    for seed in 0..16 {
        r.set_time_seed(seed);
        r.set_scene(s, &s.prepare());
        r.trace(4, 8, true, 0);
        frames.push(r.linear_beauty());
    }
    r.instant_cycles = false;
    for &(name, [x0, x1], [y0, y1], most) in patches {
        let expected = patch_mean_rgb(&reference, N, x0, x1, y0, y1)[1];
        let mean = frames.iter().map(|f| patch_mean_rgb(f, N, x0, x1, y0, y1)[1]).sum::<f32>() / 16.;
        let mut spread = 0.;
        for y in y0..y1 {
            for x in x0..x1 {
                let v = |f: &Vec<f32>| f[(y * N + x) * 4 + 1];
                let m = frames.iter().map(v).sum::<f32>() / 16.;
                spread += frames.iter().map(|f| (v(f) - m).powi(2)).sum::<f32>() / 15.;
            }
        }
        let noise = (spread / ((x1 - x0) * (y1 - y0)) as f32).sqrt() / mean;
        eprintln!("{name}: native {mean} reference {expected} noise {noise}");
        assert!((mean / expected - 1.).abs() < 0.05, "{name}: native {mean}, reference {expected}");
        assert!(noise < most, "{name}: noise {noise} of the mean");
    }
}

fn upright_quad(z: f32, sign: f32) -> pm_studio::mesh::Mesh {
    let mut m = floor_quad(0., 2.);
    for p in &mut m.positions { *p = v3(p.x, -sign * p.z, z); }
    for n in &mut m.normals { *n = v3(0., 0., sign); }
    m
}

fn glowing_rod(s: &mut Scene, x: f32, z: f32) {
    let mut rod = Material::dielectric(Vec3::ZERO, 0.5);
    rod.emission = v3(30., 20., 10.);
    s.materials.push(rod);
    let mut mesh = mesh::sphere(Vec3::ZERO, 1., 12, 24);
    for p in &mut mesh.positions { *p = v3(p.x * 0.04 + x, p.y, p.z * 0.04 + z); }
    s.objects.push(Object { mesh, material: s.materials.len() - 1 });
}

/// A dim wall and a glowing rod, both seen only through a frosted pane.
#[test]
fn native_glow_through_frosted_glass_matches_the_reference() {
    let mut s = base_scene();
    s.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 60., 0.);
    s.materials.push(Material::glass(Vec3::splat(0.97), 0.3));
    s.materials.push(Material::dielectric(Vec3::splat(0.5), 0.9));
    s.objects.push(Object { mesh: upright_quad(0.04, 1.), material: 0 });
    s.objects.push(Object { mesh: upright_quad(-0.04, -1.), material: 0 });
    s.objects.push(Object { mesh: upright_quad(-2., 1.), material: 1 });
    glowing_rod(&mut s, -0.5, -1.);
    // Beside the rod's bright core, and the wall. Left to chance, the wall
    // scatters by three.
    native_matches_reference(&s, &[("spread", [8, 18], [16, 48], 1.), ("wall", [40, 60], [16, 48], 1.5)]);
}

/// The air and a ball of wax, lit by nothing but a glowing rod.
#[test]
fn native_glow_in_haze_and_wax_matches_the_reference() {
    let mut s = base_scene();
    s.camera = Camera::lens(v3(0., 0., 5.), Vec3::ZERO, 60., 0.);
    let mut wax = Material::dielectric(Vec3::splat(0.8), 0.5);
    wax.subsurface = 0.05;
    s.materials.push(wax);
    s.objects.push(Object { mesh: mesh::sphere(v3(0.6, 0., 0.), 0.5, 48, 96), material: 0 });
    glowing_rod(&mut s, -0.7, 0.);
    // Left to chance, the wax scatters by three.
    native_matches_reference(&s, &[("wax", [30, 40], [26, 38], 1.5)]);
    s.world.atmosphere.density = 0.1;
    s.world.atmosphere.anisotropy = 0.3;
    s.world.atmosphere.distance = 20.;
    native_matches_reference(&s, &[("haze", [4, 60], [2, 14], 0.4)]);
}

#[cfg(all(feature = "oidn", target_os = "macos"))]
fn boxed(center: Vec3, h: Vec3) -> mesh::Mesh {
    let mut m = mesh::Mesh::default();
    for (n, u, v) in [
        (v3(1., 0., 0.), v3(0., 0., -1.), Vec3::Y),
        (v3(-1., 0., 0.), v3(0., 0., 1.), Vec3::Y),
        (Vec3::Y, v3(1., 0., 0.), v3(0., 0., -1.)),
        (-Vec3::Y, v3(1., 0., 0.), v3(0., 0., 1.)),
        (v3(0., 0., 1.), v3(1., 0., 0.), Vec3::Y),
        (v3(0., 0., -1.), v3(-1., 0., 0.), Vec3::Y),
    ] {
        let at = m.positions.len() as u32;
        for (a, b) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
            let p = n + u * a + v * b;
            m.positions.push(center + v3(p.x * h.x, p.y * h.y, p.z * h.z));
            m.normals.push(n);
            m.uvs.push([(a + 1.) / 2., (b + 1.) / 2.]);
        }
        m.indices.extend([[at, at + 1, at + 2], [at, at + 2, at + 3]]);
    }
    m
}

/// Light strips beside a polished floor, which the filter alone leaves ragged.
#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn second_look_steadies_thin_lights_and_leaves_clean_frames_alone() {
    let mut strips = Scene {
        camera: Camera::lens(v3(0.3, 1.3, 5.), v3(0., 1.1, -6.), 28., 0.),
        ..base_scene()
    };
    let add = |s: &mut Scene, mesh, material| {
        s.materials.push(material);
        s.objects.push(Object { mesh, material: s.materials.len() - 1 });
    };
    add(&mut strips, boxed(v3(0., -0.05, -2.), v3(1.6, 0.05, 8.)), Material::dielectric(Vec3::splat(0.08), 0.08));
    add(&mut strips, boxed(v3(0., 1.35, -10.), v3(1.6, 1.4, 0.05)), Material::dielectric(Vec3::splat(0.3), 0.6));
    for i in 0..5 {
        let mut strip = Material::dielectric(Vec3::ZERO, 0.5);
        strip.emission = v3(6., 14., 22.);
        add(&mut strips, boxed(v3(-1.58, 1.35, 3. - 2. * i as f32), v3(0.01, 1.2, 0.02)), strip);
    }
    let mut matte = base_scene();
    matte.environment = (Vec3::splat(0.6), Vec3::splat(0.6));
    add(&mut matte, boxed(Vec3::ZERO, v3(4., 4., 0.1)), Material::dielectric(Vec3::splat(0.5), 0.9));

    let mut r = Renderer::new(320, 180).expect("GPU required");
    let mut frames = |s: &Scene, refine: bool, scale: u32| -> Option<Vec<Vec<u8>>> {
        r.refine = refine;
        (0..6).map(|seed| {
            r.set_time_seed(seed);
            r.set_scene(s, &s.prepare());
            r.uses_hardware_rt().then(|| r.render_instant_cycles(scale, 6, pm_studio::oidn::Quality::Balanced).unwrap().0)
        }).collect()
    };
    // Mean level, and how much one seed differs from the next.
    let judge = |f: &[Vec<u8>]| {
        let n = (f[0].len() * f.len()) as f64;
        let mean = f.iter().flatten().map(|&v| f64::from(v)).sum::<f64>() / n;
        let noise = f.windows(2).flat_map(|w| w[0].iter().zip(&w[1])).map(|(&a, &b)| f64::from(a.abs_diff(b))).sum::<f64>()
            / (n * (f.len() - 1) as f64 / f.len() as f64);
        (mean, noise)
    };
    let Some(once) = frames(&strips, false, 1) else { return };
    let twice = frames(&strips, true, 1).unwrap();
    let long = frames(&strips, true, 64).unwrap();
    let (once, twice, long) = (judge(&once), judge(&twice), judge(&long));
    eprintln!("once {once:?} twice {twice:?} long {long:?}");
    assert!(twice.1 < 0.85 * once.1, "noise {} then {}", once.1, twice.1);
    assert!((twice.0 - long.0).abs() < (once.0 - long.0).abs() + 0.15, "level {} and {}, long {}", once.0, twice.0, long.0);
    assert!(frames(&matte, false, 1) == frames(&matte, true, 1), "a clean frame changed");
}

/// The faint reflections in a glazed cup out of focus, which the lighter
/// filter smears differently in every frame.
#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn exports_keep_faint_reflections_in_a_glaze() {
    for lens in [0., 0.12] {
        let mut s = Scene { camera: Camera::lens(v3(0., 0.5, 5.), Vec3::ZERO, 45., lens), ..base_scene() };
        let mut add = |mesh, material| {
            s.materials.push(material);
            s.objects.push(Object { mesh, material: s.materials.len() - 1 });
        };
        let glaze = |c, rough| Material { coat: 1., coat_roughness: 0.03, ..Material::dielectric(c, rough) };
        add(mesh::sphere(Vec3::ZERO, 1., 64, 128), glaze(Vec3::splat(0.06), 0.3));
        // Bands on a glazed plate, for the ball to reflect.
        for i in 0..24 {
            let blue = i % 2 == 0;
            add(boxed(v3(-3. + 0.25 * i as f32, -1.05, 0.), v3(0.125, 0.05, 4.)),
                glaze(if blue { v3(0.02, 0.05, 0.3) } else { Vec3::splat(0.8) }, 0.3));
        }
        s.environment = (Vec3::splat(0.5), Vec3::splat(0.3));
        s.lights.push(Softbox::aimed(Vec3::ZERO, 60., 30., 6., 0.6, 0.6, Vec3::splat(20.)));
        let mut r = Renderer::new(320, 180).expect("GPU required");
        let mut frames = |export: bool, scale: u32, seeds: std::ops::Range<u32>| -> Option<Vec<Vec<u8>>> {
            r.export_temporal = export;
            seeds.map(|seed| {
                r.reset_export_temporal();
                r.set_time_seed(seed);
                r.set_scene(&s, &s.prepare());
                r.uses_hardware_rt().then(|| r.render_instant_cycles(scale, 6, pm_studio::oidn::Quality::Balanced).unwrap().0)
            }).collect()
        };
        let Some(long) = frames(false, 128, 0..1) else { return };
        let mut error = |export| {
            // The least rays an export gets. Eight frames can differ from the
            // next eight by more than this gains.
            let f = frames(export, 2, 1..49).unwrap();
            f.iter().map(|f| {
                (50..130).flat_map(|y| (120..200).map(move |x| (y * 320 + x) * 4 + 1))
                    .map(|i| f64::from(f[i].abs_diff(long[0][i]))).sum::<f64>() / 6400.
            }).sum::<f64>() / 48.
        };
        let (light, export) = (error(false), error(true));
        eprintln!("lens {lens}: error {light}, exported {export}");
        assert!(export < 0.95 * light, "lens {lens}: error {light}, exported {export}");
    }
}

/// A small lamp in a corner of two mirrors lights the same streaks on a rough
/// floor as real lamps standing where the mirrors show it.
#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn lamps_in_flat_mirrors_light_rough_floors_like_real_ones() {
    let lamp = v3(0.9, 1.1, 0.4);
    let room = |mirrored: bool| {
        let mut s = Scene {
            camera: Camera::lens(v3(0.9, 1.3, 4.), v3(-0.6, 0.3, 0.), 35., 0.),
            ..base_scene()
        };
        let mut add = |mesh, material| {
            s.materials.push(material);
            s.objects.push(Object { mesh, material: s.materials.len() - 1 });
        };
        add(boxed(v3(0., -0.05, 0.), v3(30., 0.05, 30.)), Material::metal(Vec3::splat(0.6), 0.2));
        // Two mirrors meeting at x = -2, z = -2.
        if mirrored {
            add(boxed(v3(0., 10., -2.05), v3(30., 10., 0.05)), Material::metal(Vec3::splat(1.), 0.));
            add(boxed(v3(-2.05, 10., 0.), v3(0.05, 10., 30.)), Material::metal(Vec3::splat(1.), 0.));
        }
        for x in [lamp.x, -4. - lamp.x] {
            for z in [lamp.z, -4. - lamp.z] {
                if !mirrored || (x == lamp.x && z == lamp.z) {
                    s.extra_lights.push(pm_studio::scene::GpuLight::sphere(v3(x, lamp.y, z), 0.03, Vec3::splat(400.)));
                }
            }
        }
        s
    };
    let (w, h) = (320, 180);
    let mut r = Renderer::new(w, h).expect("GPU required");
    let mut frame = |s: &Scene, scale| {
        r.set_scene(s, &s.prepare());
        r.uses_hardware_rt().then(|| r.render_instant_cycles(scale, 6, pm_studio::oidn::Quality::Balanced).unwrap().0)
    };
    let Some(mirrors) = frame(&room(true), 1) else { return };
    let real = frame(&room(false), 4).unwrap();
    let mean = |px: &[u8]| px.iter().map(|&v| f64::from(v)).sum::<f64>() / px.len() as f64;
    let error = mirrors.iter().zip(&real).map(|(&a, &b)| f64::from(a.abs_diff(b))).sum::<f64>() / real.len() as f64;
    eprintln!("mirrors {} real {} error {error}", mean(&mirrors), mean(&real));
    assert!(mean(&real) > 5., "the floor must be lit");
    assert!(error < 0.35, "error {error}");
}

#[cfg(all(feature = "oidn", target_os = "macos"))]
fn mean_green_difference(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let sum: f64 = a.chunks_exact(4).zip(b.chunks_exact(4))
        .map(|(p, q)| f64::from(p[1].abs_diff(q[1]))).sum();
    sum / (a.len() / 4) as f64
}

/// With no blockers, disabling a panel's shadows should preserve the
/// reflection. A dark glossy face makes rare bright paths especially visible.
#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn shadowless_softbox_reflection_is_stable_and_keeps_its_energy() {
    use pm_studio::oidn::Quality;
    use pm_studio::scene::GpuLight;

    let mut s = base_scene();
    s.materials.push(Material::dielectric(Vec3::splat(0.0004), 0.18));
    s.objects.push(Object {
        mesh: boxed(v3(0., 0., -0.05), v3(4., 4., 0.05)),
        material: 0,
    });
    // Ordinary panels use both reflected rays and direct light samples.
    // With no objects in the way they provide an independent reference.
    let panels = [
        Softbox::aimed(Vec3::ZERO, 5., 0., 3., 3., 1.4, Vec3::splat(4.)),
        Softbox::aimed(Vec3::ZERO, -40., 0., 3., 0.2, 2., Vec3::splat(8.)),
        Softbox::aimed(Vec3::ZERO, 40., 0., 3., 0.2, 2., Vec3::splat(8.)),
        Softbox::aimed(Vec3::ZERO, 0., 28., 3., 2., 0.2, Vec3::splat(5.)),
    ];
    s.extra_lights = panels.iter().map(GpuLight::from).collect();
    let mut r = Renderer::new(192, 108).expect("GPU required");
    r.set_scene(&s, &s.prepare());
    if !r.uses_hardware_rt() { return; }
    let reference = r.render_instant_cycles(32, 4, Quality::Balanced).unwrap().0;
    // Four lights exercise the small-rig path, where choosing just one
    // light per sample can add further variance.
    for light in &mut s.extra_lights {
        *light = light.without_shadows();
    }
    let mut frame = |seed| {
        r.set_time_seed(seed);
        r.set_scene(&s, &s.prepare());
        r.render_instant_cycles(1, 4, Quality::Balanced).unwrap().0
    };
    let a = frame(1);
    let b = frame(2);
    let error = mean_green_difference(&a, &reference);
    let noise = mean_green_difference(&a, &b);
    eprintln!("shadowless panel error {error}, noise {noise}");
    assert!(reference[4 * (54 * 192 + 96) + 1] > 60, "missing highlight");
    assert!(error < 0.85, "reflection error {error}");
    assert!(noise < 0.75, "reflection flicker {noise}");
}

/// Highlights on small curved inlays can flicker even when the surrounding
/// face is flat enough that the tile's average contrast is low.
#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn fine_detail_budget_stabilizes_small_reflectors() {
    use pm_studio::oidn::Quality;

    let mut s = base_scene();
    s.materials.push(Material::dielectric(Vec3::splat(0.001), 0.3));
    s.materials.push(Material::metal(Vec3::splat(0.3), 0.2));
    s.objects.push(Object {
        mesh: boxed(v3(0., 0., -0.05), v3(4., 4., 0.05)),
        material: 0,
    });
    for i in -3..=3 {
        s.objects.push(Object {
            mesh: mesh::sphere(v3(i as f32 * 0.42, 0., 0.), 0.10, 24, 48),
            material: 1,
        });
    }
    s.lights.push(Softbox::aimed(Vec3::ZERO, 25., 18., 3., 0.6, 1., Vec3::splat(6.)));
    let mut r = Renderer::new(192, 108).expect("GPU required");
    r.set_scene(&s, &s.prepare());
    if !r.uses_hardware_rt() { return; }

    let mut flicker = |budget| {
        r.detail_samples = budget;
        let mut previous = None;
        let mut delta = 0u64;
        for seed in 0..4 {
            r.set_time_seed(seed);
            r.set_scene(&s, &s.prepare());
            let pixels = r.render_instant_cycles(1, 4, Quality::Balanced).unwrap().0;
            let strip = pixels[48 * 192 * 4..60 * 192 * 4].to_vec();
            if let Some(last) = previous.replace(strip.clone()) {
                delta += last.iter().zip(strip).map(|(a, b)| u64::from(a.abs_diff(b))).sum::<u64>();
            }
        }
        delta
    };
    let coarse = flicker(16);
    let fine = flicker(128);
    eprintln!("inlay flicker {coarse} -> {fine}");
    assert!(fine * 4 < coarse * 3, "small highlights still flicker");
}

/// A glossy surface behind a window never receives a primary ray. The
/// light proposal must still resolve the narrow reflection after refraction.
#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn glossy_highlight_behind_clear_glass() {
    use pm_studio::oidn::Quality;
    use pm_studio::scene::GpuLight;

    let mut s = base_scene();
    s.materials.push(Material::metal(Vec3::splat(0.28), 0.1));
    s.materials.push(Material::glass(Vec3::splat(1.), 0.005));
    s.objects.push(Object { mesh: boxed(v3(0., 0., -0.05), v3(4., 4., 0.05)), material: 0 });
    s.objects.push(Object { mesh: boxed(v3(0., 0., 0.1), v3(4., 4., 0.025)), material: 1 });
    let panel = Softbox::aimed(Vec3::ZERO, 5., 0., 3., 3., 1.4, Vec3::splat(1.6));
    s.extra_lights.push(GpuLight::from(&panel).without_shadows());
    let mut r = Renderer::new(128, 72).expect("GPU required");
    r.set_scene(&s, &s.prepare());
    if !r.uses_hardware_rt() { return; }
    let mut frame = |seed, scale| {
        r.set_time_seed(seed);
        r.set_scene(&s, &s.prepare());
        r.render_instant_cycles(scale, 6, Quality::Balanced).unwrap().0
    };
    let a = frame(1, 1);
    let b = frame(2, 1);
    let reference = frame(3, 32);
    let error = mean_green_difference(&a, &reference);
    let noise = mean_green_difference(&a, &b);
    assert!(reference[4 * (36 * 128 + 64) + 1] > 120, "missing reflection through glass");
    assert!(error < 2., "covered reflector error {error}");
    assert!(noise < 1.8, "covered reflector flicker {noise}");
}
