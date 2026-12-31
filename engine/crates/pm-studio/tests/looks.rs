//! Patterns, skies and shading that run as programs at each point seen.
use pm_studio::{
    environment::{EnvironmentMap, Program},
    gpu::Renderer,
    math::{Vec3, v3},
    mesh::Mesh,
    scene::{Camera, GpuLight, Material, Object, Prepared, Scene},
};

const SIZE: usize = 64;

/// A square of two triangles, two across, seen from straight above so that x
/// runs to the right over the whole picture.
fn square(environment: Vec3) -> Scene {
    let mesh = Mesh {
        positions: vec![v3(-1., 0., -1.), v3(1., 0., -1.), v3(1., 0., 1.), v3(-1., 0., 1.)],
        normals: vec![Vec3::Y; 4],
        uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
        indices: vec![[0, 2, 1], [0, 3, 2]],
        ..Default::default()
    };
    let mut scene = Scene {
        meters_per_unit: 1.,
        world: Default::default(),
        objects: vec![Object { mesh, material: 0 }],
        materials: vec![Material::dielectric(Vec3::splat(0.5), 1.)],
        camera: Camera::lens(v3(0., 3., 0.001), Vec3::ZERO, 100., 0.),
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
    scene.world.hdri = Some(EnvironmentMap { width: 8, height: 4, pixels: vec![environment; 32], ..Default::default() });
    scene
}
/// The square's corners as the program is to see them, and which it runs.
fn wear(prepared: &mut Prepared, paint: u32, shade: u32) {
    let up = 2048. + 4096. * 4095.;
    for (t, p) in prepared.tris.iter_mut().zip(prepared.positions.chunks_exact(3)) {
        let corner = |k: usize| [p[k][0], p[k][1], p[k][2], up];
        [t.uv01_secondary, t.uv2_secondary, t.tangent_secondary] = [corner(0), corner(1), corner(2)];
    }
    prepared.materials[0].imported[1] = [paint as f32, shade as f32, 0., 0.];
}
fn picture(r: &mut Renderer, scene: &Scene, prepared: &Prepared) -> Vec<[f32; 3]> {
    r.set_scene(scene, prepared);
    r.caustics = false;
    r.trace(64, 3, true, 1_000_000);
    r.linear_beauty().chunks_exact(4).map(|p| [p[0], p[1], p[2]]).collect()
}
const C: u32 = 32;
fn op(op: u32, to: u32, a: u32, b: u32, c: u32) -> [u32; 2] {
    [op | to << 8, a | b << 8 | c << 16]
}

#[test]
fn a_pattern_is_as_sharp_as_the_picture_not_the_mesh() {
    let mut scene = square(Vec3::splat(1.));
    // Eight bands across two triangles: fract(x * 4) < 0.5 ? white : dark.
    let program = Program {
        code: vec![op(0, 0, 0, 0, 0), op(5, 1, 0, C, 0), op(21, 1, 1, 0, 0), op(12, 1, 1, C + 1, 0), op(15, 2, 1, C + 2, C + 3)],
        constants: vec![4., 0.5, 1., 0.2],
        outputs: [Some(2), Some(2), Some(2), None, None, None, None, None, None, None, None, None],
        glow_scales: false,
    };
    let at = scene.world.add_program(&program);
    let mut prepared = scene.prepare();
    wear(&mut prepared, at, 0);
    let mut r = Renderer::new(SIZE as u32, SIZE as u32).expect("GPU");
    let seen = picture(&mut r, &scene, &prepared);
    let row: Vec<f32> = (0..SIZE).map(|x| (28..36).map(|y| seen[y * SIZE + x][1]).sum::<f32>() / 8.).collect();
    let (dark, light) = row.iter().fold((f32::MAX, 0f32), |(a, b), v| (a.min(*v), b.max(*v)));
    assert!(light > 0.75 && dark < 0.2, "bands from {dark} to {light}");
    let between = row.iter().filter(|v| **v > dark + 0.2 * (light - dark) && **v < dark + 0.8 * (light - dark)).count();
    let turns = row.windows(2).filter(|w| (w[0] > 0.5) != (w[1] > 0.5)).count();
    assert!(turns >= 4 && between <= turns, "{turns} edges, {between} soft pixels: {row:?}");
}

#[test]
fn a_painted_sky_is_seen_exactly_and_lights_as_its_picture() {
    let mut scene = square(Vec3::splat(0.5));
    scene.camera = Camera::lens(v3(0., 3., 0.), v3(0.001, 9., 0.), 40., 0.);
    // Two halves that meet at x = 0: a picture eight across cannot hold that.
    let program = Program {
        code: vec![op(0, 0, 0, 0, 0), op(12, 1, C, 0, 0)],
        constants: vec![0.],
        outputs: [Some(1), Some(1), Some(1), None, None, None, None, None, None, None, None, None],
        glow_scales: false,
    };
    let at = scene.world.add_program(&program);
    scene.world.hdri.as_mut().unwrap().program = at;
    let mut r = Renderer::new(SIZE as u32, SIZE as u32).expect("GPU");
    let prepared = scene.prepare();
    let seen = picture(&mut r, &scene, &prepared);
    let lit = seen.iter().filter(|p| p[0] > 0.98).count();
    let dark = seen.iter().filter(|p| p[0] < 0.02).count();
    assert!(lit.abs_diff(SIZE * SIZE / 2) < 3 * SIZE && lit + dark > SIZE * (SIZE - 3), "{lit} lit, {dark} dark");
    // A surface under it takes the light of the picture, a level grey.
    scene.camera = square(Vec3::ZERO).camera;
    scene.materials[0] = Material::metal(Vec3::splat(1.), 0.9);
    let ground = picture(&mut r, &scene, &scene.prepare());
    let middle = ground[(SIZE / 2) * SIZE + SIZE / 2][0];
    assert!((middle - 0.5).abs() < 0.06, "{middle}");
}

#[test]
fn shading_sees_the_light_and_shows_the_colour_it_asks_for() {
    let mut scene = square(Vec3::ZERO);
    // A lamp above the right half only, and s.light > 0.5 ? half grey : black.
    scene.extra_lights = vec![GpuLight::sun(Vec3::Y, 0.01, Vec3::splat(4000.))];
    let program = Program {
        code: vec![op(0, 0, 21, 0, 0), op(12, 1, C, 0, 0), op(5, 1, 1, C, 0)],
        constants: vec![0.5],
        outputs: [Some(1), Some(1), Some(1), None, None, None, None, None, None, None, None, None],
        glow_scales: false,
    };
    let at = scene.world.add_program(&program);
    // Something that covers the left half from the lamp, out of the picture.
    let roof = [v3(-9., 20., -9.), v3(0., 20., -9.), v3(0., 20., 9.), v3(-9., 20., 9.)];
    scene.objects.push(Object {
        mesh: Mesh { positions: roof.to_vec(), normals: vec![Vec3::Y; 4], uvs: vec![[0.; 2]; 4], indices: vec![[0, 2, 1], [0, 3, 2]], ..Default::default() },
        material: 1,
    });
    scene.materials.push(Material::dielectric(Vec3::splat(0.5), 1.));
    let mut prepared = scene.prepare();
    wear(&mut prepared, 0, at);
    let mut r = Renderer::new(SIZE as u32, SIZE as u32).expect("GPU");
    let seen = picture(&mut r, &scene, &prepared);
    let at = |x: usize| seen[(SIZE / 2) * SIZE + x][1];
    // The display curve's own inverse of half grey, up to a clean edge.
    assert!((at(SIZE / 2 + 2) - 0.254).abs() < 0.01, "{}", at(SIZE / 2 + 2));
    assert!(at(SIZE / 2 - 3) < 1e-4, "{}", at(SIZE / 2 - 3));
    // A strong colour is not whitened: 1, 0.35, 0.24 on screen, a little dimmer.
    let mut scene = square(Vec3::ZERO);
    let red = Program { code: vec![], constants: vec![1., 0.35, 0.24], outputs: std::array::from_fn(|k| (k < 3).then_some(C as u8 + k as u8)), glow_scales: false };
    let at = scene.world.add_program(&red);
    let mut prepared = scene.prepare();
    wear(&mut prepared, 0, at);
    picture(&mut r, &scene, &prepared);
    let (shown, _) = r.finish(0);
    let shown = &shown[((SIZE / 2) * SIZE + SIZE / 2) * 4..][..3];
    assert!([247, 86, 59].iter().zip(shown).all(|(a, b)| b.abs_diff(*a) < 5), "{shown:?}");
}

/// The denoiser is given black where a surface draws its own colour. What
/// it makes of that must not dim the sky uncovered when the surface moves on.
#[cfg(all(feature = "oidn", target_os = "macos"))]
#[test]
fn sky_beside_a_surface_with_its_own_colour_stays_level() {
    const W: usize = 480;
    const H: usize = 270;
    let mut scene = square(Vec3::splat(0.8));
    // Askew, so that its edges cross the filter's tiles at every height.
    for p in &mut scene.objects[0].mesh.positions { *p = v3(p.x * 0.9 - p.z * 0.4, 0., p.x * 0.4 + p.z * 0.9); }
    let red = Program { code: vec![], constants: vec![0.6, 0.2, 0.1], outputs: std::array::from_fn(|k| (k < 3).then_some(C as u8 + k as u8)), glow_scales: false };
    let at = scene.world.add_program(&red);
    let mut prepared = scene.prepare();
    wear(&mut prepared, 0, at);
    let mut r = Renderer::new(W as u32, H as u32).expect("GPU");
    if !r.has_hardware_rt() || !r.has_zero_copy_oidn() { return; }
    r.export_temporal = true;
    r.set_scene(&scene, &prepared);
    let mut far = vec![];
    for frame in 0..32 {
        // It slides along, and the last two frames of eight are another shot.
        let shot = frame % 8;
        let aside = shot as f32 * 0.3 - if shot > 5 { 2.4 } else { 0. };
        scene.camera = Camera::lens(v3(aside, 3., 0.001), v3(aside, 0., 0.), 25., 0.);
        r.set_camera(&scene);
        r.set_time_seed(frame);
        let (seen, _) = r.render_instant_cycles(8, 3, pm_studio::oidn::Quality::High).unwrap();
        let coloured = |x: usize, y: usize| seen[(y * W + x) * 4].abs_diff(seen[(y * W + x) * 4 + 2]) > 5;
        // Every pixel more than two from the square.
        let sky: Vec<u8> = (2..H - 2)
            .flat_map(|y| (2..W - 2).map(move |x| (x, y)))
            .filter(|(x, y)| !(0..25).any(|k| coloured(x + k % 5 - 2, y + k / 5 - 2)))
            .map(|(x, y)| seen[(y * W + x) * 4 + 1])
            .collect();
        assert!(sky.len() > W * H / 4 && sky.len() < W * H * 9 / 10, "{} of sky", sky.len());
        let level = f32::from(sky[0]);
        far.push(sky.iter().map(|v| (f32::from(*v) - level).abs()).fold(0., f32::max));
        println!("frame {frame}: sky of {level} is off by {}", far[far.len() - 1]);
    }
    // A little light bleeds over the edge itself, more in some frames than in
    // others with the few rays there.
    let (most, mean) = (far.iter().copied().fold(0., f32::max), far.iter().sum::<f32>() / far.len() as f32);
    println!("off by {most} at most, {mean:.2} on average");
    assert!(most <= 13. && mean <= 6.5, "the sky is off by {most} at most, {mean:.2} on average");
}
