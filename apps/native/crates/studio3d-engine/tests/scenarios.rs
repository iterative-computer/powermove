//! Manual stress survey of hard rendering cases through the video-export
//! path: glass, caustics, depth of field, tiny bright lights, mirrors and
//! dark interiors, each with a moving camera.
//!
//! cargo test --release -p pm-studio3d-engine --features oidn --test scenarios -- --ignored --nocapture
//! PM_SCENARIO_OUT=<new dir> (frames as PPM), PM_SCENARIO=<name,name>,
//! PM_SCENARIO_FRAMES=8, PM_SCENARIO_W=960, PM_SCENARIO_H=540.
//!
//! Each scenario is exported twice with different random seeds. `noise` is
//! the mean absolute difference between the two last frames (0-255 per
//! channel): what is left is estimator noise, not content. `p99.5` shows
//! fireflies and blotches. `flicker` is the same difference between two
//! consecutive frames of a still camera, i.e. what crawls in a video.
mod common;
use pm_studio3d_engine::extract::{AuxiliaryLayer, FinalQuality, MeshInstance, SceneInput, SceneRequest, SceneSource, Transform};
use pm_studio3d_engine::{
    math::{Vec3, v3},
    mesh::{self, Mesh},
    scene::{Camera, GpuLight, Material, Object, Scene, Softbox, preset},
    service::{Denoise, StudioService, Tier},
};
use std::sync::Arc;

const TPS: i64 = pm_protocol::common::TICKS_PER_SECOND;

fn quad(center: Vec3, u: Vec3, v: Vec3) -> Mesh {
    let n = u.cross(v).normalize();
    Mesh {
        positions: vec![center - u - v, center + u - v, center + u + v, center - u + v],
        normals: vec![n; 4],
        uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
        indices: vec![[0, 1, 2], [0, 2, 3]],
        ..Default::default()
    }
}

fn boxed(center: Vec3, h: Vec3) -> Mesh {
    let mut m = Mesh::default();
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

fn empty(camera: Camera) -> Scene {
    let mut s = preset("hero", "space-gray", 0.).unwrap();
    s.objects.clear();
    s.materials.clear();
    s.lights.clear();
    s.extra_lights.clear();
    s.meters_per_unit = 1.;
    s.camera = camera;
    s.shadow_catcher = false;
    s.environment = (Vec3::splat(0.02), Vec3::splat(0.02));
    s.backdrop = Vec3::ZERO;
    s
}

fn add(s: &mut Scene, mesh: Mesh, material: Material) {
    s.materials.push(material);
    s.objects.push(Object { mesh, material: s.materials.len() - 1 });
}

/// A scene another renderer can read too: `meshes [lamps]`, the camera (eye, target,
/// up, vertical degrees), the lamps (centre, two edges, radiance; they shine both
/// ways), then each mesh: `corners triangles r g b roughness metal glass ior`.
fn shared_scene(path: &str) -> Scene {
    let text = std::fs::read_to_string(path).unwrap();
    let mut rows = text.lines().map(|l| l.split_whitespace().map(|v| v.parse::<f32>().unwrap()).collect::<Vec<_>>());
    let head = rows.next().unwrap();
    let c = rows.next().unwrap();
    let at = |r: &[f32], i: usize| v3(r[i], r[i + 1], r[i + 2]);
    let mut camera = Camera::lens(at(&c, 0), at(&c, 3), 50., 0.);
    camera.fov = c[9];
    let mut s = empty(camera);
    s.environment = (Vec3::ZERO, Vec3::ZERO);
    s.exposure = 1.;
    for _ in 0..head.get(1).map_or(1, |&n| n as usize) {
        let l = rows.next().unwrap();
        let (u, v) = (at(&l, 3) * 0.5, at(&l, 6) * 0.5);
        // Panels are dark behind, so the two sides stand a hair apart.
        for (u, v) in [(u, v), (v, u)] {
            let center = at(&l, 0) + u.cross(v).normalize() * 1e-3;
            s.lights.push(pm_studio::scene::Softbox { center, u, v, radiance: at(&l, 9) });
        }
    }
    for _ in 0..head[0] as usize {
        let m = rows.next().unwrap();
        let mut mesh = Mesh::default();
        for _ in 0..m[0] as usize {
            let v = rows.next().unwrap();
            mesh.positions.push(at(&v, 0));
            mesh.normals.push(at(&v, 3));
            mesh.uvs.push([0.; 2]);
        }
        for _ in 0..m[1] as usize {
            let t = rows.next().unwrap();
            mesh.indices.push([t[0] as u32, t[1] as u32, t[2] as u32]);
        }
        let ior = m[8].max(1.001);
        let look = Material::dielectric(at(&m, 2), m[5]);
        add(&mut s, mesh, Material { metallic: m[6], transmission: m[7], ior, specular: if m[8] > 1. { 1. } else { 0. }, ..look });
    }
    s
}

fn floor_and_wall(s: &mut Scene, floor: Material, wall: Material) {
    add(s, quad(Vec3::ZERO, v3(6., 0., 0.), v3(0., 0., -6.)), floor);
    add(s, quad(v3(0., 3., -3.), v3(6., 0., 0.), v3(0., 3., 0.)), wall);
}

/// A clear glass sphere and a thick block under one small hard light: caustics
/// through glass, glass in glass shadow, and refraction of a busy backdrop.
fn caustics() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 1.6, 4.2), v3(0., 0.5, 0.), 40., 0.));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.75), 0.6), Material::dielectric(v3(0.6, 0.3, 0.2), 0.5));
    add(&mut s, mesh::sphere(v3(-0.7, 0.6, 0.), 0.6, 48, 96), Material::glass(Vec3::splat(1.), 0.0));
    add(&mut s, boxed(v3(0.8, 0.45, 0.2), v3(0.35, 0.45, 0.35)), Material::glass(v3(0.85, 0.95, 1.0), 0.02));
    for i in 0..6 {
        let x = -2.5 + i as f32;
        add(&mut s, boxed(v3(x, 0.15, -1.6), v3(0.12, 0.15, 0.12)), Material::dielectric(v3(0.1 + 0.15 * i as f32, 0.3, 0.8 - 0.1 * i as f32), 0.4));
    }
    s.extra_lights.push(GpuLight::sphere(v3(2., 4., 2.), 0.08, Vec3::splat(2500.)));
    s
}

/// Frosted and coloured glass, a glass cup of "liquid" and a chrome ball
/// lit by a softbox: rough transmission is the noisiest glass case.
fn frosted() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 1.2, 3.6), v3(0., 0.6, 0.), 50., 0.));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.55), 0.35), Material::dielectric(Vec3::splat(0.7), 0.9));
    add(&mut s, mesh::sphere(v3(-1.0, 0.5, 0.), 0.5, 48, 96), Material::glass(Vec3::splat(1.), 0.25));
    add(&mut s, boxed(v3(0., 0.55, 0.), v3(0.3, 0.55, 0.3)), Material::glass(v3(1.0, 0.75, 0.4), 0.0));
    add(&mut s, mesh::sphere(v3(1.0, 0.5, 0.), 0.5, 48, 96), Material::metal(Vec3::splat(0.95), 0.02));
    s.lights.push(Softbox::aimed(v3(0., 0.6, 0.), 35., 35., 4., 1.5, 1.5, Vec3::splat(18.)));
    s.environment = (Vec3::splat(0.08), Vec3::splat(0.05));
    s
}

