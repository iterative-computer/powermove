use std::sync::Arc;

use pm_studio3d_engine::extract::{Extractor, MeshInstance, SceneInput, Transform};
use pm_studio3d_engine::math::{Vec3, v3};
use pm_studio3d_engine::mesh::Mesh;
use pm_studio3d_engine::scene::preset;

fn input() -> SceneInput {
    let mut scene = preset("hero", "space-gray", 0.).unwrap();
    scene.objects.clear();
    SceneInput {
        scene,
        instances: Vec::new(),
        materials: None,
        maps: None,
        view: Default::default(),
    }
}

fn triangle() -> Arc<Mesh> {
    Arc::new(Mesh {
        positions: vec![v3(-1., 0., 0.), v3(1., 0., 0.), v3(0., 1., 0.)],
        indices: vec![[0, 1, 2]],
        ..Default::default()
    })
}

fn instance(mesh: Arc<Mesh>, layer: &str) -> MeshInstance {
    MeshInstance {
        mesh,
        layer: layer.into(),
        material: 0,
        material_palette: None,
        attributes: None,
        primary_visible: true,
        world: Transform::default(),
    }
}

#[test]
fn motion_reuses_blas_and_rebuilds_world_bounds() {
    let mut input = input();
    input.instances.push(instance(triangle(), "product"));
    let mut extractor = Extractor::default();
    let first = extractor.extract(&input).unwrap();
    input.instances[0].world.0[12] = 12.;
    input.instances[0].world.0[0] = -2.;
    let second = extractor.extract(&input).unwrap();
    assert_eq!(extractor.builds, 1);
    assert_eq!(first.layers, ["product"]);
    assert_eq!(second.bounds.0.x, 10.);
    assert_eq!(second.bounds.1.x, 14.);
    assert_eq!(
        bytemuck::cast_slice::<_, u8>(&first.prepared.positions),
        bytemuck::cast_slice::<_, u8>(&second.prepared.positions)
    );
    // Inverse x = -.5*world_x + 6; normal matrix is inverse transpose.
    let o = second.prepared.lights.len() * 4;
    assert_eq!(second.prepared.sdata[o], [-0.5, 0., 0., 6.]);
    assert_eq!(second.prepared.sdata[o + 3][0], -0.5);
}

#[test]
fn world_cache_tracks_exact_hdr_pixels_and_settings() {
    use pm_studio3d_engine::environment::EnvironmentMap;
    let mut input = input();
    input.scene.world.hdri = Some(EnvironmentMap {
        width: 2,
        height: 1,
        pixels: vec![v3(4., 2., 1.), v3(1., 2., 4.)],
        ..Default::default()
    });
    let mut extractor = Extractor::default();
    let before = extractor.extract(&input).unwrap().prepared.sdata;
    assert_eq!(extractor.extract(&input).unwrap().prepared.sdata, before);
    input.scene.world.hdri.as_mut().unwrap().pixels[0].x = 8.;
    assert_ne!(extractor.extract(&input).unwrap().prepared.sdata, before);
    input.scene.world.hdri.as_mut().unwrap().pixels[0].x = 4.;
    assert_eq!(extractor.extract(&input).unwrap().prepared.sdata, before);
    input.scene.world.hdri.as_mut().unwrap().visible = false;
    assert_ne!(extractor.extract(&input).unwrap().prepared.sdata, before);
}

#[test]
fn material_and_layer_assignment_do_not_rebuild_geometry() {
    let mesh = triangle();
    let mut input = input();
    input.instances = vec![instance(mesh.clone(), "a"), instance(mesh, "b")];
    input.instances[1].material = 1;
    let mut extractor = Extractor::default();
    let e = extractor.extract(&input).unwrap();
    assert_eq!(extractor.builds, 1);
    assert_eq!(e.layers, ["a", "b"]);
    assert_eq!(
        e.prepared.tris.len(),
        2,
        "distinct material bindings retain their own triangles"
    );
    let offset = e.prepared.lights.len() * 4;
    let mut assignments: Vec<_> = e.prepared.sdata[offset..offset + input.instances.len() * 9]
        .chunks_exact(9)
        .map(|r| (r[4][3] as u32, r[5][3] as u32))
        .collect();
    assignments.sort();
    assert_eq!(assignments, [(2, 0), (4, 0)]);
    input.instances[1].layer = "a".into();
    let e = extractor.extract(&input).unwrap();
    assert_eq!(extractor.builds, 1);
    assert_eq!(e.layers, ["a"]);
    assert!(
        e.prepared.sdata[offset..offset + input.instances.len() * 9]
            .chunks_exact(9)
            .all(|r| r[4][3] == 2.)
    );
}

