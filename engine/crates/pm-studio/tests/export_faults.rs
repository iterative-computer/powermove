//! Looks for faults in exported video frames the way an eye would, without
//! knowing their cause: each small scene is drawn as an export draws it and
//! again with many times the rays, and the first must not differ in ways that
//! more rays would take away. Every number is in levels of 255.
#![cfg(all(feature = "oidn", target_os = "macos"))]

use pm_studio::{
    environment::{EnvironmentMap, World},
    gpu::{AdaptiveConfig, Renderer},
    math::{Vec3, v3},
    mesh::{Mesh, sphere},
    oidn::Quality,
    scene::{Camera, Material, Object, Scene, Softbox},
};

const W: usize = 480;
const H: usize = 270;
/// What a video frame gets: FinalQuality::video_scale() in pm-studio3d-engine.
const EXPORT: u32 = 8;
const MANY: u32 = 64;

type Picture = Vec<[f32; 3]>;

struct Faults {
    /// How much lighter or darker the frame is, and its worst 30 x 30 tile.
    drift: f32,
    tile: f32,
    /// Its worst tile against the same scene as a still draws it.
    route: f32,
    /// Pixels that stand out from those around them where none should.
    strays: usize,
    /// How far a still scene wanders from one frame to the next, on average.
    flicker: f32,
}

fn render(r: &mut Renderer, rays: u32, seed: u32) -> Picture {
    r.set_time_seed(seed);
    let (pixels, _) = r.render_instant_cycles(rays, 8, Quality::Balanced).unwrap();
    pixels.chunks_exact(4).map(|p| [0, 1, 2].map(|c| f32::from(p[c]))).collect()
}

/// The same frame from many plain rays, without any filter.
fn slow(r: &mut Renderer) -> Picture {
    r.trace(1024, 8, true, 64);
    r.finish(0).0.chunks_exact(4).map(|p| [0, 1, 2].map(|c| f32::from(p[c]))).collect()
}