/// Shallow depth of field across tiny specular highlights and emissive dots:
/// bokeh, foreground blur over a sharp subject and background blur.
fn bokeh() -> Scene {
    let mut cam = Camera::lens(v3(0., 0.8, 4.), v3(0., 0.6, 0.), 85., 1.4);
    cam.focus = Some(v3(0., 0.6, 0.));
    let mut s = empty(cam);
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.4), 0.3), Material::dielectric(Vec3::splat(0.3), 0.8));
    add(&mut s, mesh::sphere(v3(0., 0.6, 0.), 0.35, 48, 96), Material::metal(v3(0.95, 0.75, 0.4), 0.08));
    add(&mut s, mesh::sphere(v3(0.45, 0.35, 2.2), 0.25, 32, 64), Material::dielectric(v3(0.8, 0.1, 0.1), 0.3));
    // Fairy lights behind the subject: each should blur into a crisp disc.
    for i in 0..24 {
        let (x, y) = (-2.4 + 0.2 * i as f32, 1.2 + 0.25 * ((i * 7) % 5) as f32);
        let mut bulb = Material::dielectric(Vec3::ZERO, 0.5);
        bulb.emission = v3(60., 40. + 2. * i as f32, 15.);
        add(&mut s, mesh::sphere(v3(x, y, -2.8), 0.025, 8, 16), bulb);
    }
    s.lights.push(Softbox::aimed(v3(0., 0.6, 0.), -40., 30., 4., 2., 2., Vec3::splat(6.)));
    s
}

/// Depth of field with glass in frame (as in product shots with a glass
/// prop): transmission forces the inline guide path, where a defocused
/// background must not leak into a sharp silhouette.
fn bokeh_glass() -> Scene {
    let mut s = bokeh();
    add(&mut s, mesh::sphere(v3(-0.75, 0.3, 0.3), 0.3, 48, 96), Material::glass(Vec3::splat(1.), 0.0));
    s
}

/// A dark room lit only by small lamps and a slit of light: indirect light
/// carries most of the image, so every pixel is a hard estimate.
fn night_room() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 1.5, 4.5), v3(0., 1., 0.), 28., 0.));
    floor_and_wall(&mut s, Material::dielectric(v3(0.45, 0.3, 0.2), 0.5), Material::dielectric(Vec3::splat(0.8), 0.9));
    add(&mut s, quad(v3(-3., 1.5, 0.), v3(0., 0., 3.), v3(0., 1.5, 0.)), Material::dielectric(v3(0.7, 0.7, 0.75), 0.9));
    add(&mut s, boxed(v3(0.5, 0.4, -0.5), v3(0.9, 0.4, 0.5)), Material::dielectric(v3(0.2, 0.25, 0.4), 0.7));
    add(&mut s, boxed(v3(-1.6, 0.6, -1.5), v3(0.3, 0.6, 0.3)), Material::metal(Vec3::splat(0.8), 0.3));
    // A shade hides the bulb: the room sees only its bounce.
    add(&mut s, boxed(v3(1.8, 1.35, -1.5), v3(0.25, 0.02, 0.25)), Material::dielectric(Vec3::splat(0.9), 0.8));
    s.extra_lights.push(GpuLight::sphere(v3(1.8, 1.25, -1.5), 0.05, v3(1500., 1100., 700.)));
    s.extra_lights.push(GpuLight::spot(v3(-2.5, 2.8, 2.), 0.03, v3(1., -1., -1.), 0.97, 0.99, v3(4000., 4000., 4500.)));
    s.environment = (Vec3::splat(0.002), Vec3::splat(0.002));
    s
}

/// Mirror-like surfaces facing each other with a small light between them:
/// long specular chains and fireflies.
fn mirrors() -> Scene {
    let mut s = empty(Camera::lens(v3(0.3, 1.2, 4.), v3(0., 0.8, 0.), 35., 0.));
    floor_and_wall(&mut s, Material::metal(Vec3::splat(0.6), 0.15), Material::metal(Vec3::splat(0.9), 0.0));
    add(&mut s, quad(v3(-2.2, 1.2, 0.), v3(0., 0., 2.), v3(0., 1.2, 0.)), Material::metal(Vec3::splat(0.9), 0.0));
    add(&mut s, mesh::sphere(v3(0., 0.5, 0.), 0.5, 48, 96), Material::dielectric(v3(0.9, 0.2, 0.1), 0.2));
    add(&mut s, mesh::sphere(v3(0.9, 0.3, 0.8), 0.3, 32, 64), Material::glass(Vec3::splat(1.), 0.0));
    s.extra_lights.push(GpuLight::sphere(v3(0.8, 2., 0.5), 0.04, Vec3::splat(3000.)));
    s
}

/// Thin bright emitters against dark detailed geometry (signage, LEDs).
fn neon() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 1.2, 4.), v3(0., 1., 0.), 35., 2.8));
    s.camera.focus = Some(v3(0., 1., -1.));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.05), 0.2), Material::dielectric(Vec3::splat(0.08), 0.6));
    for i in 0..8 {
        let mut m = Material::dielectric(Vec3::ZERO, 0.5);
        m.emission = if i % 2 == 0 { v3(30., 3., 12.) } else { v3(3., 15., 30.) };
        add(&mut s, boxed(v3(-1.75 + 0.5 * i as f32, 1.0 + 0.1 * i as f32, -1.), v3(0.2, 0.015, 0.015)), m);
    }
    add(&mut s, mesh::sphere(v3(0., 0.4, 0.4), 0.4, 48, 96), Material::metal(Vec3::splat(0.9), 0.1));
    s
}

/// Thin parallel bars and wires: aliasing, moiré and crawling edges.
fn fence() -> Scene {
    let mut s = empty(Camera::lens(v3(1.5, 1.1, 4.), v3(0., 0.8, -1.), 35., 0.));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.5), 0.6), Material::dielectric(v3(0.85, 0.8, 0.7), 0.9));
    for i in 0..40 {
        let x = -3. + 0.15 * i as f32;
        add(&mut s, boxed(v3(x, 0.9, -1.), v3(0.008, 0.9, 0.008)), Material::metal(Vec3::splat(0.7), 0.3));
    }
    for j in 0..6 {
        add(&mut s, boxed(v3(0., 0.2 + 0.3 * j as f32, -0.98), v3(3., 0.004, 0.004)), Material::dielectric(Vec3::splat(0.1), 0.5));
    }
    s.extra_lights.push(GpuLight::sun(v3(-0.4, 0.6, 0.7), 0.01, Vec3::splat(6.)));
    s.environment = (v3(0.25, 0.3, 0.4), v3(0.2, 0.2, 0.2));
    s
}

/// A procedural stone floor seen at a grazing angle under low sun: fine
/// texture shimmer and long contact shadows.
fn grazing() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 0.35, 4.), v3(0., 0.1, -4.), 35., 0.));
    let mut stone = Material::dielectric(v3(0.5, 0.48, 0.45), 0.7);
    stone.procedural = 2;
    add(&mut s, quad(v3(0., 0., -4.), v3(8., 0., 0.), v3(0., 0., -8.)), stone);
    for i in 0..5 {
        add(&mut s, mesh::sphere(v3(-2. + i as f32, 0.2, -1. - 1.5 * i as f32), 0.2, 24, 48), Material::dielectric(v3(0.8, 0.8, 0.8), 0.4));
    }
    s.extra_lights.push(GpuLight::sun(v3(-0.8, 0.15, -0.3), 0.01, Vec3::splat(8.)));
    s.environment = (v3(0.2, 0.3, 0.5), v3(0.4, 0.35, 0.3));
    s
}

