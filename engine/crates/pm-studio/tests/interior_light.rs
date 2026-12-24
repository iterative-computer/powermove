//! A black room with a sliding skylight isolates sky and bulb visibility.
//! Read the linear receiver before any denoising, tonemapping or exposure.
use pm_studio::{
    environment::{EnvironmentMap, World},
    gpu::Renderer,
    math::{Vec3, v3},
    mesh::Mesh,
    scatter::Instance,
    scene::{Camera, GpuLight, Material, Object, Scene},
};

fn plane(material: usize) -> Object {
    Object {
        material,
        mesh: Mesh {
            positions: vec![
                v3(-1., 0., -1.),
                v3(1., 0., -1.),
                v3(1., 0., 1.),
                v3(-1., 0., 1.),
            ],
            normals: vec![Vec3::Y; 4],
            uvs: vec![[0., 0.]; 4],
            indices: vec![[0, 2, 1], [0, 3, 2]],
            ..Default::default()
        },
    }
}

fn room() -> Scene {
    let black = |position, rotation, x, z| Instance {
        object: 1,
        position,
        rotation,
        scale: v3(x, 1., z),
        ..Default::default()
    };
    let down = v3(180., 0., 0.);
    let mut instances = vec![Instance {
        scale: v3(2., 1., 2.),
        ..Default::default()
    }];
    for s in [-1., 1.] {
        // Walls face inwards. The four ceiling strips leave a 1 m square.
        instances.extend([
            black(v3(2. * s, 0.5, 0.), v3(0., 0., 90. * s), 0.51, 2.01),
            black(v3(0., 0.5, 2. * s), v3(-90. * s, 0., 0.), 2.01, 0.51),
            black(v3(1.25 * s, 1., 0.), down, 0.75, 2.),
            black(v3(0., 1., 1.25 * s), down, 0.5, 0.75),
        ]);
    }
    // Sliding panel, offset from the frame to avoid coincident triangles.
    instances.push(black(v3(0., 1.0001, 0.), down, 0.6, 0.6));
    let diffuse = |albedo| Material {
        specular: 0.,
        ..Material::dielectric(Vec3::splat(albedo), 1.)
    };
    Scene {
        meters_per_unit: 1.,
        world: World {
            hdri: Some(EnvironmentMap {
                width: 8,
                height: 4,
                pixels: vec![v3(2., 1., 0.5); 32],
                ..Default::default()
            }),
            ..Default::default()
        },
        camera: Camera::lens(Vec3::Y * 0.5, Vec3::ZERO, 2400., 0.),
        objects: vec![plane(0), plane(1)],
        materials: vec![diffuse(0.5), diffuse(0.)],
        instances,
        lights: vec![],
        extra_lights: vec![],
        environment: (Vec3::ZERO, Vec3::ZERO),
        backdrop: Vec3::ZERO,
        exposure: 1.,
        shadow_catcher: false,
        layers: None,
        scatters: vec![],
        terrains: vec![],
        displacements: vec![],
    }
}

#[test]
fn sliding_skylight_preserves_projected_solid_angle_and_blocks_all_channels() {
    // At the centre of the floor, integrate cos(theta) dOmega / pi for
    // the square window at unit distance. A half-open shutter bisects it.
    let a = 0.5_f64;
    let q = a / (1. + a * a).sqrt();
    let fraction = 4. * q * q.atan() / std::f64::consts::PI;
    check_shutter(room(), fraction);
}

#[test]
fn bulb_behind_a_shutter_emits_only_from_its_visible_side() {
    // The bulb fits entirely inside the window. The projected solid angle
    // divided by pi is sin²(theta) = (radius / distance)². A second emitting
    // surface on the far side would count the same disk twice.
    let mut scene = room();
    scene.world.hdri = None;
    scene
        .extra_lights
        .push(GpuLight::sphere(Vec3::Y * 2., 0.4, v3(2., 1., 0.5)));
    check_shutter(scene, (0.4_f64 / 2.).powi(2));
}

fn check_shutter(mut scene: Scene, fraction: f64) {
    let mut r = Renderer::new(16, 16).expect("GPU");
    for hardware in [true, false] {
        if hardware && !r.has_hardware_rt() {
            continue;
        }
        r.hardware_rt = hardware;
        for (step, (x, open)) in [(1.2, 1.), (0.6, 0.5), (0., 0.), (-0.6, 0.5), (-1.2, 1.)]
            .into_iter()
            .enumerate()
        {
            scene.instances.last_mut().unwrap().position.x = x;
            let prepared = scene.prepare();
            if step == 0 {
                r.set_scene(&scene, &prepared);
            } else {
                r.update_instance_placements(&scene, &prepared);
            }
            assert_eq!(r.uses_hardware_rt(), hardware);
            r.trace(512, 3, true, 1_000_000);
            let pixels = r.linear_beauty();
            assert_eq!(pixels.len(), 16 * 16 * 4);
            // Source radiance times 0.5 Lambertian albedo.
            for (c, flux) in [1., 0.5, 0.25].into_iter().enumerate() {
                let expected = fraction * flux * open;
                let mut total = 0.;
                for px in pixels.chunks_exact(4) {
                    assert_eq!(px[3], 1.);
                    assert!(px[c].is_finite() && px[c] >= 0.);
                    if open == 0. {
                        assert_eq!(px[c], 0., "light leaked into the sealed room");
                    }
                    total += f64::from(px[c]);
                }
                let mean = total / 256.;
                assert!(
                    (mean - expected).abs() <= 0.04 * expected,
                    "hardware={} shutter={x} channel={c}, expected {expected}, got {mean}",
                    r.uses_hardware_rt()
                );
            }
        }
    }
}