/// The same frame by the other route, which stills and the finest exports take.
fn still(r: &mut Renderer) -> Picture {
    let rays = AdaptiveConfig { min_samples: 128, max_samples: 512, relative_error: 0.02, absolute_error: 0.002, ..Default::default() };
    let (texture, _) = r.render_instant_cycles_adaptive_texture_interruptible(1, 8, Quality::High, false, rays, None).unwrap();
    let row = (W * 4).next_multiple_of(256);
    let buffer = r.device().create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (row * H) as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = r.device().create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row as u32), rows_per_image: Some(H as u32) },
        },
        texture.size(),
    );
    r.queue().submit([enc.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    r.device().poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes = buffer.slice(..).get_mapped_range().expect("mapped").to_vec();
    bytes.chunks_exact(row).flat_map(|line| line[..W * 4].chunks_exact(4)).map(|p| [0, 1, 2].map(|c| f32::from(p[c]))).collect()
}

fn mean(p: [f32; 3]) -> f32 { (p[0] + p[1] + p[2]) / 3. }

/// How far a pixel's furthest channel is from the median around it.
fn stands_out(p: &Picture, x: usize, y: usize) -> f32 {
    (0..3).map(|c| {
        let mut near = [0.; 9];
        for (i, v) in near.iter_mut().enumerate() { *v = p[(y + i / 3 - 1) * W + x + i % 3 - 1][c]; }
        let own = near[4];
        near.sort_by(f32::total_cmp);
        (own - near[4]).abs()
    }).fold(0., f32::max)
}

/// PM_FAULTS_OUT=<dir> keeps the pictures, to see what a number is about.
fn keep(name: &str, p: &Picture) {
    let Some(dir) = std::env::var_os("PM_FAULTS_OUT") else { return };
    let mut file = format!("P6 {W} {H} 255\n").into_bytes();
    file.extend(p.iter().flatten().map(|v| *v as u8));
    std::fs::write(std::path::Path::new(&dir).join(format!("{name}.ppm")), file).unwrap();
}

/// Nothing where exports cannot take the route these checks are about.
fn renderer() -> Option<Renderer> {
    let mut r = Renderer::new(W as u32, H as u32).expect("GPU");
    (r.has_hardware_rt() && r.has_zero_copy_oidn()).then_some(r)
}

/// How much lighter or darker `a` is than `b` where they differ most, over 30 x 30 tiles.
fn worst_tile(a: &Picture, b: &Picture) -> f32 {
    let mut worst = 0f32;
    for ty in 0..H / 30 {
        for tx in 0..W / 30 {
            let off = (0..900).map(|k| (ty * 30 + k / 30) * W + tx * 30 + k % 30).map(|i| mean(a[i]) - mean(b[i])).sum::<f32>() / 900.;
            if off.abs() > worst.abs() { worst = off; }
        }
    }
    worst
}

fn faults(name: &str, scene: &Scene) -> Option<(Faults, Picture)> {
    let mut r = renderer()?;
    r.set_scene(scene, &scene.prepare());
    let shots = [1, 2, 3, 4].map(|seed| render(&mut r, EXPORT, seed));
    let clean = render(&mut r, MANY, 9);
    for (i, shot) in shots.iter().enumerate() { keep(&format!("{name} {i}"), shot); }
    keep(&format!("{name} clean"), &clean);
    let average: Picture = (0..W * H)
        .map(|i| [0, 1, 2].map(|c| shots.iter().map(|s| s[i][c]).sum::<f32>() / shots.len() as f32))
        .collect();
    let drift = average.iter().zip(&clean).map(|(a, b)| mean(*a) - mean(*b)).sum::<f32>() / (W * H) as f32;
    let tile = worst_tile(&average, &clean);
    let still = still(&mut r);
    keep(&format!("{name} still"), &still);
    let route = worst_tile(&clean, &still);
    let mut strays = 0;
    for shot in &shots {
        for y in 1..H - 1 {
            for x in 1..W - 1 {
                if stands_out(shot, x, y) > 24. && stands_out(&clean, x, y) < 8. { strays += 1; }
            }
        }
    }
    let flicker = (0..W * H)
        .map(|i| (shots.iter().map(|s| (mean(s[i]) - mean(average[i])).powi(2)).sum::<f32>() / 3.).sqrt())
        .sum::<f32>() / (W * H) as f32;
    Some((Faults { drift, tile, route, strays, flicker }, average))
}

/// Gives back the average of the export's frames.
fn check(name: &str, scene: Scene, most: Faults) -> Option<Picture> {
    let (f, shown) = faults(name, &scene)?;
    println!("{name:16} drift {:+.2}  tile {:+.2}  route {:+.2}  strays {}  flicker {:.2}", f.drift, f.tile, f.route, f.strays, f.flicker);
    assert!(f.drift.abs() <= most.drift, "{name}: the frame is off by {:.2} levels", f.drift);
    assert!(f.tile.abs() <= most.tile, "{name}: part of the frame is off by {:.2} levels", f.tile);
    assert!(f.route.abs() <= most.route, "{name}: video and stills differ by {:.2} levels", f.route);
    assert!(f.strays <= most.strays, "{name}: {} stray pixels", f.strays);
    assert!(f.flicker <= most.flicker, "{name}: a still scene flickers by {:.2} levels", f.flicker);
    Some(shown)
}

/// A white studio with a soft key light and a dim room, 10 units across.
fn studio(objects: Vec<(Mesh, Material)>) -> Scene {
    let (meshes, materials): (Vec<_>, Vec<_>) = objects.into_iter().unzip();
    Scene {
        meters_per_unit: 0.1,
        world: World::default(),
        objects: meshes.into_iter().enumerate().map(|(material, mesh)| Object { mesh, material }).collect(),
        materials,
        camera: Camera::lens(v3(0., 4., 14.), v3(0., 1.4, 0.), 50., 8.),
        lights: vec![Softbox::aimed(v3(0., 1., 0.), 40., 50., 9., 4., 4., Vec3::splat(9.))],
        extra_lights: vec![],
        backdrop: Vec3::splat(0.96),
        environment: (Vec3::splat(0.6), Vec3::splat(0.4)),
        exposure: 1.,
        shadow_catcher: true,
        layers: None,
        instances: vec![],
        scatters: vec![],
        terrains: vec![],
        displacements: vec![],
    }
}

fn ball(x: f32, z: f32, radius: f32) -> Mesh { sphere(v3(x, radius, z), radius, 48, 96) }

fn sheet(low: Vec3, high: Vec3) -> Mesh {
    Mesh {
        positions: vec![low, v3(high.x, low.y, low.z), high, v3(low.x, high.y, low.z)],
        normals: vec![v3(0., 0., 1.); 4],
        uvs: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
        indices: vec![[0, 1, 2], [0, 2, 3]],
        ..Default::default()
    }
}

/// Upright round rods with smooth shading over flat sides.
fn rods(at: impl Iterator<Item = Vec3>, radius: f32, sides: u32) -> Mesh {
    let mut all = Mesh::default();
    for at in at {
        let base = all.positions.len() as u32;
        for i in 0..=sides {
            let (s, c) = (i as f32 / sides as f32 * std::f32::consts::TAU).sin_cos();
            for y in [0., 3.] {
                all.positions.push(at + v3(radius * c, y, radius * s));
                all.normals.push(v3(c, 0., s));
                all.uvs.push([i as f32 / sides as f32, y / 3.]);
            }
            if i < sides {
                let k = base + 2 * i;
                all.indices.extend([[k, k + 1, k + 3], [k, k + 3, k + 2]]);
            }
        }
    }
    all
}

fn glow(light: f32) -> Material {
    Material { emission: Vec3::splat(light), specular: 0., ..Material::dielectric(Vec3::ZERO, 0.7) }
}

fn chrome() -> Material { Material::metal(Vec3::splat(0.95), 0.03) }

fn glass() -> Material { Material::glass(Vec3::splat(1.), 0.) }

#[test]
fn chrome_and_glass_on_a_white_floor() {
    let scene = studio(vec![
        (ball(-1.6, 0., 1.5), chrome()),
        (ball(1.7, 0.6, 1.1), glass()),
        (sheet(v3(-4., 0., -2.), v3(4., 2.6, -2.)), Material::dielectric(v3(0.6, 0.03, 0.05), 0.4)),
    ]);
    let Some(shown) = check("chrome and glass", scene, Faults { drift: 0.3, tile: 1.5, route: 2., strays: 25, flicker: 0.8 }) else { return };
    // Shadows were once too light at any number of rays, because the floor's
    // curve bent each noisy share of the light before they were averaged. This
    // is the level of the averaged share; the fault made it 4 lighter. The red
    // wall lights this shadow as a grey one of its mean colour does (228.4): the
    // shadow is grey, and all colours count alike in it, as in Cycles.
    let level = (174..182).flat_map(|y| (360..380).map(move |x| y * W + x)).map(|i| mean(shown[i])).sum::<f32>() / 160.;
    println!("floor in the shadow: {level:.1}");
    assert!((level - 228.4).abs() < 2., "the shadow is at {level:.1}, not 228.4");
}

#[test]
fn a_blurred_ball_over_its_shadow() {
    let mut scene = studio(vec![(ball(-1.2, 3., 1.2), Material::dielectric(v3(0.7, 0.1, 0.05), 0.4)), (ball(1.8, -3., 1.4), glass())]);
    scene.camera = Camera { focus: Some(v3(1.8, 1.4, -3.)), ..Camera::lens(v3(0., 4., 14.), v3(0., 1.4, 0.), 50., 0.25) };
    // The light the glass ball gathers onto the red one needs more rays than an
    // export has, so one tile is darker than it should be.
    check("blurred ball", scene, Faults { drift: 0.3, tile: 4.5, route: 4., strays: 10, flicker: 0.8 });
}

#[test]
fn glowing_bars_out_of_focus() {
    let mut scene = studio(vec![
        (sheet(v3(-3., 0.6, -3.), v3(-0.2, 0.9, -3.)), glow(1.2)),
        (sheet(v3(-3., 1.8, 0.), v3(3., 1.9, 0.)), glow(0.8)),
        (ball(1.7, 0.6, 1.1), glass()),
    ]);
    scene.backdrop = Vec3::splat(0.05);
    scene.camera = Camera { focus: Some(v3(0., 1.4, 1.)), ..Camera::lens(v3(0., 4., 14.), v3(0., 1.4, 0.), 50., 0.4) };
    check("glowing bars", scene, Faults { drift: 0.3, tile: 1.5, route: 2., strays: 25, flicker: 0.4 });
}

#[test]
fn thin_rods() {
    // Thin enough for their sides to share pixels.
    let at = (0..60u32).map(|i| v3(-3. + 0.1 * i as f32, 0., 0.35 * ((i * 7) % 5) as f32));
    let scene = studio(vec![(rods(at, 0.045, 16), Material::dielectric(v3(0.55, 0.25, 0.12), 0.3)), (ball(3.8, 0., 0.8), glass())]);
    check("thin rods", scene, Faults { drift: 0.3, tile: 2., route: 3., strays: 100, flicker: 1. });
}

#[test]
fn a_lens_leaves_the_light_alone() {
    // Blur has nothing to blur on an even matte wall, so opening the lens must
    // not change how light it is. A dim room with a few small bright windows
    // makes single rays differ widely, which must not steer how many are drawn.
    let shade = |f_stop: f32| {
        let wall = Mesh { positions: vec![v3(-90., -90., 0.), v3(90., -90., 0.), v3(90., 90., 0.), v3(-90., 90., 0.)], normals: vec![v3(0., 0., 1.); 4], uvs: vec![[0.; 2]; 4], indices: vec![[0, 1, 2], [0, 2, 3]], ..Default::default() };
        let mut scene = studio(vec![(wall, Material::dielectric(v3(0.6, 0.6, 0.6), 1.))]);
        let (width, height) = (64u32, 32u32);
        let pixels = (0..width * height)
            .map(|i| Vec3::splat(if i / width % 8 == 5 && i % width % 9 == 4 { 60. } else { 0.25 })).collect();
        scene.world = World { hdri: Some(EnvironmentMap { width, height, pixels, shared_pixels: None, program: 0, rotation: 0., intensity: 0.5, visible: false }), ..World::default() };
        scene.lights.clear();
        scene.shadow_catcher = false;
        scene.camera.f_stop = f_stop;
        let mut r = renderer()?;
        r.set_scene(&scene, &scene.prepare());
        let shots = [1, 2, 3].map(|seed| render(&mut r, EXPORT, seed));
        keep(&format!("wall at f {f_stop}"), &shots[0]);
        Some(shots.iter().flatten().map(|p| mean(*p)).sum::<f32>() / (3 * W * H) as f32)
    };
    let (Some(pinhole), Some(open)) = (shade(0.), shade(4.)) else { return };
    println!("wall: {pinhole:.2} through a pinhole, {open:.2} through a lens");
    assert!(pinhole > 60. && pinhole < 220., "the wall should be mid grey: {pinhole:.2}");
    assert!((open - pinhole).abs() < 0.6, "the lens changes the light: {open:.2}, not {pinhole:.2}");
}

#[test]
fn strands_catch_light_from_behind() {
    // Cloth and hair are drawn with few sides. Light that grazes past them must
    // reach the rim, as it does in Cycles, rather than stop at the flat side it
    // falls behind. Starting from the round surface errs on the bright side with
    // very few sides, and must settle on a truly round strand with more.
    let rim = |sides: u32| {
        let at = [-2.4, -0.8, 0.8, 2.4].into_iter().map(|x| v3(x, 0., 0.));
        let cloth = Material { sheen: 0.8, ..Material::dielectric(v3(0.3, 0.12, 0.07), 0.45) };
        let mut scene = studio(vec![(rods(at, 0.45, sides), cloth)]);
        scene.lights = vec![Softbox::aimed(v3(0., 1.4, 0.), 180., 25., 9., 4., 4., Vec3::splat(20.))];
        scene.shadow_catcher = false;
        scene.environment = (Vec3::ZERO, Vec3::ZERO);
        scene.backdrop = Vec3::ZERO;
        let mut r = renderer()?;
        r.set_scene(&scene, &scene.prepare());
        let shown = render(&mut r, EXPORT, 1);
        keep(&format!("strands of {sides} sides"), &shown);
        Some((90..170).flat_map(|y| (0..W).map(move |x| y * W + x)).map(|i| mean(shown[i])).sum::<f32>() / (80 * W) as f32)
    };
    let (Some(few), Some(more), Some(round)) = (rim(8), rim(24), rim(96)) else { return };
    println!("rims: {few:.2} with 8 sides, {more:.2} with 24, {round:.2} when round");
    assert!(few > 0.9 * round, "8 sides lose the light: {few:.2}, not {round:.2}");
    assert!((more / round - 1.).abs() < 0.15, "24 sides give {more:.2}, a round strand {round:.2}");
}

/// A tuft of tapered, leaning hairs.
fn tuft(x: f32) -> Mesh {
    let mut all = Mesh::default();
    for i in 0..160 {
        let (row, column) = ((i / 16) as f32, (i % 16) as f32);
        let root = v3(x + column * 0.16 + (row * 2.4).sin() * 0.07, 0., row * 0.12 - 0.6);
        let lean = v3((i as f32 * 1.7).sin() * 0.5, 0., (i as f32 * 2.3).cos() * 0.3);
        let points: Vec<_> = (0..9).map(|k| k as f32 / 8.).map(|t| (root + Vec3::Y * (3. * t) + lean * (t * t), 0.045 - 0.03 * t)).collect();
        all.add_strand(&points, 8).unwrap();
    }
    all
}

#[test]
fn hair_lit_from_both_sides() {
    let mut scene = studio(vec![
        (tuft(-3.2), Material::hair(v3(0.4, 0.22, 0.1), 0.3)),
        (tuft(0.8), Material::hair(v3(0.08, 0.05, 0.03), 0.3)),
    ]);
    // The lamp behind shines through the hairs, not only off them.
    scene.lights.push(Softbox::aimed(v3(0., 1., 0.), 200., 30., 9., 3., 3., Vec3::splat(9.)));
    // Light goes on from hair to hair for longer than a still follows it, which
    // leaves the light tuft's foot a little darker there than in video.
    check("hair", scene, Faults { drift: 0.3, tile: 2., route: 7., strays: 250, flicker: 1.2 });
}

/// A ball on the floor, 59 pixels in radius around (240, 131).
fn standing(material: Material) -> Scene { studio(vec![(ball(0., 0., 1.5), material)]) }

#[test]
fn wax_has_an_even_outline() {
    // Light that wanders inside wax comes out as noise. Nothing cleaned the
    // pixels of the outline, and the light filter left scratches beside them.
    let wax = Material { subsurface: 0.26, ..Material::dielectric(v3(0.89, 0.69, 0.48), 0.45) };
    let scene = standing(wax);
    let Some(mut r) = renderer() else { return };
    r.set_scene(&scene, &scene.prepare());
    r.export_temporal = true;
    let clean = render(&mut r, MANY, 9);
    keep("wax clean", &clean);
    let (mut uneven, mut count) = (0., 0);
    for seed in 1..=4 {
        r.reset_export_temporal();
        let shot = render(&mut r, 4, seed);
        keep(&format!("wax {seed}"), &shot);
        for y in 1..H - 1 {
            for x in 1..W - 1 {
                if !(50. ..61.).contains(&(x as f32 - 239.5).hypot(y as f32 - 131.)) { continue; }
                uneven += (stands_out(&shot, x, y) - stands_out(&clean, x, y)).max(0.);
                count += 1;
            }
        }
    }
    let uneven = uneven / count as f32;
    println!("wax: its edge is {uneven:.2} levels uneven");
    assert!(uneven < 1., "the edge of wax is {uneven:.2} levels uneven");
}

#[test]
fn a_shadow_in_haze_is_as_smooth_as_without() {
    // Haze covers a little of every pixel. The floor behind it counted as an
    // outline for that, and its shade was what the few rays of each pixel saw.
    let mut scene = standing(Material::dielectric(v3(0.6, 0.6, 0.6), 0.6));
    scene.world.atmosphere.density = 0.02;
    scene.world.atmosphere.color = Vec3::splat(0.9);
    scene.world.atmosphere.anisotropy = 0.3;
    scene.world.atmosphere.distance = 40.;
    let Some(mut r) = renderer() else { return };
    r.set_scene(&scene, &scene.prepare());
    let clean = render(&mut r, MANY, 9);
    keep("haze clean", &clean);
    let shot = render(&mut r, 4, 1);
    keep("haze", &shot);
    let floor = |x: usize, y: usize| (x as f32 - 239.5).hypot(y as f32 - 131.) > 66.;
    let (mut grain, mut count) = (0., 0);
    for y in 100..H - 1 {
        for x in (1..W - 1).filter(|&x| floor(x, y)) {
            grain += stands_out(&shot, x, y);
            count += 1;
        }
    }
    let (grain, tile) = (grain / count as f32, worst_tile(&shot, &clean));
    println!("haze: grain of {grain:.2} levels on the floor, worst tile {tile:+.2}");
    assert!(grain < 0.5, "the floor behind haze has {grain:.2} levels of grain");
    assert!(tile.abs() < 2., "a frame in haze is {tile:+.2} levels off somewhere");
}

#[test]
fn a_shadow_is_dark_right_where_a_ball_stands() {
    // The floor's light is worked out from a few rays at each of its points. The
    // dark patch around the place a ball stands on was cleaned away with their noise.
    // A plain ball alone takes a quicker way, which stores nothing.
    let scene = standing(Material { sheen: 0.5, ..Material::dielectric(v3(0.6, 0.6, 0.6), 0.6) });
    let Some(mut r) = renderer() else { return };
    r.set_precomputed_caustics(true);
    r.set_scene(&scene, &scene.prepare());
    r.store_floor_light = false;
    let traced = render(&mut r, MANY, 9);
    r.store_floor_light = true;
    let shown = render(&mut r, 4, 1);
    keep("contact traced", &traced);
    keep("contact", &shown);
    r.store_floor_light = false;
    assert!(render(&mut r, 4, 1) != shown, "the floor's light was not stored");
    let mut worst = 0f32;
    // Tiles of the floor around the ball and in its shadow.
    for (x0, y0) in (0..20).flat_map(|i| (0..6).map(move |j| (140 + 10 * i, 155 + 10 * j))) {
        let floor: Vec<f32> = (0..100).map(|k| (x0 + k % 10, y0 + k / 10))
            .filter(|&(x, y)| (x as f32 - 239.5).hypot(y as f32 - 131.) > 62.)
            .map(|(x, y)| mean(shown[y * W + x]) - mean(traced[y * W + x])).collect();
        let off = floor.iter().sum::<f32>() / floor.len().max(1) as f32;
        if floor.len() > 20 && off.abs() > worst.abs() { worst = off; }
    }
    println!("contact: the shadow is off by {worst:+.2} levels where a ball stands");
    assert!(worst.abs() < 2., "the shadow is {worst:+.2} levels off where a ball stands");
}

#[test]
fn a_ball_keeps_the_light_of_a_stored_floor() {
    // Rays that share their light with others did not say that they had met the
    // stored floor, so the next ones shared nothing: 25 levels of the shaded side.
    let scene = standing(Material { sheen: 0.5, ..Material::dielectric(v3(0.6, 0.6, 0.6), 0.6) });
    let shaded = [false, true].map(|store| {
        let mut r = renderer()?;
        r.set_precomputed_caustics(true);
        r.set_scene(&scene, &scene.prepare());
        r.resampled_gi = true;
        r.store_floor_light = store;
        let shot = render(&mut r, MANY, 1);
        keep(&format!("shaded {store}"), &shot);
        Some((140..185).flat_map(|y| (210..270).map(move |x| y * W + x)).map(|i| mean(shot[i])).sum::<f32>() / (45. * 60.))
    });
    let [Some(traced), Some(stored)] = shaded else { return };
    println!("shaded side: {stored:.1} over a stored floor, {traced:.1} when traced");
    assert!((stored - traced).abs() < 3., "the shaded side of a ball is {stored:.1}, {traced:.1} when traced");
}

#[test]
fn colour_splitting_droplets() {
    let mut wet = Material { dispersion: 1., ..glass() };
    wet.droplets = 0.8;
    let scene = studio(vec![(ball(-1.2, 0., 1.6), wet), (ball(2., 0., 1.2), Material { droplets: 0.8, ..chrome() })]);
    // Each ray carries one colour through the drops, which leaves specks.
    check("droplets", scene, Faults { drift: 0.3, tile: 2., route: 3., strays: 700, flicker: 1. });
}

#[test]
fn stored_floor_light_is_the_same_light() {
    let red = || (sheet(v3(-4., 0., -2.), v3(4., 2.6, -2.)), Material::dielectric(v3(0.6, 0.03, 0.05), 0.4));
    let matte = studio(vec![(ball(-1.6, 0., 1.5), Material { sheen: 0.5, ..Material::dielectric(Vec3::splat(0.5), 0.6) }), red()]);
    // The floor must neither lose nor count twice the light that these gather.
    let shiny = studio(vec![(ball(-1.6, 0., 1.5), chrome()), (ball(1.7, 0.6, 1.1), glass()), red()]);
    let split = studio(vec![(ball(-1.2, 0., 1.6), Material { dispersion: 1., ..glass() }), (ball(2., 0., 1.2), chrome())]);
    for (name, scene) in [("matte", matte), ("shiny", shiny), ("splitting", split)] {
        let Some(mut r) = renderer() else { return };
        r.set_precomputed_caustics(true);
        r.set_scene(&scene, &scene.prepare());
        r.store_floor_light = false;
        let traced = render(&mut r, MANY, 9);
        let loose = [1, 2].map(|seed| render(&mut r, EXPORT, seed));
        r.store_floor_light = true;
        let stored = render(&mut r, MANY, 9);
        let held = [1, 2].map(|seed| render(&mut r, EXPORT, seed));
        keep(&format!("floor {name} traced"), &traced);
        keep(&format!("floor {name} stored"), &stored);
        keep(&format!("floor {name} one"), &held[0]);
        keep(&format!("floor {name} loose"), &loose[0]);
        assert!(stored != traced, "{name}: the floor's light was not stored");
        let drift = stored.iter().zip(&traced).map(|(a, b)| mean(*a) - mean(*b)).sum::<f32>() / (W * H) as f32;
        let tile = worst_tile(&stored, &traced);
        let strays = |shots: &[Picture; 2]| {
            (1..H - 1).flat_map(|y| (1..W - 1).map(move |x| (x, y)))
                .filter(|&(x, y)| stands_out(&traced, x, y) < 8.)
                .map(|(x, y)| shots.iter().filter(|s| stands_out(s, x, y) > 24.).count()).sum::<usize>()
        };
        let (few, many) = (strays(&held), strays(&loose));
        // The strip in front of the objects is all floor.
        let wander = |[a, b]: &[Picture; 2]| (W * 210..W * H).map(|i| (mean(a[i]) - mean(b[i])).abs()).sum::<f32>() / (W * (H - 210)) as f32;
        let (held, loose) = (wander(&held), wander(&loose));
        println!("stored floor, {name}: drift {drift:+.2}  tile {tile:+.2}  strays {few}, traced {many}  wanders {held:.2}, traced {loose:.2}");
        assert!(drift.abs() < 0.3, "{name}: the stored floor is off by {drift:.2} levels");
        assert!(tile.abs() < 2.5, "{name}: part of the stored floor is off by {tile:.2} levels");
        // The lamp's small red glint inside splitting glass is speckled where it
        // was smeared, and no further from the truth: about 30 of these.
        assert!(few <= many + 40, "{name}: {few} stray pixels, {many} when traced");
        assert!(held < 0.7 * loose, "{name}: a still floor wanders by {held:.2} levels, {loose:.2} when traced");
    }
}

#[test]
fn a_small_lamp_through_glass_leaves_clean_edges() {
    // A lamp the size of a hand gives a shadow with a narrow border and a tight
    // focus in its middle. Points of the stored floor and photons that crowd
    // or leave gaps show there as ragged borders and folds.
    let mut scene = studio(vec![(ball(0., 0., 1.5), glass())]);
    scene.lights = vec![Softbox::aimed(v3(0., 1., 0.), 180., 40., 14., 1.2, 1.2, Vec3::splat(160.))];
    scene.environment = (Vec3::splat(0.05), Vec3::splat(0.05));
    scene.camera = Camera::lens(v3(0., 9., 9.), v3(0., 0., 2.2), 70., 0.);
    let Some(mut r) = renderer() else { return };
    r.set_precomputed_caustics(true);
    r.set_scene(&scene, &scene.prepare());
    let shown = render(&mut r, 1, 1);
    keep("small lamp", &shown);
    // Left and right mirror each other, so what differs is a fault. Below the
    // ball there is only floor.
    let off = (110 * W..W * H).map(|i| (mean(shown[i]) - mean(shown[i / W * W + W - 1 - i % W])).powi(2)).sum::<f32>();
    let off = (off / (W * (H - 110)) as f32).sqrt();
    println!("small lamp: {off:.2} levels from one side to the other");
    assert!(off < 1.7, "the floor is {off:.2} levels off");
}

/// A block with flat sides.
fn block(low: Vec3, high: Vec3) -> Mesh {
    let mut all = Mesh::default();
    let (middle, half) = ((low + high) * 0.5, (high - low) * 0.5);
    let (x, y, z) = (v3(1., 0., 0.), Vec3::Y, v3(0., 0., 1.));
    for (n, u) in [(x, y), (y, z), (z, x)] {
        for n in [n, -n] {
            let (base, v) = (all.positions.len() as u32, n.cross(u));
            for (a, b) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
                let to = n + u * a + v * b;
                all.positions.push(middle + v3(to.x * half.x, to.y * half.y, to.z * half.z));
                all.normals.push(n);
                all.uvs.push([a * 0.5 + 0.5, b * 0.5 + 0.5]);
            }
            all.indices.extend([[base, base + 1, base + 2], [base, base + 2, base + 3]]);
        }
    }
    all
}