/// A chrome sphere racing past a glass block: fast object motion, motion
/// blur and disocclusion behind it.
fn spinner() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 1., 4.), v3(0., 0.5, 0.), 40., 0.));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.6), 0.4), Material::dielectric(v3(0.3, 0.45, 0.6), 0.8));
    add(&mut s, boxed(v3(0., 0.4, -0.6), v3(0.3, 0.4, 0.3)), Material::glass(Vec3::splat(1.), 0.0));
    // Last object: moved by the source every frame.
    add(&mut s, mesh::sphere(Vec3::ZERO, 0.3, 48, 96), Material::metal(Vec3::splat(0.95), 0.05));
    s.lights.push(Softbox::aimed(v3(0., 0.5, 0.), 30., 40., 4., 2., 2., Vec3::splat(10.)));
    s.environment = (Vec3::splat(0.1), Vec3::splat(0.06));
    s
}

/// Tinted glass inside clear glass beside a solid lens, in hard sun: long
/// refraction chains, coloured caustics and shadows through several walls.
fn nested_glass() -> Scene {
    let mut s = empty(Camera::lens(v3(0.6, 1.3, 3.8), v3(0., 0.55, 0.), 50., 0.));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.7), 0.5), Material::dielectric(v3(0.25, 0.35, 0.5), 0.8));
    add(&mut s, boxed(v3(-0.5, 0.6, 0.), v3(0.5, 0.6, 0.5)), Material::glass(Vec3::splat(1.), 0.0));
    add(&mut s, mesh::sphere(v3(-0.5, 0.6, 0.), 0.35, 48, 96), Material::glass(v3(1., 0.35, 0.2), 0.0));
    add(&mut s, mesh::sphere(v3(0.75, 0.4, 0.3), 0.4, 48, 96), Material::glass(v3(0.5, 0.9, 0.6), 0.05));
    s.extra_lights.push(GpuLight::sun(v3(0.5, 0.7, 0.4), 0.0047, Vec3::splat(12.)));
    s.environment = (v3(0.3, 0.4, 0.6), v3(0.3, 0.3, 0.3));
    s
}

/// Black piano lacquer and chrome on a glossy white floor under two
/// softboxes: every surface mirrors every other at a different sharpness.
fn lacquer() -> Scene {
    let mut s = empty(Camera::lens(v3(0.8, 0.9, 3.6), v3(0., 0.4, 0.), 50., 4.));
    s.camera.focus = Some(v3(0., 0.4, 0.4));
    let mut floor = Material::dielectric(Vec3::splat(0.8), 0.18);
    floor.coat = 0.5;
    floor_and_wall(&mut s, floor, Material::dielectric(Vec3::splat(0.75), 0.9));
    let mut black = Material::dielectric(Vec3::splat(0.01), 0.4);
    black.coat = 1.;
    add(&mut s, boxed(v3(-0.5, 0.4, 0.), v3(0.5, 0.4, 0.4)), black);
    add(&mut s, mesh::sphere(v3(0.6, 0.35, 0.2), 0.35, 48, 96), Material::metal(Vec3::splat(0.95), 0.0));
    s.lights.push(Softbox::aimed(v3(0., 0.4, 0.), 50., 35., 3.5, 0.8, 2., Vec3::splat(14.)));
    s.lights.push(Softbox::aimed(v3(0., 0.4, 0.), -60., 20., 3.5, 0.3, 2.5, Vec3::splat(20.)));
    s.environment = (Vec3::splat(0.15), Vec3::splat(0.1));
    s
}

/// Products lit only by a photograph of a studio: three bright panels and a
/// dim room, as most HDRI scenes are. No lamp to aim at, just the picture.
fn hdri_table() -> Scene {
    let mut s = empty(Camera::lens(v3(0.8, 1.1, 3.8), v3(0., 0.35, 0.), 50., 2.8));
    s.camera.focus = Some(v3(0., 0.35, 0.3));
    s.lights.clear();
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.7), 0.6), Material::dielectric(Vec3::splat(0.6), 0.9));
    add(&mut s, boxed(v3(-0.7, 0.35, 0.), v3(0.35, 0.35, 0.35)), Material::dielectric(v3(0.7, 0.15, 0.1), 0.35));
    add(&mut s, mesh::sphere(v3(0.1, 0.35, 0.3), 0.35, 64, 128), Material::metal(v3(0.9, 0.7, 0.4), 0.3));
    let mut glossy = Material::dielectric(v3(0.05, 0.12, 0.3), 0.5);
    glossy.coat = 1.;
    add(&mut s, mesh::sphere(v3(0.95, 0.3, 0.), 0.3, 64, 128), glossy);
    let (width, height) = (512usize, 256usize);
    let mut pixels = vec![v3(0.12, 0.12, 0.14); width * height];
    for (x0, y0, w, h, light) in [(30, 50, 60, 40, v3(9., 8.5, 8.)), (330, 70, 14, 60, v3(24., 24., 26.)), (200, 10, 110, 20, v3(5., 5., 5.))] {
        for y in y0..y0 + h {
            for x in x0..x0 + w { pixels[y * width + x] = light; }
        }
    }
    s.world.hdri = Some(pm_studio::environment::EnvironmentMap { width: width as u32, height: height as u32, pixels, ..Default::default() });
    s
}

/// A tiled pool under a hard sun: everything below is seen, and lit, only
/// through a rippled surface.
fn pool() -> Scene {
    let mut s = empty(Camera::lens(v3(0.5, 2.1, 3.9), v3(0., 0.1, -0.2), 40., 0.));
    for i in 0..196 {
        let (x, z) = ((i % 14) as f32, (i / 14) as f32);
        let shade = if (i % 14 + i / 14) % 2 == 0 { v3(0.75, 0.85, 0.85) } else { v3(0.15, 0.45, 0.55) };
        add(&mut s, boxed(v3(-2.6 + 0.4 * x, -0.02, -3. + 0.4 * z), v3(0.19, 0.02, 0.19)), Material::dielectric(shade, 0.3));
    }
    add(&mut s, mesh::sphere(v3(-0.6, 0.3, 0.2), 0.28, 48, 96), Material::dielectric(v3(0.85, 0.2, 0.1), 0.4));
    add(&mut s, boxed(v3(0.7, 0.45, -0.3), v3(0.2, 0.45, 0.2)), Material::metal(v3(0.9, 0.7, 0.4), 0.25));
    const N: u32 = 160;
    let mut water = Mesh::default();
    for j in 0..=N {
        for i in 0..=N {
            let (x, z) = (-2.6 + 5.2 * i as f32 / N as f32, -2.8 + 5.2 * j as f32 / N as f32);
            let (a, b, c) = (5. * x + 2. * z, 3. * z - 4. * x + 1., 9. * z + 3. * x);
            let slope = (0.1 * a.cos() - 0.072 * b.cos() + 0.018 * c.cos(), 0.04 * a.cos() + 0.054 * b.cos() + 0.054 * c.cos());
            water.positions.push(v3(x, 0.7 + 0.02 * a.sin() + 0.018 * b.sin() + 0.006 * c.sin(), z));
            water.normals.push(v3(-slope.0, 1., -slope.1).normalize());
            water.uvs.push([0., 0.]);
            if i < N && j < N {
                let k = j * (N + 1) + i;
                water.indices.extend([[k, k + N + 1, k + 1], [k + 1, k + N + 1, k + N + 2]]);
            }
        }
    }
    // Sides and a bottom close the body of water.
    let rim = [(-2.6, 2.4), (2.6, 2.4), (2.6, -2.8), (-2.6, -2.8)];
    for k in 0..4 {
        let ((x0, z0), (x1, z1)) = (rim[k], rim[(k + 1) % 4]);
        let n = v3(z1 - z0, 0., x0 - x1).normalize() * -1.;
        let at = water.positions.len() as u32;
        for (x, y, z) in [(x0, 0.005, z0), (x1, 0.005, z1), (x1, 0.7, z1), (x0, 0.7, z0)] {
            water.positions.push(v3(x, y, z));
            water.normals.push(n);
            water.uvs.push([0., 0.]);
        }
        water.indices.extend([[at, at + 1, at + 2], [at, at + 2, at + 3]]);
    }
    let mut blue = Material::glass(v3(0.8, 0.95, 0.98), 0.);
    blue.ior = 1.33;
    add(&mut s, water, blue);
    s.extra_lights.push(GpuLight::sphere(v3(-3., 7., 2.), 0.15, Vec3::splat(2500.)));
    s.environment = (v3(0.35, 0.45, 0.6), v3(0.2, 0.2, 0.2));
    s
}

