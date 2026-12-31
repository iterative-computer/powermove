use pm_studio::{
    gpu::Renderer,
    math::{Vec3, v3},
    mesh,
    scene::{Camera, GpuLight, GpuMaterial, GpuTextureMap, GpuTri, Material, Object, Scene},
};

fn scene() -> Scene {
    Scene {
        meters_per_unit: 1.,
        world: Default::default(),
        objects: vec![],
        materials: vec![],
        lights: vec![],
        extra_lights: vec![],
        camera: Camera::lens(v3(0., 0., 4.), Vec3::ZERO, 50., 0.),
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
fn plane(z: f32) -> mesh::Mesh {
    mesh::Mesh {
        positions: vec![
            v3(-5., -5., z),
            v3(5., -5., z),
            v3(5., 5., z),
            v3(-5., 5., z),
        ],
        normals: vec![v3(0., 0., 1.); 4],
        uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
        indices: vec![[0, 1, 2], [0, 2, 3]],
        ..Default::default()
    }
}
fn imported(material: &mut GpuMaterial) {
    material.imported = [
        [1., 1., 1., 1.],
        [1., 1., 1., 0.],
        [1., 1., 1., 0.],
        [0., 0., 1.3, 100.],
        [400., 1., 1., 1.],
        [1., 0., 0., 1.],
    ];
    material.physical_maps = [GpuTextureMap {
        info: [-1., 0., 0., 0.],
        u: [1., 0., 0., 0.],
        v: [0., 1., 0., 0.],
    }; 18];
}
fn center(renderer: &Renderer) -> [f32; 3] {
    let pixels = renderer.linear_beauty();
    let o = (8 * 16 + 8) * 4;
    [pixels[o], pixels[o + 1], pixels[o + 2]]
}

#[test]
fn alpha_blended_cover_preserves_nearby_display() {
    let mut scene = scene();
    scene.materials = vec![
        Material {
            emission: v3(0., 0.8, 0.),
            ..Material::dielectric(Vec3::ZERO, 1.)
        },
        Material {
            emission: v3(0., 0., 0.8),
            ..Material::dielectric(Vec3::ZERO, 1.)
        },
    ];
    scene.objects = vec![
        Object {
            mesh: plane(0.),
            material: 0,
        },
        Object {
            mesh: plane(0.0006),
            material: 1,
        },
    ];
    let mut prepared = scene.prepare();
    for material in &mut prepared.materials {
        material.policy[1] = 15.;
    }
    let cover = &mut prepared.materials[1];
    imported(cover);
    cover.physical_maps[0].info[0] = 0.;

    let mut renderer = Renderer::new(16, 16).expect("GPU");
    for hardware in [false, true] {
        renderer.hardware_rt = hardware;
        renderer.set_scene(&scene, &prepared);
        renderer.set_screen(&[255, 255, 255, 0], 1, 1);
        renderer.trace(4, 2, true, 64);
        let pixel = center(&renderer);
        assert!(
            pixel[1] > 0.75 && pixel[2] < 0.02,
            "display behind clear cover: {pixel:?}, hardware={hardware}"
        );
        let visible = renderer.pick_surface(0.52, 0.53).expect("visible display");
        assert!(visible.point[2].abs() < 1e-5);
        // A survey covers an odd-size grid, skips the same transparent
        // layer as a click, and must not modify the image being inspected.
        let before = renderer.linear_beauty();
        let grid = renderer.focus_points(17, 9);
        assert_eq!(grid.len(), 17 * 9);
        let center_hit = renderer.pick_surface(0.5, 0.5).unwrap();
        assert_eq!(grid[4 * 17 + 8][..3], center_hit.point);
        assert_eq!(grid[4 * 17 + 8][3], 1.);
        assert_eq!(before, renderer.linear_beauty());
        renderer.finish_with(&|_, albedo, normal| {
            let index = (8 * 16 + 8) * 4;
            assert!(albedo[index] > 0.95 && normal[index + 2] > 0.95);
            Ok(())
        });

        renderer.set_scene(&scene, &prepared);
        renderer.set_screen(&[255; 4], 1, 1);
        renderer.trace(4, 2, true, 64);
        let pixel = center(&renderer);
        assert!(
            pixel[2] > 0.75 && pixel[1] < 0.02,
            "opaque cover: {pixel:?}, hardware={hardware}"
        );

        // Editing just this map should match the fresh uploads above in
        // both directions, including picking through a newly clear layer.
        let opaque = renderer.linear_beauty();
        renderer.update_map(&[255, 255, 255, 0], 1, 1, 0);
        renderer.trace(4, 2, true, 64);
        let pixel = center(&renderer);
        assert!(pixel[1] > 0.75 && pixel[2] < 0.02);
        let hit = renderer.pick_surface(0.52, 0.53).expect("visible display");
        assert!(hit.point[2].abs() < 1e-5);
        renderer.update_map(&[255; 4], 1, 1, 0);
        renderer.trace(4, 2, true, 64);
        assert!(opaque == renderer.linear_beauty(), "hardware={hardware}");
    }
}

#[test]
fn lit_materials_keep_layer_ids_coverage_and_denoising_guides() {
    let mut s = scene();
    s.materials.push(Material {
        emission: Vec3::splat(1.),
        ..Material::dielectric(Vec3::splat(1.), 1.)
    });
    s.objects.push(Object {
        mesh: plane(0.),
        material: 0,
    });
    s.extra_lights.push(GpuLight {
        pos: [0., 2., 3., 1.],
        u: [0.1, 0., 2., 0.],
        v: [0.; 4],
        radiance: [100.; 4],
    });
    let mut r = Renderer::new(16, 16).expect("GPU");
    for hardware in [false, true] {
        r.hardware_rt = hardware;
        let mut p = s.prepare();
        p.materials[0].policy[1] = 15.;
        r.set_scene(&s, &p);
        r.trace(4, 2, true, 1000000);
        assert!(center(&r).iter().all(|v| *v > 0.95));
        for source in [false, true] {
            let m = &mut p.materials[0];
            m.emit = [0.; 4];
            m.policy[1] = 7.;
            if source {
                imported(m);
                m.layers[0] = 0.3;
                m.imported[0][3] = 0.35;
                m.imported[1] = [1., 0.2, 0.1, 0.];
            }
            r.set_scene(&s, &p);
            r.trace(16, 4, true, 1000000);
            assert_eq!(
                r.first_hit_ids()[8 * 16 + 8],
                1,
                "lit first hit, hardware {hardware}, source {source}"
            );
            let linear = r.linear_beauty();
            let c = &linear[(8 * 16 + 8) * 4..(8 * 16 + 8) * 4 + 4];
            assert!(
                c[3] > 0.99 && c[0] > 0.001,
                "lit pixel, hardware {hardware}, source {source}: {c:?}"
            );
            r.finish_with(&|color, albedo, normal| {
                assert!(
                    color
                        .iter()
                        .chain(albedo)
                        .chain(normal)
                        .all(|v| v.is_finite())
                );
                assert!(
                    color[(8 * 16 + 8) * 4] > 0.001
                        && albedo[(8 * 16 + 8) * 4] > 0.9
                        && normal[(8 * 16 + 8) * 4 + 2] > 0.9
                );
                Ok(())
            });
            assert_eq!(
                r.first_hit_ids()[8 * 16 + 8],
                1,
                "guides preserve first hit"
            );
        }
    }
}

#[test]
fn shared_layout_and_transformed_secondary_uv_sampling_match_on_both_traversals() {
    assert_eq!(std::mem::size_of::<GpuTri>(), 36 * 4);
    assert_eq!(std::mem::size_of::<GpuMaterial>(), 272 * 4);
    let mut s = scene();
    s.materials.push(Material {
        emission: Vec3::splat(1.),
        ..Material::dielectric(Vec3::splat(1.), 1.)
    });
    s.objects.push(Object {
        mesh: plane(0.),
        material: 0,
    });
    let mut p = s.prepare();
    let m = &mut p.materials[0];
    imported(m);
    m.policy[1] = 15.;
    let map = GpuTextureMap {
        info: [0., 1., 1., 1.],
        u: [0.5, 0., 0.5, 0.],
        v: [0., 0.5, 0., 0.],
    };
    m.physical_maps[0] = map;
    m.physical_maps[1] = map;
    for tri in &mut p.tris {
        tri.uv01_secondary = [0.5, 0.5, 0.5, 0.5];
        tri.uv2_secondary = [0.5, 0.5, 1., 0.];
    }
    let mut r = Renderer::new(16, 16).expect("GPU");
    for hardware in [false, true] {
        r.hardware_rt = hardware;
        r.set_scene(&s, &p);
        r.set_maps(
            &[
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
            ],
            2,
            2,
            1,
        );
        r.trace(4, 2, true, 1000000);
        let c = center(&r);
        assert!(
            c[1] > 0.95 && c[0] < 0.02 && c[2] < 0.02,
            "secondary UV transform: {c:?}"
        );
    }
}

#[test]
fn imported_normal_follows_its_own_uv_tangent_in_motion() {
    let mut s = scene();
    s.materials
        .push(Material::dielectric(Vec3::splat(0.6), 0.8));
    s.objects.push(Object {
        mesh: plane(0.),
        material: 0,
    });
    s.extra_lights
        .push(GpuLight::sphere(v3(0., 3., 2.), 0.25, Vec3::splat(500.)));
    let mut prepared = s.prepare();
    let m = &mut prepared.materials[0];
    imported(m);
    m.policy[1] = 7.;
    m.maps2[3] = 1.;
    m.physical_maps[4].info[0] = 0.;
    // Red tilts the normal along tangent U. The same texel points away
    // from the lamp in UV0 and towards the lamp in UV1.
    for tri in &mut prepared.tris {
        tri.tangent = [0., -1., 0., 1.];
        tri.tangent_secondary = [0., 1., 0., 1.];
    }
    let mut r = Renderer::new(16, 16).expect("GPU");
    r.resampled_lighting = false;
    r.resampled_gi = false;
    for hardware in [false, true] {
        r.hardware_rt = hardware;
        let mut light = Vec::new();
        for uv in [0., 1., 0.] {
            prepared.materials[0].physical_maps[4].info[1] = uv;
            r.set_scene(&s, &prepared);
            r.set_screen(&[230, 128, 204, 255], 1, 1);
            r.trace_instant_neural(4, 2, 64, true);
            let pixels = r.radiance();
            let mean = (6..10)
                .flat_map(|y| (6..10).map(move |x| (y * 16 + x) * 4))
                .map(|i| pixels[i])
                .sum::<f32>()
                / 16.;
            light.push(mean);
        }
        assert!(
            light[1] > 0.01 && light[0] < light[1] * 0.02 && light[2] < light[1] * 0.02,
            "UV0, UV1, UV0 light sequence {light:?} on hardware={hardware}"
        );
    }
}

#[test]
fn textured_shadow_coverage_combines_uv_vertex_alpha_and_cutoff_in_order() {
    let mut s = scene();
    s.materials.push(Material {
        specular: 0.,
        ..Material::dielectric(Vec3::splat(0.7), 1.)
    });
    s.objects.push(Object {
        mesh: plane(0.),
        material: 0,
    });
    s.extra_lights
        .push(GpuLight::sun(v3(0., 0., 1.), 0.01, Vec3::splat(3000.)));
    // Three sheets behind the camera, between the receiver and the sun.
    // The first cannot cast, the second uses transformed UV1 and vertex
    // alpha, and the third is a plain half-opacity sheet.
    for material in 1..=3 {
        s.materials.push(Material::dielectric(Vec3::ZERO, 1.));
        s.objects.push(Object {
            mesh: plane(4. + material as f32),
            material,
        });
    }
    let mut p = s.prepare();
    p.materials[1].policy[1] = 4.;
    let m = &mut p.materials[2];
    imported(m);
    m.policy[1] = (1 | 4 | 16) as f32;
    m.physical_maps[0] = GpuTextureMap {
        info: [0., 1., 1., 1.],
        u: [0.5, 0., 0.5, 0.],
        v: [0., 0.5, 0., 0.],
    };
    for tri in p.tris.iter_mut().filter(|t| t.uv2m[2] == 2.) {
        tri.uv01 = [0.; 4];
        tri.uv2m[..2].fill(0.);
        tri.uv01_secondary = [0.5; 4];
        tri.uv2_secondary = [0.5, 0.5, 0., 0.];
        for n in &mut tri.n {
            n[3] = f32::from_bits(0x80ffffff);
        }
    }
    let mut r = Renderer::new(16, 16).expect("GPU");
    r.set_maps(
        &[
            255, 255, 255, 0, 255, 255, 255, 128, 255, 255, 255, 0, 255, 255, 255, 0,
        ],
        2,
        2,
        1,
    );
    for hardware in [false, true] {
        r.hardware_rt = hardware;
        let mut measure = |cutoff: f32, last_alpha: f32| {
            p.materials[2].policy[2] = cutoff;
            p.materials[3].extra[2] = last_alpha;
            r.set_scene(&s, &p);
            r.caustics = false;
            r.trace(16, 0, true, 64);
            center(&r)[0]
        };
        let open = measure(0.3, 0.);
        let half = measure(0.3, 0.5);
        let both = measure(0.2, 0.5);
        let expected = 0.5 * (1. - (128.0_f32 / 255.).powi(2));
        assert!(open > 0.05, "unlit receiver {open}, hardware={hardware}");
        assert!((half / open - 0.5).abs() < 0.005, "{half} / {open}");
        assert!((both / open - expected).abs() < 0.005, "{both} / {open}");
    }
}

#[test]
fn a_view_through_many_empty_leaf_cards_reaches_what_is_behind_them() {
    let mut s = scene();
    s.materials = vec![Material::dielectric(Vec3::splat(0.5), 1.); 2];
    s.extra_lights
        .push(GpuLight::sun(v3(0., 0., 1.), 0.01, Vec3::splat(3000.)));
    s.objects.push(Object {
        mesh: plane(-1.),
        material: 0,
    });
    let mut r = Renderer::new(16, 16).expect("GPU");
    for hardware in [false, true] {
        r.hardware_rt = hardware;
        let mut s = s.clone();
        let mut measure = |s: &Scene| {
            let mut p = s.prepare();
            p.materials[1].extra[2] = 0.;
            r.set_scene(s, &p);
            r.caustics = false;
            r.trace(16, 4, true, 64);
            let still = center(&r)[0];
            r.trace_instant_neural(4, 3, 64, true);
            [still, r.radiance()[(8 * 16 + 8) * 4]]
        };
        let open = measure(&s);
        // More cards in a row than there are bounces, as in a treetop.
        for card in 0..30 {
            s.objects.push(Object {
                mesh: plane(-0.9 + card as f32 * 0.05),
                material: 1,
            });
        }
        let behind = measure(&s);
        for (open, behind) in open.iter().zip(behind) {
            assert!(
                *open > 0.01 && (behind / open - 1.).abs() < 0.05,
                "{behind} against {open}, hardware={hardware}"
            );
        }
    }
}

#[test]
fn imported_volume_obeys_beer_lambert_in_geometry_units() {
    check_imported_volume(false);
}

#[test]
fn a_metallic_texture_can_reveal_absorbing_glass() {
    check_imported_volume(true);
}

fn check_imported_volume(mapped: bool) {
    let mut s = scene();
    s.materials.push(Material {
        transmission: 1.,
        ior: 1.,
        specular: 0.,
        ..Material::dielectric(Vec3::splat(1.), 0.002)
    });
    s.materials.push(Material {
        emission: Vec3::splat(1.),
        ..Material::dielectric(Vec3::splat(1.), 1.)
    });
    s.objects.push(Object {
        mesh: mesh::sphere(Vec3::ZERO, 1., 32, 64),
        material: 0,
    });
    s.objects.push(Object {
        mesh: plane(-2.),
        material: 1,
    });
    let mut p = s.prepare();
    imported(&mut p.materials[0]);
    p.materials[0].imported[2] = [0.25, 0.5, 1., 2.];
    p.materials[0].imported[3][0] = 1.;
    if mapped {
        // The fully metallic factor is multiplied by the texture's zero blue
        // channel. This is the same glass as the untextured control.
        p.materials[0].base[3] = 1.;
        p.materials[0].physical_maps[3].info[0] = 0.;
    }
    p.materials[1].policy[1] = 15.;
    let mut r = Renderer::new(16, 16).expect("GPU");
    if mapped {
        r.set_maps(&[255, 255, 0, 255], 1, 1, 1);
    }
    for hardware in [false, true] {
        r.hardware_rt = hardware;
        r.set_scene(&s, &p);
        r.caustics = false;
        r.trace(32, 8, true, 1000000);
        let c = center(&r);
        assert!(c[2] > 0.9, "unabsorbed channel: {c:?}");
        assert!(
            (c[0] / c[2] - 0.25).abs() < 0.04 && (c[1] / c[2] - 0.5).abs() < 0.04,
            "Beer-Lambert (mapped={mapped}, hardware={hardware}): {c:?}"
        );
    }
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn moving_post_preserves_coverage_against_an_emissive_texture() {
    check_moving_post(false);
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
#[test]
fn geometry_union_keeps_emissive_detail_and_respects_cutouts() {
    check_moving_post(true);
}

#[cfg(all(feature = "metalfx", target_os = "macos"))]
fn check_moving_post(masked: bool) {
    let (w, h) = (192u32, 128u32);
    let mut r = Renderer::new(w, h).expect("GPU");
    if !r.has_hardware_rt() || !r.metalfx_enabled {
        return;
    }
    r.hardware_rt = true;
    r.synchronous_metalfx_init = true;
    r.resolve_emissive_maps = true;
    r.resampled_gi = false;

    let mut s = scene();
    s.camera = Camera::lens(v3(0., 0., 64.), Vec3::ZERO, 12., 0.);
    let mut card = plane(0.);
    for p in &mut card.positions {
        p.x *= 32.;
        p.y *= 32.;
    }
    // One pixel spans 1 world unit at the card and 0.5 at the post.
    let mut post = plane(32.);
    for p in &mut post.positions {
        p.x = p.x.signum() * 0.0625;
        p.y *= 10.;
    }
    // A seven-pixel blue lamp in front of the red card has identical
    // total emitted power on either side of the edge.
    let mut lamp = plane(32.);
    for p in &mut lamp.positions {
        p.x = 16. + p.x.signum() * 1.75;
        p.y *= 10.;
    }
    let black = Material::dielectric(Vec3::ZERO, 1.);
    s.objects = vec![
        Object {
            mesh: card,
            material: 0,
        },
        Object {
            mesh: post,
            material: 1,
        },
        Object {
            mesh: lamp,
            material: 2,
        },
    ];
    s.materials = vec![
        Material {
            emission: v3(0.5, 0., 0.),
            ..black
        },
        black,
        Material {
            emission: v3(0., 0., 0.5),
            ..black
        },
    ];
    if masked {
        // Separate fully open and closed alpha-tested patches over the red card.
        for x in [-28., -15.] {
            let mut patch = plane(32.);
            for p in &mut patch.positions {
                p.x += x;
            }
            s.objects.push(Object { mesh: patch, material: s.materials.len() });
            s.materials.push(black);
        }
        // A foreground cutout crosses both detail targets. Its fully
        // transparent texels must leave the rear edges as sharp as before.
        let mut overlay = plane(40.);
        for p in &mut overlay.positions {
            p.x *= 8.;
        }
        s.objects.push(Object {
            mesh: overlay,
            material: s.materials.len(),
        });
        s.materials.push(black);
        // Two black veils in front of the uniformly lit red card.
        for z in [16., 32.] {
            let mut sheet = plane(z);
            for p in &mut sheet.positions {
                p.x += 60. * (64. - z) / 64.;
            }
            s.objects.push(Object {
                mesh: sheet,
                material: s.materials.len(),
            });
            s.materials.push(black);
        }
    }
    let mut prepared = s.prepare();
    if masked {
        prepared.materials[6].extra[2] = 0.25;
        prepared.materials[7].extra[2] = 0.5;
        imported(&mut prepared.materials[5]);
        prepared.materials[5].physical_maps[0].info[0] = 1.;
        prepared.materials[5].policy[2] = 0.5;
        prepared.materials[3].extra[2] = 0.;
        prepared.materials[3].policy[2] = 0.5;
        prepared.materials[4].policy[2] = 0.5;
    }
    imported(&mut prepared.materials[0]);
    prepared.materials[0].physical_maps[1].info[0] = 0.;
    prepared.materials[0].maps[1] = 0.; // Mirrored by the glTF importer.
    for m in &mut prepared.materials {
        m.policy[1] = 15.; // Opaque, two-sided, unlit.
    }
    let mut images = [255; 16 * 16 * 4 * 2];
    for px in images[16 * 16 * 4..].chunks_exact_mut(4) {
        px[3] = 0;
    }
    r.set_maps(&images, 16, 16, 2);
    r.set_scene(&s, &prepared);
    if masked {
        r.set_temporal_geometry_mask(true);
    } else {
        r.set_temporal_layer_mask(0, true, 1);
    }
    for scale in [1, 2] {
        for frame in 0..12 {
            let delta = v3((frame as f32 - 5.5) * 0.137, 0., 0.);
            s.camera.target = delta;
            s.camera.position = delta + v3(0., 0., 64.);
            r.set_camera(&s);
            let (rgba, _) = r
                .render_instant_metalfx(w * scale, h * scale, 1, 4, 3, frame == 0)
                .unwrap();
            if scale == 2 && frame == 0 {
                let (repacked, _) = r.finish_metalfx(w * scale, h * scale, true, None).unwrap();
                assert_eq!(rgba.as_slice(), repacked.as_slice(), "a second read changed the filter");
            }
            let linear = |x: u32, channel: usize| {
                let i = (h * scale / 2 * w * scale + x) as usize;
                let a = f32::from(rgba[4 * i + channel]) / 255.;
                if a <= 0.04045 {
                    a / 12.92
                } else {
                    ((a + 0.055) / 1.055).powf(2.4)
                }
            };
            // Divide out the display's quantized white level before integrating.
            let white = linear(80 * scale, 0);
            assert!((white - 0.5).abs() < 0.01);
            // Nothing lies before this corner of the card. Blocks of it once
            // went through the scaler instead, with a dark rim around each.
            let corner = (0..20 * scale).flat_map(|y| (0..88 * scale).map(move |x| (y * w * scale + x) as usize));
            let marked = corner.filter(|i| (0..3).any(|c| rgba[4 * i + c].abs_diff([188, 0, 0][c]) > 2)).count();
            assert_eq!(marked, 0, "{frame} at {scale}x, marks on a plain card");
            if masked {
                let through = linear(156 * scale, 0) / white;
                assert!(
                    (through - 0.375).abs() < 0.02,
                    "{frame} at {scale}x, transmitted {through}"
                );
                assert!((linear(40 * scale, 0) - white).abs() < 0.01, "open cutout lost light");
                assert!(linear(66 * scale, 0) < 0.01, "light leaked through blocker");
            }
            let width = (88 * scale..104 * scale)
                .map(|x| 1. - linear(x, 0) / white)
                .sum::<f32>()
                / scale as f32;
            assert!(
                (width - 0.25).abs() < 0.045,
                "{frame} at {scale}x, width {width}"
            );
            let mut squared_error = 0.;
            for x in 120 * scale..136 * scale {
                let red = linear(x, 0);
                let blue = linear(x, 2);
                assert!((red + blue - 0.5).abs() < 0.04, "dark or bright fringe");
                let left = x as f32 / scale as f32 - 128. + 2. * delta.x;
                let right = left + 1. / scale as f32;
                let fraction = (right.min(3.5) - left.max(-3.5)).max(0.) * scale as f32;
                squared_error += (blue * 2. - fraction).powi(2);
            }
            let rms = (squared_error / (16 * scale) as f32).sqrt();
            assert!(rms < 0.06, "{frame} at {scale}x, blue RMS {rms}");
        }
    }
}