#[test]
fn an_edge_out_of_focus_over_the_floor_is_smooth() {
    // Metal slabs across the frame, one brighter than white where it faces the
    // lamp, blurred against the floor and their own shadow on it.
    let mut scene = studio(vec![
        (block(v3(-9., 0., 3.), v3(9., 0.5, 5.)), Material::metal(Vec3::splat(0.8), 0.35)),
        (block(v3(-9., 0., -3.), v3(9., 0.5, -1.)), Material::dielectric(Vec3::splat(0.05), 0.4)),
    ]);
    scene.camera = Camera { focus: Some(v3(0., 0., 1.)), ..Camera::lens(v3(0., 7., 12.), v3(0., 0., 1.), 60., 0.6) };
    let Some((_, _)) = faults("out of focus", &scene) else { return };
    let mut r = renderer().unwrap();
    r.set_scene(&scene, &scene.prepare());
    let shown = render(&mut r, 1, 1);
    let clean = still(&mut r);
    // Along a row the picture hardly changes, so what does is grain.
    const FAR: usize = 12;
    let grain = |row: &[f32]| {
        let rough = (FAR..W - FAR).map(|x| (row[x] - row[x - FAR..=x + FAR].iter().sum::<f32>() / (2 * FAR + 1) as f32).powi(2));
        (rough.sum::<f32>() / (W - 2 * FAR) as f32).sqrt()
    };
    let [mut moving, mut resting, mut off] = [0f32; 3];
    for y in 0..H {
        let row = |p: &Picture| (0..W).map(|x| mean(p[y * W + x])).collect::<Vec<f32>>();
        let (shown, clean) = (row(&shown), row(&clean));
        let apart: Vec<f32> = shown.iter().zip(&clean).map(|(a, b)| a - b).collect();
        moving = moving.max(grain(&apart));
        resting = resting.max(grain(&clean));
        off = off.max((apart.iter().sum::<f32>() / W as f32).abs());
    }
    println!("out of focus: {moving:.2} levels of grain in the worst row, {resting:.2} in a still, and at most {off:.2} between the two");
    assert!(moving < 5., "a frame of video has {moving:.2} levels of grain along an edge");
    assert!(resting < 3., "a still has {resting:.2} levels of grain along an edge");
    assert!(off < 10., "an edge is {off:.2} levels off");
}