/// Neon strips and small bulbs behind frosted glass, as in product shots: the
/// only light arrives through a rough surface, out of focus.
fn frost_lights() -> Scene {
    let mut s = empty(Camera::lens(v3(0.3, 1., 4.2), v3(0., 0.7, 0.), 50., 2.));
    s.camera.focus = Some(v3(0., 0.7, 0.6));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.2), 0.15), Material::dielectric(Vec3::splat(0.3), 0.8));
    for i in 0..5 {
        let x = -1.6 + 0.8 * i as f32;
        let mut strip = Material::dielectric(Vec3::ZERO, 0.5);
        strip.emission = [v3(14., 2., 5.), v3(2., 8., 14.), v3(14., 9., 3.)][i % 3];
        add(&mut s, boxed(v3(x, 0.8, -1.2), v3(0.03, 0.7, 0.03)), strip);
        let mut bulb = Material::dielectric(Vec3::ZERO, 0.5);
        bulb.emission = v3(60., 45., 25.);
        add(&mut s, mesh::sphere(v3(x + 0.4, 0.35 + 0.2 * (i % 3) as f32, -0.8), 0.035, 24, 48), bulb);
    }
    add(&mut s, boxed(v3(-0.55, 0.75, 0.), v3(0.5, 0.75, 0.04)), Material::glass(Vec3::splat(0.97), 0.3));
    add(&mut s, boxed(v3(0.6, 0.6, 0.3), v3(0.4, 0.6, 0.04)), Material::glass(v3(0.7, 0.9, 1.), 0.12));
    add(&mut s, mesh::sphere(v3(0., 0.3, 0.9), 0.3, 48, 96), Material::metal(Vec3::splat(0.9), 0.15));
    s.environment = (Vec3::splat(0.03), Vec3::splat(0.02));
    s
}

/// Neon tubes as the only light.
fn tubes(s: &mut Scene) {
    for (x, z, light) in [(-1.5, -0.6, v3(16., 2., 6.)), (1.5, -0.8, v3(2., 7., 16.)), (0.2, -2., v3(14., 8., 2.))] {
        let mut tube = Material::dielectric(Vec3::ZERO, 0.5);
        tube.emission = light;
        add(s, boxed(v3(x, 1., z), v3(0.03, 0.8, 0.03)), tube);
    }
}

/// Neon in fog: the glow around each tube is light scattered by the air.
fn neon_fog() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 1.1, 4.2), v3(0., 0.9, 0.), 40., 0.));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.15), 0.3), Material::dielectric(Vec3::splat(0.3), 0.9));
    tubes(&mut s);
    add(&mut s, mesh::sphere(v3(0., 0.45, 0.3), 0.45, 48, 96), Material::dielectric(Vec3::splat(0.6), 0.5));
    s.world.atmosphere.density = 0.08;
    s.world.atmosphere.anisotropy = 0.3;
    s.world.atmosphere.distance = 20.;
    s
}

/// Wax and skin-like solids lit by nothing but neon.
fn neon_wax() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 1., 4.), v3(0., 0.6, 0.), 40., 0.));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.3), 0.5), Material::dielectric(Vec3::splat(0.3), 0.9));
    tubes(&mut s);
    for (x, tint) in [(-0.6, v3(0.9, 0.6, 0.45)), (0.5, v3(0.85, 0.85, 0.7))] {
        let mut wax = Material::dielectric(tint, 0.4);
        wax.subsurface = 0.08;
        add(&mut s, mesh::sphere(v3(x, 0.45, 0.3), 0.45, 48, 96), wax);
    }
    s
}

/// Low sun through blinds into a hazy dark room: light shafts, striped
/// shadows and light that reaches the rest only by bouncing.
fn blinds() -> Scene {
    let mut s = empty(Camera::lens(v3(1.8, 1.5, 4.2), v3(-0.6, 1.1, -0.5), 28., 0.));
    floor_and_wall(&mut s, Material::dielectric(v3(0.35, 0.22, 0.14), 0.4), Material::dielectric(Vec3::splat(0.7), 0.9));
    let wall = Material::dielectric(Vec3::splat(0.7), 0.9);
    add(&mut s, boxed(v3(-3., 0.4, 0.), v3(0.05, 0.4, 6.)), wall.clone());
    add(&mut s, boxed(v3(-3., 2.9, 0.), v3(0.05, 0.5, 6.)), wall.clone());
    add(&mut s, boxed(v3(-3., 1.6, -2.4), v3(0.05, 0.8, 1.2)), wall.clone());
    add(&mut s, boxed(v3(-3., 1.6, 3.6), v3(0.05, 0.8, 2.4)), wall.clone());
    add(&mut s, boxed(v3(0., 3.4, 0.), v3(6., 0.05, 6.)), wall);
    for i in 0..16 {
        add(&mut s, boxed(v3(-2.95, 0.85 + 0.1 * i as f32, 0.), v3(0.04, 0.012, 1.25)), Material::dielectric(Vec3::splat(0.8), 0.6));
    }
    add(&mut s, mesh::sphere(v3(-0.4, 0.4, 0.), 0.4, 48, 96), Material::metal(v3(0.9, 0.6, 0.3), 0.25));
    s.extra_lights.push(GpuLight::sun(v3(-0.8, 0.45, 0.1), 0.0047, v3(30., 25., 18.)));
    s.environment = (v3(0.1, 0.15, 0.25), v3(0.08, 0.08, 0.08));
    s.world.atmosphere.density = 0.06;
    s.world.atmosphere.anisotropy = 0.5;
    s.world.atmosphere.distance = 20.;
    s
}

/// Hundreds of overlapping translucent leaves against the sun.
fn foliage() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 1., 3.2), v3(0., 1., 0.), 60., 2.));
    s.camera.focus = Some(v3(0., 1., 0.4));
    floor_and_wall(&mut s, Material::dielectric(v3(0.2, 0.25, 0.1), 0.9), Material::dielectric(v3(0.4, 0.5, 0.3), 0.9));
    for shade in 0..3 {
        let mut leaves = Mesh::default();
        for i in 0..160 {
            let k = (i * 3 + shade) as f32;
            let r = |n: f32| (k * n).sin() * 0.5 + 0.5;
            let c = v3(-1.4 + 2.8 * r(12.9898), 0.2 + 1.7 * r(78.233), -1.2 + 2. * r(37.719));
            let a = k * 2.399963;
            let u = v3(a.cos(), 0.5 * (a * 1.7).sin(), a.sin()).normalize();
            let v = u.cross(v3(0.3, 1., 0.2)).normalize();
            let q = quad(c, u * 0.14, v * 0.06);
            let at = leaves.positions.len() as u32;
            leaves.positions.extend(q.positions);
            leaves.normals.extend(q.normals);
            leaves.uvs.extend(q.uvs);
            leaves.indices.extend(q.indices.iter().map(|t| t.map(|x| x + at)));
        }
        let mut m = Material::dielectric(v3(0.12 + 0.08 * shade as f32, 0.35, 0.05), 0.45);
        m.procedural = 4;
        add(&mut s, leaves, m);
    }
    s.extra_lights.push(GpuLight::sun(v3(0.3, 0.6, -0.7), 0.0047, v3(14., 12., 9.)));
    s.environment = (v3(0.35, 0.5, 0.8), v3(0.2, 0.25, 0.1));
    s
}