#[test]
fn tlas_leaves_index_instances_in_reordered_scene_data() {
    let mut input = input();
    let mesh = triangle();
    input.instances = (0..36)
        .map(|i| {
            let mut instance = instance(mesh.clone(), &format!("layer-{i}"));
            instance.world.0[12] = ((i * 17) % 36) as f32 * 4.;
            instance
        })
        .collect();
    let mut extractor = Extractor::default();
    let e = extractor.extract(&input).unwrap();
    assert_eq!(extractor.builds, 1);
    let light_end = e.prepared.lights.len() * 4;
    let mut stack = vec![0];
    let mut seen = [false; 36];
    while let Some(i) = stack.pop() {
        let n = e.prepared.nodes[i];
        for (start, count, min, max) in [
            (n.left, n.lcount, n.lmin, n.lmax),
            (n.right, n.rcount, n.rmin, n.rmax),
        ] {
            match count {
                u32::MAX => {}
                0 => stack.push(start as usize),
                _ => {
                    for k in start..start + count {
                        assert!(!seen[k as usize]);
                        seen[k as usize] = true;
                        let inv = &e.prepared.sdata[light_end + k as usize * 9..];
                        let x = -inv[0][3];
                        assert!(x - 1. >= min[0] && x + 1. <= max[0]);
                        let root = inv[3][3] as usize;
                        assert!(root > input.instances.len() * 2);
                        let b = e.prepared.nodes[root];
                        assert_eq!(b.lcount, 1);
                        let id = (inv[4][3] as usize >> 1) - 1;
                        assert_eq!(input.instances[id].world.0[12], x);
                    }
                }
            }
        }
    }
    assert!(seen.iter().all(|s| *s));
}

#[test]
fn empty_scene_and_empty_mesh_are_real_empty_trees() {
    let mut input = input();
    input
        .instances
        .push(instance(Arc::new(Mesh::default()), "empty"));
    let e = Extractor::default().extract(&input).unwrap();
    assert!(e.layers.is_empty());
    assert!(e.prepared.tris.is_empty());
    assert_eq!(e.prepared.nodes[0].lcount, u32::MAX);
    assert_eq!(e.prepared.nodes[0].rcount, u32::MAX);
    assert_eq!(e.bounds.0.x, 0.);
}

#[test]
fn invalid_authored_data_is_refused_without_panicking() {
    let mut input = input();
    input.instances.push(instance(triangle(), "a"));
    let mut extractor = Extractor::default();
    input.instances[0].material = usize::MAX;
    assert!(extractor.extract(&input).is_err());
    input.instances[0].material = 0;
    input.instances[0].world.0[0] = 0.;
    assert!(extractor.extract(&input).is_err());
    input.instances[0].world = Transform::default();
    input.instances[0].world.0[12] = f32::NAN;
    assert!(extractor.extract(&input).is_err());
    input.instances[0].world = Transform::default();
    input.instances[0].mesh = Arc::new(Mesh {
        positions: vec![Vec3::ZERO],
        indices: vec![[0, 1, 0]],
        ..Default::default()
    });
    assert!(extractor.extract(&input).is_err());
}

#[test]
fn removed_geometry_releases_the_cache() {
    let mesh = triangle();
    let mut input = input();
    input.instances.push(instance(mesh.clone(), "a"));
    let mut extractor = Extractor::default();
    extractor.extract(&input).unwrap();
    input.instances.clear();
    extractor.extract(&input).unwrap();
    assert_eq!(Arc::strong_count(&mesh), 1);
}

#[test]
fn native_preserves_face_materials_and_linear_vertex_colors() {
    let mut input = input();
    let mut mesh = (*triangle()).clone();
    mesh.triangle_materials = vec![1];
    mesh.colors = vec![v3(1., 0.5, 0.); 3];
    input.instances.push(instance(Arc::new(mesh), "nature"));
    let e = Extractor::default().extract(&input).unwrap();
    assert_eq!(e.prepared.tris[0].uv2m[2], 1.);
    assert_eq!(e.prepared.tris[0].n[0][3].to_bits(), 0xff0080ff);
    assert_ne!(e.prepared.materials[1].policy[1] as u32 & 16, 0);
}