#[test]
fn plain_faces_have_no_marks_beside_a_refined_edge() {
    // A lamp's edges against a dim wall get more rays than the wall and the
    // lamp's own faces do. Where those stopped at a line, the denoiser drew
    // dashes and arcs on the wall and dark spots on the faces.
    const SHOTS: u32 = 12;
    let scene = pm_studio::corpus::scene("interior").unwrap();
    let (w, h) = (1280, 720);
    let mut r = Renderer::new(w as u32, h as u32).expect("GPU");
    if !(r.has_hardware_rt() && r.has_zero_copy_oidn()) { return; }
    r.set_scene(&scene, &scene.prepare());
    r.caustics = true;
    r.set_precomputed_caustics(true);
    let mut frame = |rays: u32, seed: u32| -> Vec<f32> {
        r.set_time_seed(seed);
        let (pixels, _) = r.render_instant_cycles(rays, 8, Quality::Balanced).unwrap();
        pixels.chunks_exact(4).map(|p| (f32::from(p[0]) + f32::from(p[1]) + f32::from(p[2])) / 3.).collect()
    };
    let clean = frame(MANY, 99);
    let (mut worst, mut sum) = (0f32, 0.);
    for shot in 1..=SHOTS {
        let off: Vec<f32> = frame(1, shot * 8).iter().zip(&clean).map(|(a, b)| a - b).collect();
        let around = |x: usize, y: usize, reach: usize| {
            let rows = (y - reach..=y + reach).flat_map(|y| (x - reach..=x + reach).map(move |x| y * w + x));
            rows.map(|i| off[i]).sum::<f32>() / (2 * reach + 1).pow(2) as f32
        };
        // The wall left of the lamp, the lamp's front, and its side.
        let parts = [(380, 135, 95, 45), (492, 152, 42, 20), (556, 156, 14, 18)].map(|(x, y, across, down)| {
            (y..y + down).flat_map(|y| (x..x + across).map(move |x| (x, y)))
                .map(|(x, y)| (around(x, y, 1) - around(x, y, 8)).abs())
                .fold(0., f32::max)
        });
        println!("plain faces: marks of {parts:.2?} levels");
        let most = parts.into_iter().fold(0., f32::max);
        worst = worst.max(most);
        sum += most;
    }
    // One shot in eight has a mark of 2.5 by chance. The fault made marks of 13.
    let usual = sum / SHOTS as f32;
    println!("plain faces: {usual:.2} levels in most shots, {worst:.2} in the worst");
    assert!(usual < 2.4, "there are marks of {usual:.2} levels on plain faces");
    assert!(worst < 4., "there is a mark of {worst:.2} levels on a plain face");
}