/// A tuft of fine blond and dark hair, strongly backlit.
fn hair() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 1., 3.4), v3(0., 0.8, 0.), 60., 0.));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.3), 0.6), Material::dielectric(Vec3::splat(0.15), 0.9));
    for (x, color) in [(-0.6, v3(0.75, 0.55, 0.3)), (0.6, v3(0.08, 0.05, 0.03))] {
        let mut m = Mesh::default();
        for j in 0..260 {
            let a = j as f32 * 2.399963;
            let r = (j as f32 / 260.).sqrt() * 0.4;
            let strand: Vec<_> = (0..12)
                .map(|k| {
                    let t = k as f32 / 11.;
                    let bend = a + 1.2 * t;
                    (v3(x + r * bend.cos() * (1. + 0.3 * t), 1.5 * (1. - 0.4 * r) * t, r * bend.sin()), 0.005 * (1. - 0.8 * t))
                })
                .collect();
            m.add_strand(&strand, 4).unwrap();
        }
        add(&mut s, m, Material::hair(color, 0.3));
    }
    s.lights.push(Softbox::aimed(v3(0., 0.8, 0.), 165., 35., 3., 0.8, 0.8, Vec3::splat(30.)));
    s.lights.push(Softbox::aimed(v3(0., 0.8, 0.), -40., 30., 4., 1.5, 1.5, Vec3::splat(5.)));
    s
}

/// Sixty small coloured lamps over a glossy floor: no pixel can sample
/// them all.
fn many_lamps() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 1.4, 4.4), v3(0., 0.6, -0.5), 30., 0.));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.4), 0.15), Material::dielectric(Vec3::splat(0.6), 0.9));
    for i in 0..5 {
        add(&mut s, boxed(v3(-2. + i as f32, 0.4, -0.8 + 0.3 * (i % 2) as f32), v3(0.25, 0.4, 0.25)), Material::dielectric(Vec3::splat(0.7), 0.5));
    }
    for i in 0..60 {
        let (x, z) = (-2.8 + 0.62 * (i % 10) as f32, -2.4 + 0.75 * (i / 10) as f32);
        let hue = i as f32 * 0.7;
        let color = v3(1. + hue.cos(), 1. + (hue + 2.1).cos(), 1. + (hue + 4.2).cos());
        s.extra_lights.push(GpuLight::sphere(v3(x, 1.6 + 0.2 * (i % 3) as f32, z), 0.03, color * 60.));
    }
    s
}

/// A flame: glowing, uneven smoke that lights its surroundings.
fn fire() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 1., 3.8), v3(0., 0.8, 0.), 45., 0.));
    floor_and_wall(&mut s, Material::dielectric(v3(0.35, 0.3, 0.28), 0.7), Material::dielectric(Vec3::splat(0.4), 0.9));
    add(&mut s, boxed(v3(0., 0.08, 0.), v3(0.5, 0.08, 0.1)), Material::dielectric(v3(0.1, 0.06, 0.04), 0.9));
    add(&mut s, mesh::sphere(v3(1., 0.35, 0.2), 0.35, 48, 96), Material::metal(Vec3::splat(0.9), 0.1));
    for i in 0..3 {
        let f = i as f32;
        s.world.volumes.push(pm_studio::environment::Volume {
            shape: pm_studio::environment::VolumeShape::Sphere,
            center: v3(0.08 * f, 0.45 + 0.4 * f, 0.),
            size: Vec3::splat(0.42 - 0.1 * f),
            density: 6. - 1.5 * f,
            color: v3(1., 0.45 - 0.1 * f, 0.1),
            anisotropy: 0.2,
        });
        s.world.volume_noise.push(pm_studio::environment::VolumeNoise { noise_scale: 4., noise_amp: 0.9, edge_softness: 0.8, emission: 5. });
    }
    s.environment = (Vec3::splat(0.01), Vec3::splat(0.01));
    s
}

/// The same flame with a glass ball before it and thin smoke around it: fire
/// seen through refraction, in a mirror and through haze at once.
fn campfire() -> Scene {
    let mut s = fire();
    let mut glass = Material::glass(Vec3::splat(1.), 0.0);
    glass.dispersion = 1.;
    add(&mut s, mesh::sphere(v3(-0.75, 0.4, 0.9), 0.4, 48, 96), glass);
    s.world.volumes.push(pm_studio::environment::Volume {
        shape: pm_studio::environment::VolumeShape::Sphere,
        center: v3(0., 1., 0.),
        size: Vec3::splat(1.8),
        density: 0.15,
        color: Vec3::splat(0.9),
        anisotropy: 0.4,
    });
    s.world.volume_noise.push(pm_studio::environment::VolumeNoise { noise_scale: 2., noise_amp: 0.7, edge_softness: 0.8, emission: 0. });
    s
}

/// A glass tank of tinted water with things standing in it, lit from above:
/// light reaches them only through two refracting layers.
fn tank() -> Scene {
    let mut s = empty(Camera::lens(v3(0.4, 1.3, 4.), v3(0., 0.6, 0.), 45., 0.));
    floor_and_wall(&mut s, Material::dielectric(v3(0.5, 0.4, 0.3), 0.4), Material::dielectric(Vec3::splat(0.6), 0.9));
    add(&mut s, boxed(v3(0., 0.6, 0.), v3(1., 0.6, 0.45)), Material::glass(Vec3::splat(1.), 0.0));
    let mut water = Material::glass(v3(0.75, 0.93, 0.97), 0.0);
    water.ior = 1.33;
    add(&mut s, boxed(v3(0., 0.5, 0.), v3(0.96, 0.46, 0.41)), water);
    add(&mut s, mesh::sphere(v3(-0.5, 0.3, 0.), 0.22, 32, 64), Material::dielectric(v3(0.9, 0.45, 0.1), 0.4));
    add(&mut s, boxed(v3(0.35, 0.3, -0.1), v3(0.12, 0.25, 0.12)), Material::metal(v3(0.9, 0.7, 0.3), 0.2));
    s.lights.push(Softbox::aimed(v3(0., 0.6, 0.), 20., 70., 3.5, 0.8, 0.8, Vec3::splat(40.)));
    s.environment = (Vec3::splat(0.05), Vec3::splat(0.03));
    s
}

/// A video wall of hundreds of small bright tiles as the only light, over a
/// glossy stage.
fn led_wall() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 1.2, 4.4), v3(0., 0.9, 0.), 35., 2.8));
    s.camera.focus = Some(v3(0., 0.6, 0.3));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.08), 0.25), Material::dielectric(Vec3::splat(0.05), 0.8));
    for i in 0..320 {
        let (x, y) = ((i % 20) as f32, (i / 20) as f32);
        let wave = (x * 0.5 + y * 0.7).sin() * 0.5 + 0.5;
        let mut tile = Material::dielectric(Vec3::ZERO, 0.5);
        tile.emission = v3(1. + 14. * wave, 2. + 5. * (1. - wave), 3. + 12. * (1. - wave));
        add(&mut s, quad(v3(-1.9 + 0.2 * x, 0.25 + 0.13 * y, -2.9), v3(0.04, 0., 0.), v3(0., 0.025, 0.)), tile);
    }
    add(&mut s, mesh::sphere(v3(-0.5, 0.5, 0.3), 0.5, 48, 96), Material::metal(Vec3::splat(0.95), 0.05));
    add(&mut s, boxed(v3(0.7, 0.4, 0.2), v3(0.3, 0.4, 0.3)), Material::dielectric(Vec3::splat(0.75), 0.6));
    s
}