#[test]
fn local_palettes_rebind_without_rebuilding_and_reject_invalid_slots() {
    let mut input = input();
    let mut mesh = (*triangle()).clone();
    mesh.triangle_materials = vec![1];
    let mesh = Arc::new(mesh);
    input.instances = vec![instance(mesh.clone(), "a"), instance(mesh, "b")];
    input.instances[0].material_palette = Some(Arc::new(vec![1, 0]));
    input.instances[1].material_palette = Some(Arc::new(vec![0, 1]));
    let mut extractor = Extractor::default();
    let e = extractor.extract(&input).unwrap();
    assert_eq!(extractor.builds, 1);
    assert_eq!(
        e.prepared
            .tris
            .iter()
            .map(|t| t.uv2m[2])
            .collect::<Vec<_>>(),
        [0., 1.]
    );
    input.instances[1].material_palette = Some(Arc::new(vec![1, 0]));
    assert_eq!(extractor.extract(&input).unwrap().prepared.tris.len(), 1);
    assert_eq!(extractor.builds, 1);
    input.instances[1].material_palette = Some(Arc::new(vec![0]));
    assert!(extractor.extract(&input).err().unwrap().contains("palette"));
    input.instances[1].material_palette = Some(Arc::new(vec![0, usize::MAX]));
    assert!(extractor.extract(&input).is_err());
}

#[test]
fn malformed_vertex_and_face_arrays_are_refused() {
    for case in 0..3 {
        let mut mesh = (*triangle()).clone();
        match case {
            0 => mesh.colors = vec![Vec3::ZERO],
            1 => mesh.triangle_materials = vec![0, 1],
            _ => mesh.colors = vec![v3(f32::NAN, 0., 0.); 3],
        }
        let mut input = input();
        input.instances.push(instance(Arc::new(mesh), "invalid"));
        assert!(Extractor::default().extract(&input).is_err());
    }
}

#[test]
fn distinct_vertex_attributes_never_alias_an_existing_geometry_binding() {
    use pm_studio3d_engine::extract::VertexAttributes;
    let mesh = triangle();
    let mut input = input();
    let a = VertexAttributes {
        colors: Arc::new(vec![[1., 0., 0., 0.5]; 3]),
        secondary_uvs: Arc::new(vec![[0., 1.], [1., 1.], [0., 0.]]),
        flat_shading: true,
        ..Default::default()
    }
    .shared()
    .unwrap();
    let b = VertexAttributes {
        colors: Arc::new(vec![[0., 1., 0., 1.]; 3]),
        ..Default::default()
    }
    .shared()
    .unwrap();
    input.instances = vec![instance(mesh.clone(), "a"), instance(mesh, "b")];
    input.instances[0].attributes = Some(a.clone());
    input.instances[1].attributes = Some(b);
    let mut extractor = Extractor::default();
    let extracted = extractor.extract(&input).unwrap();
    assert_eq!(extractor.builds, 2);
    assert_eq!(
        extracted
            .prepared
            .tris
            .iter()
            .map(|t| t.n[0][3].to_bits())
            .collect::<Vec<_>>(),
        [0x800000ff, 0xff00ff00]
    );
    assert_eq!(extracted.prepared.tris[0].uv01_secondary, [0., 1., 1., 1.]);
    let identical = (*a).clone().shared().unwrap();
    assert!(Arc::ptr_eq(&a, &identical));
    input.instances[0].attributes = Some(
        VertexAttributes {
            colors: Arc::new(vec![[1.; 4]; 2]),
            ..Default::default()
        }
        .shared()
        .unwrap(),
    );
    assert!(extractor.extract(&input).is_err());
}

#[test]
fn an_authored_sample_count_raises_video_sampling() {
    let quality = |max_samples, custom| {
        pm_studio3d_engine::extract::FinalQuality {
            sampling: Default::default(),
            min_samples: 8,
            max_samples,
            noise_threshold: 0.12,
            max_bounces: 8,
            caustics: true,
            denoise: true,
            fast_denoise: false,
            half_resolution_guides: true,
            custom,
        }
    };
    let passes = |max_samples, custom| quality(max_samples, custom).video_passes();
    assert_eq!(passes(128, false), 1);
    assert_eq!([64, 128, 256, 1024, 4096].map(|n| passes(n, true)), [1, 1, 2, 8, 16]);
    // Final's own sampling is the least a video frame gets, however plain the
    // scene; an authored count goes on from there.
    assert_eq!([1, 2, 12].map(|least| quality(128, false).video_scale(least)), [8, 8, 12]);
    assert_eq!([64, 1024, 4096].map(|n| quality(n, true).video_scale(1)), [8, 8, 16]);
}