#[test]
fn a_thin_puff_of_smoke_keeps_its_edge() {
    // Puffs hardly lighter than the lamplit wall behind them, which a few rays
    // leave grainy: cleaning ran them together into one smear.
    let mut scene = pm_studio::corpus::scene("smoke").expect("the smoke scene");
    let Some(mut r) = renderer() else { return };
    r.set_scene(&scene, &scene.prepare());
    let shots = [1, 2, 3, 4].map(|seed| render(&mut r, 1, seed));
    let clean = render(&mut r, 8 * MANY, 9);
    keep("puff 0", &shots[0]);
    keep("puff clean", &clean);
    let top = scene.world.volumes.last().expect("smoke").clone();
    scene.world.volumes.clear();
    r.set_scene(&scene, &scene.prepare());
    let bare = render(&mut r, 8 * MANY, 9);
    // Where the highest puff is in the picture.
    let (eye, up) = (scene.camera.position, 0.5 * H as f32);
    let pixels = up / (scene.camera.fov * 0.5).to_radians().tan();
    let (ahead, to) = ((scene.camera.target - eye).normalize(), top.center - eye);
    let right = ahead.cross(Vec3::Y).normalize();
    let depth = to.dot(ahead);
    let (x0, y0) = (0.5 * W as f32 + pixels * to.dot(right) / depth, up - pixels * to.dot(right.cross(ahead)) / depth);
    let rim = pixels * top.size.x / depth;
    // How much less orange the smoke makes the picture just inside the puff's
    // upper rim than just outside it.
    let step = |p: &Picture| {
        let mut sides = [[0f32; 2]; 2];
        for y in 0..y0 as usize {
            for x in 0..W {
                let away = (x as f32 + 0.5 - x0).hypot(y as f32 + 0.5 - y0) / rim;
                let side = if (0.7..0.92).contains(&away) { 0 } else if (1.08..1.3).contains(&away) { 1 } else { continue };
                let blue = |p: &Picture| p[y * W + x][2] - p[y * W + x][0];
                sides[side][0] += blue(p) - blue(&bare);
                sides[side][1] += 1.;
            }
        }
        sides[0][0] / sides[0][1] - sides[1][0] / sides[1][1]
    };
    let (shown, whole) = (shots.iter().map(step).sum::<f32>() / 4., step(&clean));
    println!("puff: {shown:.2} levels at its edge, {whole:.2} with many rays (rim {rim:.0} px around {x0:.0}, {y0:.0})");
    assert!(whole > 3., "the smoke should show: {whole:.2}");
    assert!(shown > 0.8 * whole, "the smoke's edge is smeared: {shown:.2} levels, not {whole:.2}");
}