/// Cut gems that split light into colours, turning under small hard lamps.
fn gems() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 1., 3.4), v3(0., 0.4, 0.), 55., 0.));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.12), 0.3), Material::dielectric(Vec3::splat(0.3), 0.9));
    for i in 0..5 {
        let mut gem = Material::glass(Vec3::splat(1.), 0.0);
        gem.dispersion = 1.;
        gem.ior = 2.1;
        // Few segments and flat faces: a brilliant, not a ball.
        let round = mesh::sphere(v3(-1.2 + 0.6 * i as f32, 0.35, 0.25 * (i % 2) as f32), 0.27, 5, 8);
        let mut cut = Mesh::default();
        for t in &round.indices {
            let [a, b, c] = t.map(|k| round.positions[k as usize]);
            let n = (b - a).cross(c - a);
            if n.length() < 1e-7 {
                continue;
            }
            let at = cut.positions.len() as u32;
            cut.positions.extend([a, b, c]);
            cut.normals.extend([n.normalize(); 3]);
            cut.uvs.extend([[0.; 2]; 3]);
            cut.indices.push([at, at + 1, at + 2]);
        }
        add(&mut s, cut, gem);
    }
    for (x, z) in [(-1.5, 1.5), (0.3, 2.), (1.8, 0.8)] {
        s.extra_lights.push(GpuLight::sphere(v3(x, 2.6, z), 0.05, Vec3::splat(1200.)));
    }
    s.lights.push(Softbox::aimed(v3(0., 0.5, 0.), -50., 25., 4., 1., 1.5, Vec3::splat(10.)));
    s.environment = (Vec3::splat(0.06), Vec3::splat(0.03));
    s
}

/// Backlit wax and marble: light that enters in one place and leaves in
/// another.
fn wax() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 0.9, 3.4), v3(0., 0.5, 0.), 55., 0.));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.4), 0.5), Material::dielectric(Vec3::splat(0.2), 0.9));
    let mut candle = Material::dielectric(v3(0.95, 0.75, 0.5), 0.35);
    candle.subsurface = 0.08;
    candle.ior = 1.45;
    add(&mut s, boxed(v3(-0.6, 0.5, 0.), v3(0.2, 0.5, 0.2)), candle);
    let mut marble = Material::dielectric(v3(0.85, 0.87, 0.9), 0.15);
    marble.subsurface = 0.03;
    add(&mut s, mesh::sphere(v3(0.5, 0.45, 0.), 0.45, 48, 96), marble);
    s.extra_lights.push(GpuLight::sphere(v3(-0.9, 1.2, -1.2), 0.1, Vec3::splat(260.)));
    s.lights.push(Softbox::aimed(v3(0., 0.5, 0.), 40., 30., 4., 1.5, 1.5, Vec3::splat(4.)));
    s
}

/// Brushed steel and a thin-film bubble: stretched highlights and
/// interference colours.
fn brushed() -> Scene {
    let mut s = empty(Camera::lens(v3(0.5, 1., 3.4), v3(0., 0.5, 0.), 50., 0.));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.25), 0.5), Material::dielectric(Vec3::splat(0.5), 0.9));
    let mut steel = Material::metal(Vec3::splat(0.75), 0.3);
    steel.anisotropy = 0.85;
    add(&mut s, boxed(v3(-0.6, 0.45, 0.), v3(0.45, 0.45, 0.3)), steel.clone());
    steel.anisotropy = -0.7;
    add(&mut s, mesh::sphere(v3(0.45, 0.3, 0.6), 0.3, 48, 96), steel);
    let mut bubble = Material::glass(Vec3::splat(1.), 0.0);
    bubble.film_nm = 420.;
    bubble.ior = 1.02;
    add(&mut s, mesh::sphere(v3(0.7, 0.9, -0.4), 0.4, 48, 96), bubble);
    s.lights.push(Softbox::aimed(v3(0., 0.5, 0.), 45., 40., 3.5, 0.5, 2., Vec3::splat(16.)));
    s.lights.push(Softbox::aimed(v3(0., 0.5, 0.), -50., 25., 3.5, 1.5, 0.3, Vec3::splat(12.)));
    s.environment = (Vec3::splat(0.12), Vec3::splat(0.08));
    s
}

/// A wet corridor lit by thin glowing strips, seen end to end.
fn corridor() -> Scene {
    let mut s = empty(Camera::lens(v3(0.3, 1.3, 5.), v3(0., 1.1, -6.), 28., 0.));
    let wall = Material::dielectric(v3(0.3, 0.32, 0.36), 0.6);
    add(&mut s, boxed(v3(0., -0.05, -2.), v3(1.6, 0.05, 8.)), Material::dielectric(Vec3::splat(0.08), 0.08));
    add(&mut s, boxed(v3(0., 2.75, -2.), v3(1.6, 0.05, 8.)), wall.clone());
    add(&mut s, boxed(v3(-1.65, 1.35, -2.), v3(0.05, 1.4, 8.)), wall.clone());
    add(&mut s, boxed(v3(1.65, 1.35, -2.), v3(0.05, 1.4, 8.)), wall.clone());
    add(&mut s, boxed(v3(0., 1.35, -10.), v3(1.6, 1.4, 0.05)), wall);
    for i in 0..7 {
        let mut strip = Material::dielectric(Vec3::ZERO, 0.5);
        strip.emission = if i % 2 == 0 { v3(6., 14., 22.) } else { v3(24., 6., 12.) };
        let z = 3. - 2. * i as f32;
        add(&mut s, boxed(v3(-1.58, 1.35, z), v3(0.01, 1.2, 0.02)), strip.clone());
        add(&mut s, boxed(v3(1.58, 1.35, z - 1.), v3(0.01, 1.2, 0.02)), strip);
    }
    s.environment = (Vec3::ZERO, Vec3::ZERO);
    s
}

/// Snow in full sun with small dark objects: nearly white surfaces keep
/// most light through every bounce.
fn snow() -> Scene {
    let mut s = empty(Camera::lens(v3(0., 1.2, 4.), v3(0., 0.4, 0.), 35., 0.));
    floor_and_wall(&mut s, Material::dielectric(Vec3::splat(0.92), 0.8), Material::dielectric(Vec3::splat(0.92), 0.9));
    for i in 0..7 {
        let f = i as f32;
        add(&mut s, mesh::sphere(v3(-1.8 + 0.6 * f, 0.1 + 0.05 * f, 0.6 * (f * 2.1).sin()), 0.2 + 0.05 * f, 32, 64), Material::dielectric(Vec3::splat(0.92), 0.8));
    }
    add(&mut s, boxed(v3(0.4, 0.5, 1.2), v3(0.04, 0.5, 0.04)), Material::dielectric(v3(0.1, 0.05, 0.03), 0.7));
    s.extra_lights.push(GpuLight::sun(v3(-0.6, 0.5, 0.4), 0.0047, v3(3.4, 3.2, 2.8)));
    s.environment = (v3(0.25, 0.4, 0.8), v3(0.6, 0.7, 0.85));
    s.exposure = 0.7;
    s
}

