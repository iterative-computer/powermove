use super::*;
use crate::scene::Softbox;

pub(super) fn study(name: &str) -> Scene {
    if matches!(
        name,
        "interior" | "interior-night" | "interior-white" | "smoke"
    ) {
        let mut s = room();
        s.world.atmosphere.density = 0.;
        s.world.volumes.clear();
        if matches!(name, "interior-night" | "interior-white") {
            if name == "interior-white" {
                for surface in &mut s.materials[..3] {
                    surface.base = Vec3::splat(0.75);
                }
            }
            s.world.sky = None;
            s.environment = (v3(0.065, 0.088, 0.14), v3(0.012, 0.016, 0.022));
            s.extra_lights.clear();
            for x in [-2.4, 2.4] {
                for z in [-3.6, 0., 3.6] {
                    s.lights.push(Softbox::aimed(
                        v3(x, 0., z),
                        0.,
                        89.,
                        5.8,
                        1.35,
                        1.1,
                        v3(7., 6.2, 5.4),
                    ));
                }
            }
        }
        if name == "smoke" {
            for i in 0..4 {
                let f = i as f32;
                s.world.volumes.push(crate::environment::Volume {
                    shape: crate::environment::VolumeShape::Sphere,
                    center: v3(-0.2 + 0.18 * f.sin(), 1.5 + 0.54 * f, 0.),
                    size: Vec3::splat(0.2 + f * 0.065),
                    density: 2.2 / (1. + f),
                    color: v3(0.87, 0.91, 0.96),
                    anisotropy: 0.42,
                });
            }
        }
        return s;
    }
    let mut s = base("golden-hour");
    s.world.sky = None;
    s.meters_per_unit = 0.01;
    let center = v3(0., 1.05, 0.);
    s.camera = Camera::lens(v3(0.6, 2.5, 9.), center, 63., 0.);
    s.environment = (Vec3::splat(0.22), Vec3::splat(0.06));
    s.materials
        .push(Material::dielectric(v3(0.22, 0.24, 0.27), 0.6));
    add_box(&mut s, v3(0., -0.1, 0.), v3(18., 0.2, 20.), 0);
    add_box(&mut s, v3(0., 3., -4.), v3(18., 6., 0.2), 0);
    s.lights = vec![
        Softbox::aimed(center, -45., 42., 6., 4., 3., v3(9., 8.5, 8.)),
        Softbox::aimed(center, 143., 28., 5., 3., 2., v3(10., 12., 16.)),
    ];
    for i in 0..3 {
        let f = i as f32;
        let x = (f - 1.) * 2.06;
        let mut m = Material::dielectric(v3(0.46, 0.19, 0.11) * (1. - 0.35 * f), 0.44);
        let mut mesh = Mesh::default();
        if name == "fiber" {
            m.sheen = 0.45;
            m.anisotropy = 0.72;
            for j in 0..72 {
                let theta = j as f32 * 2.399963;
                let radius = (j as f32 / 72.).sqrt() * 0.72;
                let strand: Vec<_> = (0..10)
                    .map(|k| {
                        let t = k as f32 / 9.;
                        let a = theta + t * 0.65;
                        (
                            v3(
                                x + radius * a.cos() + 0.24 * t * t,
                                (2.5 - 0.35 * radius) * t,
                                radius * a.sin() + 0.28 * t * t,
                            ),
                            0.051 * (1. - 0.89 * t),
                        )
                    })
                    .collect();
                mesh.add_strand(&strand, 5).unwrap();
            }
        } else {
            if name == "skin" {
                m.subsurface = 0.06 * (1. + f);
                m.ior = 1.4;
                m.coat = 0.08;
                m.coat_roughness = 0.28;
            } else {
                m = Material::glass(v3(0.96, 0.99, 1.), 0.01 + 0.065 * f);
                m.ior = 1.45 + 0.16 * f;
                m.dispersion = 0.15 * f;
            }
            mesh = mesh::sphere(v3(x, 1., 0.), 1., 36, 64);
        }
        s.objects.push(Object {
            mesh,
            material: s.materials.len(),
        });
        s.materials.push(m);
    }
    s
}