#[test]
fn a_close_up_is_as_bright_as_its_still() {
    // So much of it is blurred that a frame takes many more rays at once, and
    // does without the second look.
    let mut balls = vec![];
    for i in 0..24 {
        let (x, z) = ((i % 6) as f32 * 1.7 - 4.2, (i / 6) as f32 * 2.4 - 3.);
        balls.push((ball(x, z, 0.6), Material::metal(v3(0.9, 0.6, 0.4), 0.2)));
    }
    let mut scene = studio(balls);
    scene.camera = Camera { focus: Some(v3(0., 0.6, 1.8)), ..Camera::lens(v3(3., 2.6, 9.), v3(0., 0.6, 1.8), 100., 0.3) };
    let Some(mut r) = renderer() else { return };
    r.set_scene(&scene, &scene.prepare());
    let clean = still(&mut r);
    keep("close-up still", &clean);
    for seed in [1, 2] {
        let shown = render(&mut r, EXPORT, seed);
        keep(&format!("close-up {seed}"), &shown);
        let off = worst_tile(&shown, &clean);
        println!("close-up: its worst part is {off:+.2} levels off");
        assert!(off.abs() < 3., "part of a close-up is {off:.2} levels off");
    }
}

#[test]
fn a_blurred_outline_is_as_wide_as_the_lens_makes_it() {
    // The edge of a wall, seen side on, far behind what is in focus.
    let mut scene = studio(vec![(block(v3(-40., -40., -0.1), v3(0., 40., 0.)), Material::dielectric(Vec3::splat(0.7), 0.6))]);
    let (far, near) = (14f32, 7f32);
    scene.camera = Camera { focus: Some(v3(0., 0., far - near)), ..Camera::lens(v3(0., 0., far), Vec3::ZERO, 50., 2.5) };
    scene.shadow_catcher = false;
    let Some(mut r) = renderer() else { return };
    r.set_scene(&scene, &scene.prepare());
    r.set_void(None);
    r.set_time_seed(1);
    let (pixels, _) = r.render_instant_cycles(EXPORT, 8, Quality::Balanced).unwrap();
    // How much of each column the wall covers, and from that how far the step
    // from all to nothing is spread.
    let cover: Vec<f32> = (0..W).map(|x| (0..H).map(|y| f32::from(pixels[(y * W + x) * 4 + 3])).sum::<f32>() / (255 * H) as f32).collect();
    assert!(cover[W / 2 - 40] > 0.99 && cover[W / 2 + 40] < 0.01);
    let steps = || cover.windows(2).enumerate().map(|(x, c)| (x as f32 + 1., c[0] - c[1]));
    let middle = steps().map(|(x, s)| x * s).sum::<f32>();
    let spread = steps().map(|(x, s)| (x - middle).powi(2) * s).sum::<f32>().sqrt();
    // An even disc spreads it by half its radius. The pixel adds a little.
    let lens = 50. / (2. * 2.5) / 1000. / scene.meters_per_unit;
    let radius = lens * (1. - far / near).abs() / far * H as f32 / 2. * 50. / 12.;
    let right = (radius * radius / 4. + 0.17).sqrt();
    println!("blurred outline: spread by {spread:.2} pixels at {middle:.1}, and by {right:.2} with a blur of {radius:.1}");
    assert!((spread - right).abs() < 0.12, "a blurred outline is spread by {spread:.2} pixels, not {right:.2}");
}