struct Source {
    scene: Scene,
    meshes: Vec<Arc<Mesh>>,
    orbit_deg_per_frame: f32,
    still: bool,
    /// A converged still at the same instant, as the yardstick.
    reference: bool,
    /// The last object slides along x by this much per frame.
    slide: f32,
    /// Everything but the room turns about itself, by this many degrees per
    /// frame, and drifts sideways.
    spin: f32,
}
/// A turn about the vertical axis through `c`, then a move along x.
fn turned(c: Vec3, degrees: f32, dx: f32) -> Transform {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let x = c.x - (cos * c.x + sin * c.z) + dx;
    let z = c.z - (-sin * c.x + cos * c.z);
    Transform([cos, 0., -sin, 0., 0., 1., 0., 0., sin, 0., cos, 0., x, 0., z, 1.])
}
fn middle(mesh: &Mesh) -> Vec3 {
    let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for p in &mesh.positions {
        lo = v3(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
        hi = v3(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
    }
    (lo + hi) * 0.5
}
impl Source {
    fn new(scene: Scene, orbit_deg_per_frame: f32) -> Self {
        let meshes = scene.objects.iter().map(|o| Arc::new(o.mesh.clone())).collect();
        Self { scene, meshes, orbit_deg_per_frame, still: false, reference: false, slide: 0., spin: 0. }
    }
}
impl SceneSource for Source {
    /// The sky belongs to the world layer, as in a project.
    fn auxiliary_layers(&self, _: &SceneRequest) -> Result<Vec<AuxiliaryLayer>, String> {
        Ok(vec![AuxiliaryLayer { id: "scene".into(), include_void: true }])
    }
    fn is_video_sequence(&self) -> bool { !self.reference }
    fn final_quality(&self, _: &SceneRequest) -> Result<Option<FinalQuality>, String> {
        if self.reference {
            return Ok(Some(FinalQuality {
                // No per-kind limits: the total alone bounds the path.
                sampling: Default::default(),
                min_samples: reference_samples(),
                max_samples: reference_samples(),
                noise_threshold: 0.0,
                max_bounces: var("PM_SCENARIO_REF_BOUNCES").and_then(|v| v.parse().ok()).unwrap_or(8),
                caustics: true,
                denoise: true,
                half_resolution_guides: false,
                custom: true, high: false,
            }));
        }
        // PM_SCENARIO_HIGH=1 renders as the High export does.
        let high = var("PM_SCENARIO_HIGH").is_some();
        let cap = var("PM_SCENARIO_HIGH").and_then(|v| v.parse().ok()).filter(|n| *n > 1).unwrap_or(4096);
        Ok(Some(FinalQuality {
            sampling: if high {
                pm_studio::sampling::SamplingPolicy { diffuse_bounces: 8, glossy_bounces: 16, transmission_bounces: 16, ..pm_studio::sampling::SamplingPolicy::PRODUCTION }
            } else {
                pm_studio::sampling::SamplingPolicy::PRODUCTION
            },
            min_samples: if high { 32 } else { 12 },
            max_samples: if high { cap } else { 128 },
            noise_threshold: 0.12,
            max_bounces: if high { 16 } else { 8 },
            caustics: true,
            denoise: true,
            half_resolution_guides: true,
            custom: false,
            high,
        }))
    }
    fn scene(&self, request: &SceneRequest) -> Result<SceneInput, String> {
        let mut scene = self.scene.clone();
        // PM_SCENARIO_FREEZE holds the camera at one frame of the move.
        let frame = var("PM_SCENARIO_FREEZE")
            .and_then(|v| v.parse::<f32>().ok())
            // A hair of movement keeps the service from reusing the frame.
            .map(|at| at + 1e-3 * (request.ticks * 30 / TPS) as f32)
            .unwrap_or((request.ticks * 30 / TPS) as f32);
        if !self.still {
            let angle = (frame * self.orbit_deg_per_frame).to_radians();
            let c = scene.camera;
            scene.camera.position = c.target + (c.position - c.target).rotate_y(angle);
        }
        let objects = std::mem::take(&mut scene.objects);
        let last = objects.len().saturating_sub(1);
        let instances = objects
            .iter()
            .zip(&self.meshes)
            .enumerate()
            .map(|(i, (o, mesh))| {
                let mut world = Transform::default();
                if i == last && self.slide != 0. {
                    world.0[12] = -1.5 + self.slide * frame;
                    world.0[13] = 0.3;
                    world.0[14] = 0.4;
                }
                // The first two meshes are the room.
                if self.spin != 0. && i >= 2 {
                    let way = if i % 2 == 0 { 1. } else { -1. };
                    world = turned(middle(mesh), way * self.spin * frame, way * 0.02 * frame);
                }
                MeshInstance {
                    layer: "scene".into(),
                    mesh: mesh.clone(),
                    material: o.material,
                    material_palette: None,
                    attributes: None,
                    primary_visible: true,
                    world,
                }
            })
            .collect();
        Ok(SceneInput { scene, instances, materials: None, maps: None, view: Default::default() })
    }
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// PM_SCENARIO_REF=1 renders references at 512 samples, a larger number at that many.
fn reference_samples() -> u32 {
    var("PM_SCENARIO_REF").and_then(|v| v.parse().ok()).filter(|&n| n > 1).unwrap_or(512)
}

fn luma_diff(a: &[u8], b: &[u8]) -> (f64, f64) {
    let mut d: Vec<f32> = a
        .chunks_exact(4)
        .zip(b.chunks_exact(4))
        .map(|(p, q)| (0..3).map(|c| (p[c] as f32 - q[c] as f32).abs()).sum::<f32>() / 3.)
        .collect();
    let mean = d.iter().map(|&v| f64::from(v)).sum::<f64>() / d.len() as f64;
    let k = (d.len() as f64 * 0.995) as usize;
    let k = k.min(d.len() - 1);
    let p = *d.select_nth_unstable_by(k, |x, y| x.total_cmp(y)).1;
    (mean, f64::from(p))
}

fn write_ppm(path: &std::path::Path, w: u32, h: u32, rgba: &[u8]) {
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    for p in rgba.chunks_exact(4) {
        out.extend_from_slice(&p[..3]);
    }
    std::fs::write(path, out).unwrap();
}

struct Run {
    frames: Vec<Vec<u8>>,
    ms: Vec<f64>,
    path: String,
}

fn export(source: &Source, salt: u32, frames: u32, w: u32, h: u32) -> Run {
    let mut service = StudioService::default();
    let mut run = Run { frames: vec![], ms: vec![], path: String::new() };
    // PM_SCENARIO_CENTRED=1 averages each frame with those on either side of
    // it, as a delivered video does. It traces one frame past the last.
    service.centred = var("PM_SCENARIO_CENTRED").is_some();
    let mut film = Vec::new();
    // PM_SCENARIO_WIDE=2 takes two on either side, and so on.
    let ahead = if !service.centred { 0 } else { var("PM_SCENARIO_WIDE").and_then(|v| v.parse::<u32>().ok()).unwrap_or(1).max(1) };
    for f in 0..frames + ahead {
        let request = SceneRequest {
            composition: "comp".into(),
            revision: 1,
            ticks: i64::from(f) * TPS / 30,
            width: w,
            height: h,
            still: None,
        };
        let start = std::time::Instant::now();
        let r = service
            .render(source, request, Tier::Final { samples: 128, salt, denoise: Denoise::Oidn })
            .unwrap();
        run.path = format!("{:?}", r.timings.export_path);
        let mut picture = r.layers[0].texture.clone();
        if service.centred {
            film.push((picture.clone(), service.take_film_guide()));
            if f < ahead { continue; }
            let kept = |i: usize| film[i].1.as_ref().map(|guide| (&film[i].0, guide));
            let now = (f - ahead) as usize;
            picture = film[now].0.clone();
            if let Some(own) = kept(now)
                && let Some(laid) = {
                    let pair = |k: usize| [now.checked_sub(k).and_then(kept), kept(now + k)];
                    let further: Vec<_> = (2..=ahead as usize).map(pair).collect();
                    service.lay_over(own, pair(1), &further, false)
                }
            {
                picture = laid;
            }
        }
        let pixels = common::read(service.device().unwrap(), service.queue().unwrap(), &picture);
        run.ms.push(start.elapsed().as_secs_f64() * 1000.);
        run.frames.push(pixels);
    }
    run
}

#[test]
#[ignore]
fn hard_scenarios() {
    let frames: u32 = var("PM_SCENARIO_FRAMES").and_then(|v| v.parse().ok()).unwrap_or(8);
    let w: u32 = var("PM_SCENARIO_W").and_then(|v| v.parse().ok()).unwrap_or(960);
    let h: u32 = var("PM_SCENARIO_H").and_then(|v| v.parse().ok()).unwrap_or(540);
    let out = var("PM_SCENARIO_OUT").map(std::path::PathBuf::from);
    let only = var("PM_SCENARIO");
    let mut list: Vec<(&str, Scene, f32)> = vec![
        ("caustics", caustics(), 0.6),
        ("frosted", frosted(), 0.6),
        ("bokeh", bokeh(), 0.4),
        ("bokeh-glass", bokeh_glass(), 0.4),
        ("night-room", night_room(), 0.5),
        ("mirrors", mirrors(), 0.6),
        ("neon", neon(), 0.5),
    ];
    // PM_SHARED=<file> renders a scene that other renderers are given as well. The
    // camera moves, and stands where the file puts it in the last frame.
    if let Some(path) = var("PM_SHARED") {
        let mut s = shared_scene(&path);
        let c = s.camera;
        let back = -(0.3 * (frames - 1) as f32).to_radians();
        s.camera.position = c.target + (c.position - c.target).rotate_y(back);
        list = vec![("shared", s, 0.3)];
    }
    list.push(("fence", fence(), 0.6));
    list.push(("grazing", grazing(), 0.3));
    list.push(("spinner", spinner(), 0.0));
    list.extend([
        ("nested-glass", nested_glass(), 0.5),
        ("lacquer", lacquer(), 0.5),
        ("blinds", blinds(), 0.4),
        ("foliage", foliage(), 0.4),
        ("hair", hair(), 0.5),
        ("many-lamps", many_lamps(), 0.5),
        ("fire", fire(), 0.5),
        ("wax", wax(), 0.5),
        ("brushed", brushed(), 0.5),
        ("corridor", corridor(), 0.2),
        ("snow", snow(), 0.4),
        ("campfire", campfire(), 0.5),
        ("tank", tank(), 0.5),
        ("led-wall", led_wall(), 0.5),
        ("spin-gems", gems(), 0.3),
        ("hdri", hdri_table(), 0.5),
        ("pool", pool(), 0.5),
        ("frost-lights", frost_lights(), 0.5),
        ("neon-fog", neon_fog(), 0.5),
        ("neon-wax", neon_wax(), 0.5),
    ]);
    for name in ["hero", "back", "macro", "macbook", "glass", "interior", "interior-night", "interior-white", "skin", "fiber", "smoke", "env-room", "env-street"] {
        let mut s = preset(name, "space-gray", 0.).unwrap();
        // No composition plays on the screens here: they are plainly lit.
        s.materials.iter_mut().for_each(|m| m.screen = false);
        list.push((name, s, 0.5));
    }
    // The same rooms with fast cameras and turning objects, where there is
    // little or no earlier frame to lean on.
    list.extend([
        ("spin-room", night_room(), 0.),
        ("spin-glass", nested_glass(), 0.5),
        ("spin-bokeh", bokeh(), 0.3),
        ("spin-lacquer", lacquer(), 0.),
        ("fast-room", night_room(), 4.),
        ("fast-bokeh", bokeh(), 3.),
        ("fast-lamps", many_lamps(), 3.),
        ("fast-fire", campfire(), 3.),
        ("fast-interior", preset("interior", "space-gray", 0.).unwrap(), 4.),
    ]);
    for (name, scene, orbit) in list {
        if only.as_deref().is_some_and(|o| !o.split(',').any(|n| n == name)) {
            continue;
        }
        let slide = if name == "spinner" { 0.12 } else { 0. };
        let mut moving = Source::new(scene.clone(), orbit);
        moving.slide = slide;
        let spin = if name.starts_with("spin-") { 6. } else { 0. };
        moving.spin = spin;
        let a = export(&moving, 1, frames, w, h);
        let b = export(&moving, 101, frames, w, h);
        let last = frames as usize - 1;
        let (noise, p995) = luma_diff(&a.frames[last], &b.frames[last]);
        let mut still = Source::new(scene, 0.);
        still.still = true;
        still.slide = 0.;
        let s = export(&still, 1, 3.min(frames), w, h);
        let (flicker, flicker_p) = luma_diff(&s.frames[s.frames.len() - 1], &s.frames[s.frames.len() - 2]);
        // PM_SCENARIO_REF_DIR reuses references written by an earlier run.
        let saved = var("PM_SCENARIO_REF_DIR").and_then(|dir| {
            let bytes = std::fs::read(std::path::Path::new(&dir).join(format!("{name}-ref.ppm"))).ok()?;
            let header = format!("P6\n{w} {h}\n255\n").len();
            let rgb = bytes.get(header..)?;
            Some((rgb.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect::<Vec<u8>>(), 0.))
        });
        let reference = saved.or_else(|| var("PM_SCENARIO_REF").map(|_| {
            let mut r = Source::new(still.scene.clone(), orbit);
            r.reference = true;
            let spp = reference_samples();
            r.slide = slide;
            r.spin = spin;
            let start = std::time::Instant::now();
            let mut service = StudioService::default();
            let request = SceneRequest {
                composition: "comp".into(),
                revision: 1,
                ticks: i64::from(frames - 1) * TPS / 30,
                width: w,
                height: h,
                still: None,
            };
            let rendered = service
                .render(&r, request, Tier::Final { samples: spp, salt: 7, denoise: Denoise::Oidn })
                .unwrap();
            let px = common::read(service.device().unwrap(), service.queue().unwrap(), &rendered.layers[0].texture);
            (px, start.elapsed().as_secs_f64())
        }));
        let error = reference.as_ref().map_or(String::new(), |(px, secs)| {
            let (e, p) = luma_diff(&a.frames[last], px);
            let sum = |px: &[u8]| px.chunks_exact(4).map(|p| (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.).sum::<f64>();
            let bias = (sum(&a.frames[last]) - sum(px)) / f64::from(w * h);
            format!(" vs_ref={e:.2} vs_ref_p99.5={p:.1} bias={bias:+.2} ref_s={secs:.0}")
        });
        let steady = &a.ms[1..];
        let ms = steady.iter().sum::<f64>() / steady.len().max(1) as f64;
        println!(
            "SCENARIO {name:<15} noise={noise:.2} p99.5={p995:.1} flicker={flicker:.2} flicker_p99.5={flicker_p:.1} ms={ms:.0} first_ms={:.0} path={}{error}",
            a.ms[0], a.path
        );
        if let Some(dir) = &out {
            std::fs::create_dir_all(dir).unwrap();
            write_ppm(&dir.join(format!("{name}-a.ppm")), w, h, &a.frames[last]);
            write_ppm(&dir.join(format!("{name}-b.ppm")), w, h, &b.frames[last]);
            if let Some((px, _)) = &reference {
                write_ppm(&dir.join(format!("{name}-ref.ppm")), w, h, px);
            }
        }
    }
}
