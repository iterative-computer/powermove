//! A moving light changes the photon map even when the mesh and light count stay fixed.
use pm_studio::{
    environment::World,
    gpu::Renderer,
    math::{Vec3, v3},
    mesh::Mesh,
    scatter::Instance,
    scene::{Camera, GpuLight, Material, Object, Scene},
};

const SIDE: usize = 80;
const PITCH: f64 = 2. / SIDE as f64; // 12 mm lens, 24 mm gate, 1 m above the receiver
const HEIGHT: f64 = 1.6;
const RADIUS: f64 = 0.10;
const OUTER: f64 = 0.95;
const INNER: f64 = 0.98;
const ALBEDO: f64 = 0.7;
const RADIANCE: f64 = 100.;

fn setup() -> Scene {
    let plane = Mesh {
        positions: vec![
            v3(-1.1, 0., -1.1),
            v3(1.1, 0., -1.1),
            v3(1.1, 0., 1.1),
            v3(-1.1, 0., 1.1),
        ],
        normals: vec![Vec3::Y; 4],
        uvs: vec![[0., 0.]; 4],
        indices: vec![[0, 2, 1], [0, 3, 2]],
        ..Default::default()
    };
    Scene {
        meters_per_unit: 1.,
        world: World::default(),
        objects: vec![Object {
            mesh: plane,
            material: 0,
        }],
        instances: vec![Instance::default()],
        materials: vec![Material {
            specular: 0.,
            ..Material::dielectric(Vec3::splat(ALBEDO as f32), 1.)
        }],
        camera: Camera::lens(Vec3::Y, Vec3::ZERO, 12., 0.),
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

// Keep the geometry resident between light edits. Re-uploading it every
// frame would mask a stale photon map after a light-only update.
fn trace_light_frame(renderer: &mut Renderer, scene: &Scene, frame: usize, samples: u32) {
    let prepared = scene.prepare();
    let i = prepared.instancing.as_ref().unwrap();
    renderer.set_instanced_scene(
        scene,
        &prepared,
        &i.geometries,
        &i.placements,
        i.top_nodes,
        frame == 0,
    );
    renderer.trace(samples, 4, true, 1_000_000);
}

fn render_light_frame(
    renderer: &mut Renderer,
    scene: &Scene,
    frame: usize,
    samples: u32,
) -> Vec<f64> {
    trace_light_frame(renderer, scene, frame, samples);
    renderer
        .linear_beauty()
        .chunks_exact(4)
        .map(|p| {
            assert!(p[..3].iter().all(|v| v.is_finite() && *v >= 0.));
            // Achromatic light and materials. Average all three channels.
            f64::from(p[0] + p[1] + p[2]) / 3.
        })
        .collect()
}

// The sphere presents a disk of area pi*r² from every direction. Integrating
// smoothstep over d(cos theta) gives the same area as a step at the midpoint.
// After Lambertian reflection the integral of outgoing radiance over the
// receiver is independent of height. For the second moment, the disk projects
// to an ellipse of radii r and r/cos(theta), offset by h*tan(theta).
fn expected_spot() -> (f64, f64) {
    let solid_angle = std::f64::consts::TAU * (1. - (INNER + OUTER) / 2.);
    let integral = ALBEDO * RADIANCE * RADIUS.powi(2) * solid_angle;
    let mut moment = 0.;
    let mut total = 0.;
    for i in 0..1024 {
        let cosine = OUTER + (1. - OUTER) * (i as f64 + 0.5) / 1024.;
        let t = ((cosine - OUTER) / (INNER - OUTER)).min(1.);
        let weight = t * t * (3. - 2. * t);
        let sec2 = 1. / cosine.powi(2);
        moment += weight * (HEIGHT.powi(2) * (sec2 - 1.) + RADIUS.powi(2) * (1. + sec2) / 4.);
        total += weight;
    }
    (integral, (moment / total).sqrt())
}

fn check_spot(image: &[f64], center: f64) {
    let (mut mass, mut x, mut z, mut r2) = (0., 0., 0., 0.);
    for (i, &value) in image.iter().enumerate() {
        let dx = (i % SIDE) as f64 * PITCH + PITCH / 2. - 1. - center;
        let dz = (i / SIDE) as f64 * PITCH + PITCH / 2. - 1.;
        mass += value;
        x += value * dx;
        z += value * dz;
        r2 += value * (dx * dx + dz * dz);
    }
    let energy = mass * PITCH.powi(2);
    let offset_px = x.hypot(z) / (mass * PITCH);
    let radius = (r2 / mass).sqrt();
    let (target, rms) = expected_spot();
    eprintln!(
        "center={center} integrated={energy}/{target} offset_px={offset_px} rms={radius}/{rms}"
    );
    assert!((energy / target - 1.).abs() < 0.02);
    assert!(offset_px < 0.25);
    assert!((radius / rms - 1.).abs() < 0.02);
}

#[test]
fn transparent_pane_preserves_moving_spot_energy_position_and_size() {
    let mut scene = setup();
    let mut renderer = Renderer::new(SIDE as u32, SIDE as u32).expect("GPU");
    renderer.set_precomputed_caustics(true);
    let mut direct: Vec<Vec<f64>> = Vec::new();
    let mut previous: Option<Vec<f64>> = None;
    for through_glass in [false, true] {
        if through_glass {
            // The camera is below the sheet. A clear unit-index sheet
            // transfers illumination to photons without bending any rays.
            scene.objects.push(Object {
                mesh: scene.objects[0].mesh.clone(),
                material: 1,
            });
            scene.materials.push(Material {
                ior: 1.,
                ..Material::glass(Vec3::splat(1.), 0.)
            });
            scene.instances.push(Instance {
                object: 1,
                position: v3(0., 1.25, 0.),
                ..Default::default()
            });
        }
        for (frame, x) in [-0.25, 0., 0.25].into_iter().enumerate() {
            scene.extra_lights = vec![GpuLight::spot(
                v3(x as f32, HEIGHT as f32, 0.),
                RADIUS as f32,
                -Vec3::Y,
                OUTER as f32,
                INNER as f32,
                Vec3::splat(RADIANCE as f32),
            )];
            let image = render_light_frame(&mut renderer, &scene, frame, 64);
            check_spot(&image, x);
            if through_glass {
                let reference = &direct[frame];
                let err = image
                    .iter()
                    .zip(reference)
                    .map(|(a, b)| (a - b).powi(2))
                    .sum::<f64>();
                let norm = reference.iter().map(|a| a * a).sum::<f64>();
                eprintln!("relative RMS error {}", (err / norm).sqrt());
                assert!((err / norm).sqrt() < 0.09);
                // The spot moves exactly ten pixels each frame. Compare the
                // overlapping footprints after undoing only that translation.
                if let Some(last) = previous {
                    let shift = (0.25 / PITCH).round() as usize;
                    let residual: f64 = image
                        .chunks_exact(SIDE)
                        .zip(last.chunks_exact(SIDE))
                        .flat_map(|(now, then)| now[shift..].iter().zip(then))
                        .map(|(a, b)| (a - b).powi(2))
                        .sum();
                    let drift = (residual / norm).sqrt();
                    eprintln!("aligned change {drift}");
                    assert!(drift < 0.04);
                }
                previous = Some(image);
            } else {
                direct.push(image);
            }
        }
    }
}

const BALL_RADIUS: f64 = 0.6;
const IOR: f64 = 1.5;
const LENS_HEIGHT: f64 = BALL_RADIUS * IOR / (2. * (IOR - 1.));
const APERTURE: f64 = 0.15;

// Independent geometric-optics control for a ball lens under axial sunlight.
// Integrate concentric annuli of equal projected area. An incoming ray with
// impact parameter b exits at angle delta to the axis and still passes the
// center at perpendicular distance b. Account for Fresnel loss on both faces.
// This leading transmission path omits internal reflections and the finite
// solar disk, so compare integrated flux in a wide aperture, not peak pixels.
fn focused_energy(aperture: f64) -> f64 {
    const COUNT: usize = 16384;
    let mut sum = 0.;
    for i in 0..COUNT {
        let u = ((i as f64 + 0.5) / COUNT as f64).sqrt();
        let incident = u.asin();
        let refracted = (u / IOR).asin();
        let delta = 2. * (incident - refracted);
        let radius = (BALL_RADIUS * u - LENS_HEIGHT * delta.sin()) / delta.cos();
        if delta.cos() <= 0. || radius.abs() > aperture {
            continue;
        }
        let (c, t) = (incident.cos(), refracted.cos());
        let rs = (c - IOR * t) / (c + IOR * t);
        let rp = (IOR * c - t) / (IOR * c + t);
        sum += (1. - 0.5 * (rs * rs + rp * rp)).powi(2);
    }
    ALBEDO * BALL_RADIUS.powi(2) * sum / COUNT as f64
}

const EYE: f64 = 0.25;

fn ball_lens() -> Scene {
    let mut scene = setup();
    // The pinhole is inside the sphere's shadow, below the glass. Every
    // measured pixel sees the diffuse receiver, never the glass or sun.
    scene.camera.position = Vec3::Y * EYE as f32;
    scene.materials.push(Material {
        ior: IOR as f32,
        ..Material::glass(Vec3::splat(1.), 0.)
    });
    scene.objects.push(Object {
        mesh: pm_studio::mesh::sphere(Vec3::ZERO, BALL_RADIUS as f32, 64, 128),
        material: 1,
    });
    scene.instances.push(Instance {
        object: 1,
        position: Vec3::Y * LENS_HEIGHT as f32,
        ..Default::default()
    });
    scene
}

#[test]
fn glass_ball_focus_tracks_the_sun_when_only_the_light_changes() {
    let mut scene = ball_lens();
    let mut renderer = Renderer::new(SIDE as u32, SIDE as u32).expect("GPU");
    renderer.set_precomputed_caustics(true);
    let target = focused_energy(APERTURE);
    let step = EYE * PITCH;
    let sun = 0.00465f32;
    let power = 1. / (std::f32::consts::PI * sun.sin().powi(2));
    for (frame, slope) in [-0.08, 0., 0.08].into_iter().enumerate() {
        scene.extra_lights = vec![GpuLight::sun(
            v3(slope as f32, 1., 0.),
            sun,
            Vec3::splat(power),
        )];
        let image = render_light_frame(&mut renderer, &scene, frame, 16);
        let mut energy = 0.;
        let mut center = (0., 0.);
        let mut core = 0.;
        for (index, value) in image.into_iter().enumerate() {
            let x = ((index % SIDE) as f64 + 0.5) * step - EYE;
            let z = ((index / SIDE) as f64 + 0.5) * step - EYE;
            let radius = (x + LENS_HEIGHT * slope).hypot(z);
            let e = value * step * step;
            if radius < APERTURE {
                energy += e;
            }
            if radius < 0.04 {
                center.0 += x * e;
                center.1 += z * e;
                core += e;
            }
        }
        let offset = (center.0 / core + LENS_HEIGHT * slope).hypot(center.1 / core) / step;
        eprintln!(
            "slope={slope} energy={energy}/{target} core={} offset_px={offset}",
            core / energy
        );
        assert!((energy / target - 1.).abs() < 0.06);
        assert!(core / energy > 0.35);
        assert!(offset < 0.5);
    }
}

fn wide_floor() -> Scene {
    let mut scene = ball_lens();
    for p in &mut scene.objects[0].mesh.positions {
        p.x = p.x.signum() * 8.;
        p.z = p.z.signum() * 8.;
    }
    scene
}

#[test]
fn glass_focus_stays_concentrated_as_it_crosses_a_wide_floor() {
    // Translate the camera and lens together under axial sunlight. The
    // floor bounds stay fixed. The image should not depend on where the
    // focus falls between the centres of the photon cells.
    let mut scene = wide_floor();
    let sun = 0.00465f32;
    let power = 1. / (std::f32::consts::PI * sun.sin().powi(2));
    scene.extra_lights = vec![GpuLight::sun(Vec3::Y, sun, Vec3::splat(power))];
    let mut renderer = Renderer::new(SIDE as u32, SIDE as u32).expect("GPU");
    renderer.set_precomputed_caustics(true);
    let pitch = EYE * PITCH;
    let core = focused_energy(0.04);
    let total = focused_energy(APERTURE);
    for x in [0., 0.009, 0.018, 0.027, 0.036] {
        let shift = v3(x, 0., x * 0.5);
        scene.camera = Camera::lens(Vec3::Y * EYE as f32 + shift, shift, 12., 0.);
        scene.instances[1].position = Vec3::Y * LENS_HEIGHT as f32 + shift;
        let image = render_light_frame(&mut renderer, &scene, 0, 16);
        let (mut inner, mut outer, mut mass, mut dx, mut dz) = (0., 0., 0., 0., 0.);
        for (i, value) in image.into_iter().enumerate() {
            let px = (i % SIDE) as f64 + 0.5 - SIDE as f64 / 2.;
            let pz = (i / SIDE) as f64 + 0.5 - SIDE as f64 / 2.;
            let radius = px.hypot(pz) * pitch;
            let energy = value * pitch.powi(2);
            if radius < APERTURE {
                outer += energy;
            }
            if radius < 0.08 {
                dx += px * energy;
                dz += pz * energy;
                mass += energy;
            }
            if radius < 0.04 {
                inner += energy;
            }
        }
        let offset = dx.hypot(dz) / mass;
        eprintln!("shift {x}, core {inner}/{core}, total {outer}/{total}, offset {offset} px");
        assert!((outer / total - 1.).abs() < 0.03);
        assert!((inner / core - 1.).abs() < 0.10);
        assert!(offset < 0.15);
    }
}

#[test]
fn a_moving_cyan_focus_does_not_shift_an_overlapping_red_one() {
    let mut scene = wide_floor();
    let mut renderer = Renderer::new(SIDE as u32, SIDE as u32).expect("GPU");
    renderer.set_precomputed_caustics(true);
    let sun = 0.00465f32;
    let power = 1. / (std::f32::consts::PI * sun.sin().powi(2));
    for (frame, slope) in [-0.036, 0., 0.036].into_iter().enumerate() {
        scene.extra_lights = vec![
            GpuLight::sun(Vec3::Y, sun, v3(power, 0., 0.)),
            GpuLight::sun(v3(slope, 1., 0.), sun, v3(0., power, power)),
        ];
        trace_light_frame(&mut renderer, &scene, frame, 16);
        let mut red = 0.;
        let mut x = 0.;
        for (i, pixel) in renderer.linear_beauty().chunks_exact(4).enumerate() {
            let px = (i % SIDE) as f64 + 0.5 - SIDE as f64 / 2.;
            let pz = (i / SIDE) as f64 + 0.5 - SIDE as f64 / 2.;
            if px.hypot(pz) * EYE * PITCH < 0.08 {
                red += f64::from(pixel[0]);
                x += px * f64::from(pixel[0]);
            }
        }
        let shift = x / red;
        eprintln!("cyan slope {slope}, red offset {shift} px");
        assert!(shift.abs() < 0.1);
    }
}