#[test]
fn glass_on_the_floor_lets_the_light_through() {
    // The bottom of a block that rests on the floor lay in the floor's own plane:
    // light went through one of them and missed the other, and the glass was smoked.
    // Light goes back and forth inside frosted glass more often than off other
    // things, and was dropped before it came out.
    for (name, frost) in [("clear", 0.), ("frosted", 0.4)] {
        let shown = |lift: f32, bounces: u32| {
            let slab = block(v3(-2.5, lift, -1.5), v3(2.5, lift + 0.8, 1.5));
            let mut scene = studio(vec![(slab, Material::glass(Vec3::splat(1.), frost))]);
            scene.camera = Camera::lens(v3(0., 8., 8.), v3(0., 0.4, 0.), 50., 0.);
            let mut r = renderer()?;
            r.set_scene(&scene, &scene.prepare());
            r.set_time_seed(1);
            let (pixels, _) = r.render_instant_cycles(EXPORT, bounces, Quality::Balanced).unwrap();
            let shot: Picture = pixels.chunks_exact(4).map(|p| [0, 1, 2].map(|c| f32::from(p[c]))).collect();
            keep(&format!("{name} block {lift} {bounces}"), &shot);
            Some((125..150).flat_map(|y| (190..290).map(move |x| y * W + x)).map(|i| mean(shot[i])).sum::<f32>() / 2500.)
        };
        let (Some(resting), Some(raised), Some(long)) = (shown(0., 8), shown(0.02, 8), shown(0., 40)) else { return };
        println!("{name} block: {resting:.1} on the floor, {raised:.1} just above it, {long:.1} with paths five times as long");
        assert!((resting - raised).abs() < 4., "{name} glass is {resting:.1} on the floor and {raised:.1} just above it");
        assert!((resting - long).abs() < 4., "{name} glass is {resting:.1}, and {long:.1} with longer paths");
    }
}

#[test]
fn a_bright_rim_beside_black_keeps_its_light() {
    // A thin light rim around a dark panel, as a laptop's lid has one. Pixels
    // beside the outline gave it as much of their coverage as of their light, but
    // the light was all in the half that faces the outline: the rim came out dark.
    let slanted = |low, high| {
        let mut mesh = block(low, high);
        for p in &mut mesh.positions { p.y += 0.07 * p.x; }
        mesh
    };
    let mut scene = studio(vec![
        (slanted(v3(-3., 0.5, -0.2), v3(3., 3., 0.)), Material::dielectric(Vec3::splat(0.01), 0.6)),
        (slanted(v3(-3., 0.5, -0.4), v3(3., 3.03, -0.2)), Material::dielectric(Vec3::splat(0.5), 0.9)),
    ]);
    scene.camera = Camera::lens(v3(0., 3., 14.), v3(0., 2., 0.), 50., 0.);
    let Some(mut r) = renderer() else { return };
    r.set_scene(&scene, &scene.prepare());
    let shots = [1, 2, 3, 4].map(|seed| render(&mut r, EXPORT, seed));
    keep("rim", &shots[0]);
    let slow = slow(&mut r);
    keep("rim slow", &slow);
    // Along the outline, where the rim and the backdrop share a pixel.
    let outline: Vec<usize> = (0..H - 2).flat_map(|y| (160..320).map(move |x| y * W + x))
        .filter(|&i| mean(slow[i]) < 215. && mean(slow[i - W.min(i)]) > 225.).collect();
    assert!(outline.len() > 100, "{} pixels of outline", outline.len());
    let off = outline.iter().map(|&i| shots.iter().map(|s| mean(s[i]) - mean(slow[i])).sum::<f32>() / 4.).sum::<f32>() / outline.len() as f32;
    println!("rim: {off:+.2} levels on {} pixels of outline", outline.len());
    assert!(off.abs() < 2., "the outline of a bright rim is {off:+.2} levels off");
}

#[test]
fn edges_barely_out_of_focus_have_no_dark_chips() {
    // A long block from what is in focus to what is blurred by a few pixels. Where
    // the blur is about one, too much floor was taken out from behind its edges.
    let mut scene = studio(vec![
        (block(v3(-2.5, 0., -9.), v3(-0.5, 1.6, 4.)), Material::dielectric(v3(0.3, 0.45, 0.6), 0.6)),
        (block(v3(1., 0., -9.), v3(2.5, 1., 4.)), Material::dielectric(v3(0.6, 0.35, 0.4), 0.3)),
    ]);
    scene.camera = Camera { focus: Some(v3(0., 1., 4.)), ..Camera::lens(v3(0., 4., 14.), v3(0., 1., 0.), 50., 3.) };
    scene.backdrop = Vec3::splat(0.75);
    let Some(mut r) = renderer() else { return };
    r.set_scene(&scene, &scene.prepare());
    let shot = render(&mut r, EXPORT, 1);
    keep("barely blurred", &shot);
    let slow = slow(&mut r);
    keep("barely blurred slow", &slow);
    let chips = shot.iter().zip(&slow).filter(|(a, b)| (0..3).any(|c| (a[c] - b[c]).abs() > 30.)).count();
    println!("barely blurred: {chips} pixels far off");
    assert!(chips < 10, "{chips} pixels of edges barely out of focus are far off");
}

#[test]
fn a_glowing_ball_out_of_focus_leaves_no_ring_in_haze() {
    // The haze beside a blurred ball took on its colour, where it is lit enough to
    // outshine a dark backdrop.
    let ball = sphere(v3(-0.5, 1.5, 0.), 1., 48, 96);
    let mut scene = studio(vec![(ball, Material { emission: v3(1.9, 0.7, 1.), ..Material::dielectric(Vec3::splat(0.5), 0.8) })]);
    scene.meters_per_unit = 0.01;
    scene.world.atmosphere.density = 0.02;
    scene.world.atmosphere.color = Vec3::splat(0.9);
    scene.world.atmosphere.anisotropy = 0.3;
    scene.world.atmosphere.distance = 40.;
    scene.lights = vec![Softbox::aimed(v3(0., 1., 0.), -150., 33., 6.4, 0.1, 0.1, Vec3::splat(2300.))];
    scene.environment = (Vec3::splat(0.2), Vec3::splat(0.4));
    scene.backdrop = Vec3::splat(0.15);
    scene.camera = Camera { focus: Some(v3(0., 1., -1.2)), ..Camera::lens(v3(-5.6, 2.4, 8.), v3(0., 1., 0.), 85., 2.8) };
    let Some(mut r) = renderer() else { return };
    r.set_scene(&scene, &scene.prepare());
    let shot = render(&mut r, EXPORT, 1);
    keep("haze ring", &shot);
    let slow = slow(&mut r);
    keep("haze ring slow", &slow);
    let ring = shot.iter().zip(&slow).filter(|(a, b)| (0..3).any(|c| (a[c] - b[c]).abs() > 40.)).count();
    println!("haze ring: {ring} pixels far off");
    assert!(ring < 20, "{ring} pixels beside a blurred ball in haze are far off");
}

#[test]
fn a_mirror_in_haze_leaves_no_specks() {
    // What haze scattered onto polished metal and from there into a lamp skipped the
    // filter, and twinkled all over a dark picture.
    let mut scene = studio(vec![
        (block(v3(-1.6, 0., -1.2), v3(1.6, 0.8, 1.2)), Material::metal(v3(0.82, 0.66, 0.56), 0.02)),
        (ball(2.4, 0.6, 0.7), Material::dielectric(v3(0.21, 0.42, 0.11), 0.5)),
    ]);
    scene.meters_per_unit = 0.01;
    scene.world.atmosphere.density = 0.02;
    scene.world.atmosphere.color = Vec3::splat(0.9);
    scene.world.atmosphere.anisotropy = 0.3;
    scene.world.atmosphere.distance = 40.;
    scene.lights = vec![Softbox::aimed(v3(0., 1., 0.), 180., 75., 8., 6., 5.4, Vec3::splat(3.1))];
    scene.environment = (Vec3::ZERO, Vec3::ZERO);
    scene.backdrop = Vec3::splat(0.067);
    scene.camera = Camera::lens(v3(-4., 8.1, 8.7), v3(0., 1., 0.), 35., 0.);
    let Some(mut r) = renderer() else { return };
    r.set_scene(&scene, &scene.prepare());
    let shot = render(&mut r, EXPORT, 1);
    keep("haze specks", &shot);
    let specks = (1..H - 1).flat_map(|y| (1..W - 1).map(move |x| (x, y))).filter(|&(x, y)| {
        let around = (y - 1..=y + 1).flat_map(|v| (x - 1..=x + 1).map(move |u| (u, v))).filter(|&at| at != (x, y));
        mean(shot[y * W + x]) > around.map(|(u, v)| mean(shot[v * W + u])).fold(0., f32::max) + 6.
    }).count();
    println!("haze specks: {specks} pixels stand out alone");
    assert!(specks < 30, "{specks} lone bright pixels in haze");
}

#[test]
fn lacquer_in_haze_reflects_the_floor_once() {
    // The lamps that light the floor were counted twice in the lacquer above it,
    // which left a bright line round everything lacquered.
    let lacquer = Material { coat: 1., coat_roughness: 0.03, ..Material::metal(v3(0.5, 0.42, 0.1), 0.35) };
    let mut scene = studio(vec![(ball(0., 0., 1.4), lacquer)]);
    scene.meters_per_unit = 0.01;
    scene.world.atmosphere.color = Vec3::splat(0.9);
    scene.world.atmosphere.distance = 40.;
    scene.lights = vec![Softbox::aimed(v3(0., 1., 0.), 60., 60., 9., 5., 5., Vec3::splat(8.))];
    scene.environment = (Vec3::ZERO, Vec3::ZERO);
    let Some(mut r) = renderer() else { return };
    // Haze far too thin to see changes nothing.
    let [clear, shot] = [0., 1e-4].map(|density| {
        scene.world.atmosphere.density = density;
        r.set_scene(&scene, &scene.prepare());
        render(&mut r, EXPORT, 1)
    });
    keep("haze lacquer", &shot);
    keep("haze lacquer clear", &clear);
    // Along the inside of the ball's outline, where the lacquer mirrors the floor.
    let rim = |x: usize, y: usize| (44. ..52.).contains(&(x as f32 - 240.).hypot(y as f32 - 134.));
    let at: Vec<_> = (0..H).flat_map(|y| (0..W).map(move |x| (x, y))).filter(|&(x, y)| rim(x, y)).map(|(x, y)| y * W + x).collect();
    let more = at.iter().map(|&i| mean(shot[i]) - mean(clear[i])).sum::<f32>() / at.len() as f32;
    println!("haze lacquer: {more:.1} levels brighter, pixels");
    assert!(more.abs() < 1.5, "a trace of haze makes lacquer {more:.1} levels brighter");
}

#[test]
fn a_blurred_thing_behind_another_keeps_its_colour() {
    // The blurred edge of a ball took on the red of the block that stands before it.
    let mut scene = studio(vec![
        (ball(-1.5, -1.8, 0.4), Material::metal(v3(0.5, 0.5, 0.6), 0.1)),
        (block(v3(-1.2, 0., -0.85), v3(0.06, 1.6, 0.6)), Material::dielectric(v3(0.87, 0.21, 0.21), 0.36)),
    ]);
    scene.meters_per_unit = 0.01;
    scene.lights = vec![Softbox::aimed(v3(0., 1., 0.), 48., 45., 9.2, 0.8, 0.6, Vec3::splat(420.))];
    scene.environment = (Vec3::splat(0.2), Vec3::splat(0.4));
    scene.backdrop = Vec3::splat(0.14);
    scene.camera = Camera { focus: Some(v3(0., 1., 0.65)), ..Camera::lens(v3(4.5, 9.9, 7.4), v3(0., 1., 0.), 85., 2.8) };
    let Some(mut r) = renderer() else { return };
    r.set_scene(&scene, &scene.prepare());
    let shot = render(&mut r, EXPORT, 1);
    keep("behind", &shot);
    let slow = slow(&mut r);
    keep("behind slow", &slow);
    // How much redder than it should be, over 5 x 5 pixels to be rid of grain.
    let red = |p: &Picture, x: usize, y: usize| (y - 2..=y + 2).flat_map(|y| (x - 2..=x + 2).map(move |x| y * W + x))
        .map(|i| p[i][0] - (p[i][1] + p[i][2]) / 2.).sum::<f32>() / 25.;
    let most = (2..H - 2).flat_map(|y| (2..W - 2).map(move |x| (x, y))).map(|(x, y)| red(&shot, x, y) - red(&slow, x, y)).fold(0., f32::max);
    println!("behind: at most {most:.1} levels too red, pixels");
    // The filter alone is 11 off in the dark right beside the block.
    assert!(most < 15., "something behind a red block is {most:.1} levels too red");
}
