//! Models written as code become ordinary meshes and instances here. The
//! object loop has already bound each one's own material to a placeholder.
use super::*;
use pm_code3d::{Geo, Part};
use pm_studio3d_engine::environment::{EnvironmentMap, Program, Volume, VolumeGrid, VolumeNoise, VolumeShape};
use pm_studio3d_engine::extract::VertexAttributes;
use std::collections::{BTreeMap, HashMap};

/// Copies with fewer triangles than this in all are written into one mesh.
const BAKED: usize = 1_500_000;
/// The same for a model that is made anew for every picture, where writing
/// them all out takes far longer than placing one mesh many times.
const BAKED_MOVING: usize = 8_000;
/// But thousands of tiny lamps, such as sparks, take several times longer to
/// draw when each is a mesh of its own.
const SPARK: usize = 100;
const BAKED_SPARKS: usize = 2_100_000;

type Meshes = Vec<(Arc<Mesh>, Option<Arc<VertexAttributes>>)>;
/// Meshes of the scenes in use, so an unchanged model keeps its GPU copy.
static MESHES: Mutex<Vec<(std::sync::Weak<pm_code3d::Scene>, Meshes)>> = Mutex::new(Vec::new());

pub(super) fn is(object: &Value) -> bool {
    pm_scene3d::code::of(object).is_some()
}
/// Whether its words paint a sky, which fills the picture behind everything.
pub(super) fn paints_sky(object: &Value) -> bool {
    pm_scene3d::code::of(object).is_some_and(pm_code3d::paints_sky)
}
pub(super) fn empty() -> Arc<Mesh> {
    static EMPTY: std::sync::OnceLock<Arc<Mesh>> = std::sync::OnceLock::new();
    EMPTY.get_or_init(Default::default).clone()
}

pub(super) fn apply(
    r: &pm_scene3d::service::ResolvedScene,
    scene: &mut Scene,
    instances: &mut Vec<MeshInstance>,
    materials: &mut Vec<GpuMaterial>,
    composition: &str,
    failures: &mut Vec<pm_render::LayerFailure>,
    moving: bool,
    fonts: Option<&crate::Fonts>,
) -> Result<Option<Fill>, String> {
    let mut fill = None;
    let objects = r.scene["objects"].as_array().ok_or("Missing Studio objects")?;
    let written = objects
        .iter()
        .filter(|o| instances.iter().any(|i| Some(i.layer.as_str()) == o["id"].as_str()))
        .filter_map(|o| pm_scene3d::code::of(o).map(|c| (o, pm_code3d::layers(c))))
        .collect();
    let mut programs = Programs::default();
    let written = in_order(written);
    let make = |object: &Value, shapes| crate::Fonts::lettering(fonts, || {
        let code = pm_scene3d::code::of(object).unwrap_or("");
        let built = pm_scene3d::code::build(code, pm_scene3d::code::inputs(object, shapes, moving)).map_err(|e| e.to_string())?;
        if let Some(fonts) = fonts {
            #[cfg(target_os = "linux")]
            fonts.report(code, &built.letters);
            fonts.keep(&built.letters)?;
        }
        let meshes = meshes(&built)?;
        Ok::<_, String>((built, meshes))
    });
    // Those that stand alone are made side by side.
    let alone: Vec<&Value> = written.iter().filter(|(_, layers, _)| layers.is_empty()).map(|(o, ..)| *o).collect();
    let mut made = if alone.len() > 1 { pm_model::parallel::map(alone.len(), |i| make(alone[i], BTreeMap::new())) } else { vec![] }.into_iter();
    for (object, layers, looped) in written {
        let ready = if layers.is_empty() { made.next() } else { None };
        let id = object["id"].as_str().ok_or("Studio object has no ID")?;
        let Some(at) = instances.iter().position(|i| i.layer == id) else { continue };
        let own = instances.remove(at);
        let checkpoint = (instances.len(), materials.len(), scene.materials.len());
        let shown = own.primary_visible && val(&object["p"]["visible"]) != false;
        let result = (|| {
            if looped {
                return Err("This model is made from itself, through layer(…)".into());
            }
            let mut shapes = BTreeMap::new();
            for name in layers {
                let Some(other) = objects.iter().find(|o| o["id"] == *name || o["name"] == *name) else { continue };
                let from = other["id"].as_str().unwrap_or("");
                shapes.insert(name, Arc::new(shape_of(instances, from, &own.world)?));
            }
            let (built, meshes) = ready.unwrap_or_else(|| make(object, shapes))?;
            for (part, (mesh, attributes)) in built.parts.iter().zip(meshes) {
                let first = materials.len();
                let looks = match part.look.as_deref().filter(|_| attributes.is_some()) {
                    Some(look) => programs.of(look, &mut scene.world),
                    None => [0.; 4],
                };
                let palette: Vec<usize> = part
                    .materials
                    .iter()
                    .map(|m| match m {
                        None => own.material,
                        Some(m) => {
                            let (material, mut gpu) = look(m);
                            gpu.imported[1] = looks;
                            materials.push(gpu);
                            scene.materials.push(material);
                            materials.len() - 1
                        }
                    })
                    .collect();
                for material in &materials[first..] {
                    material.validate()?;
                }
                let slots = Arc::new(palette);
                let single = mesh.triangle_materials.is_empty();
                let mut push = |world: Transform, slot: usize| {
                    instances.push(MeshInstance {
                        layer: id.into(),
                        mesh: mesh.clone(),
                        attributes: attributes.clone(),
                        material: slots[slot],
                        material_palette: (!single).then(|| slots.clone()),
                        primary_visible: true,
                        world,
                    });
                };
                if part.places.is_empty() || baked(part, built.moves) {
                    push(own.world, 0);
                } else {
                    let world = own.world.0.map(f64::from);
                    for (m, slot) in &part.places {
                        let local = [
                            m[0], m[4], m[8], 0., m[1], m[5], m[9], 0., m[2], m[6], m[10], 0., m[3], m[7], m[11], 1.,
                        ]
                        .map(f64::from);
                        let world = pm_scene3d::render::gltf::math::multiply(&world, &local).map(|v| v as f32);
                        push(Transform(world), *slot as usize);
                    }
                }
            }
            for instance in &instances[checkpoint.0..] {
                instance.world.validate()?;
            }
            if shown && !built.volumes.is_empty() {
                let made = volumes(&built, &own.world);
                if scene.world.volumes.len() + made.len() > 32 {
                    return Err("One 3D scene holds at most 32 volumes".into());
                }
                let mut world = pm_studio3d_engine::environment::World::default();
                for (volume, noise, grid) in made.iter() {
                    world.volumes.push(volume.clone());
                    world.volume_noise.push(*noise);
                    world.volume_grids.push(Some(grid.clone()));
                }
                world.validate()?;
                let first = scene.world.volumes.len();
                scene.world.volume_noise.resize(first, VolumeNoise::default());
                scene.world.volume_grids.resize(first, None);
                scene.world.volumes.append(&mut world.volumes);
                scene.world.volume_noise.append(&mut world.volume_noise);
                scene.world.volume_grids.append(&mut world.volume_grids);
            }
            if shown && let Some(sky) = &built.sky {
                scene.world.sky = None;
                let mut map = panorama(sky)?;
                if let Some(exact) = &sky.exact {
                    map.program = programs.add(program(exact, &[("color", 3)]), &mut scene.world);
                }
                scene.world.hdri = Some(map);
                if !scene.world.programs.is_empty() {
                    let (toward, light) = sun(sky);
                    scene.world.programs[0] = toward.to4(0.);
                    scene.world.programs[1] = light.to4(0.);
                }
                fill = Fill::of(sky);
            }
            Ok::<_, String>(())
        })();
        if let Err(message) = result {
            instances.truncate(checkpoint.0);
            materials.truncate(checkpoint.1);
            scene.materials.truncate(checkpoint.2);
            failures.push(pm_render::LayerFailure { composition: composition.into(), layer: id.into(), message });
        }
    }
    Ok(fill)
}

type Written<'a> = (&'a Value, Vec<String>);
/// Models written as code, each after the ones it is made from however the
/// layers are stacked, and whether it is made from itself.
fn in_order(mut left: Vec<Written<'_>>) -> Vec<(&Value, Vec<String>, bool)> {
    let mut out = Vec::with_capacity(left.len());
    while !left.is_empty() {
        let waits = |(_, layers): &Written<'_>| left.iter().any(|(o, _)| layers.iter().any(|n| o["id"] == **n || o["name"] == **n));
        let ready = left.iter().position(|w| !waits(w));
        let (object, layers) = left.remove(ready.unwrap_or(0));
        out.push((object, layers, ready.is_none()));
    }
    out
}

/// The programs a scene already holds, so that equal ones are sent once.
#[derive(Default)]
struct Programs(HashMap<Vec<u32>, u32>);
impl Programs {
    fn add(&mut self, program: Program, world: &mut pm_studio3d_engine::environment::World) -> u32 {
        let key = program.rows().into_iter().flatten().map(f32::to_bits).collect();
        *self.0.entry(key).or_insert_with(|| world.add_program(&program))
    }
    /// What a material says of its look: the pattern's program, the shading's.
    fn of(&mut self, look: &pm_code3d::Look, world: &mut pm_studio3d_engine::environment::World) -> [f32; 4] {
        let mut at = |flat: &Option<pm_code3d::Flat>, answers: &[(&str, usize)]| {
            flat.as_ref().map_or(0., |f| self.add(program(f, answers), world) as f32)
        };
        [at(&look.paint, &look.paints), at(&look.shade, &[("color", 3)]), 0., 0.]
    }
}
/// The renderer's own order: colour, glow, roughness, metal, coat.
fn program(flat: &pm_code3d::Flat, answers: &[(&str, usize)]) -> Program {
    let mut outputs = [None; 12];
    let mut glow_scales = false;
    let mut next = flat.outputs.iter();
    for (name, count) in answers {
        let first = match *name { "color" => 0, "glow" => 3, "rough" => 6, "metal" => 7, _ => 8 };
        glow_scales |= *name == "glow" && *count == 1;
        for k in 0..*count {
            outputs[first + k] = next.next().copied();
        }
    }
    Program { code: flat.code.clone(), constants: flat.constants.clone(), outputs, glow_scales }
}
/// The way to a painted sky's sun and the light it gives a surface facing it;
/// no light for a sky without one.
fn sun(sky: &pm_code3d::Sky) -> (Vec3, Vec3) {
    let (mut toward, mut light) = (Vec3::ZERO, Vec3::ZERO);
    for y in 0..sky.height {
        let (sin, cos) = ((y as f32 + 0.5) / sky.height as f32 * std::f32::consts::PI).sin_cos();
        let area = sin * std::f32::consts::PI / sky.height as f32 * std::f32::consts::TAU / sky.width as f32;
        for (x, c) in sky.pixels[y * sky.width..][..sky.width].iter().enumerate() {
            let c = v3(c[0], c[1], c[2]);
            let l = c.dot(v3(0.2126, 0.7152, 0.0722));
            if l > 2. {
                let (s, k) = ((x as f32 + 0.5) / sky.width as f32 * std::f32::consts::TAU).sin_cos();
                let c = c * ((l - 2.) / l * area);
                light = light + c;
                toward = toward + v3(sin * s, cos, sin * k) * c.dot(v3(0.2126, 0.7152, 0.0722));
            }
        }
    }
    if toward.length() < 0.02 { (v3(0., 1., 0.), Vec3::ZERO) } else { (toward.normalize(), light) }
}

/// Light added under a painted sky with no lamps. A sky is painted to look
/// right behind things, and at dusk or in a storm its own light would leave
/// them black against it, where a photographer would lift the shadows.
pub(super) struct Fill {
    pub ambient: Vec3,
    pub lamp: GpuLight,
}
impl Fill {
    fn of(sky: &pm_code3d::Sky) -> Option<Self> {
        let light = |c: Vec3| c.dot(v3(0.2126, 0.7152, 0.0722));
        let (mut seen, mut weight, mut floor, mut sun) = (Vec3::ZERO, 0f32, 0f32, 0f32);
        let (mut brightest, mut toward) = (0f32, v3(0., 0., 1.));
        const STEP: usize = 4;
        for y in (0..sky.height / 2).step_by(STEP) {
            let down = (y as f32 + 0.5) / sky.height as f32 * std::f32::consts::PI;
            let area = down.sin() * (std::f32::consts::PI / sky.height as f32) * (std::f32::consts::TAU / sky.width as f32) * (STEP * STEP) as f32;
            for x in (0..sky.width).step_by(STEP) {
                let c = v3(sky.pixels[y * sky.width + x][0], sky.pixels[y * sky.width + x][1], sky.pixels[y * sky.width + x][2]);
                let l = light(c);
                floor += l.min(2.) * area * down.cos();
                sun += (l - 2.).max(0.) * area * down.cos();
                if down.cos() < 0.5 {
                    // The sun itself is not part of how bright the sky looks.
                    seen = seen + c * ((2. / l.max(2.)) * area);
                    weight += area;
                }
                if l > brightest {
                    brightest = l;
                    let round = (x as f32 + 0.5) / sky.width as f32 * std::f32::consts::TAU;
                    toward = v3(round.sin(), 0., round.cos());
                }
            }
        }
        let seen = seen * (1. / weight.max(1e-9));
        let level = light(seen).max(1e-9);
        // Little of the sun is counted on, as things often stand in its way.
        // An eye used to the dark sees more in it, so a dim sky fills more.
        let short = 0.8 * level.powf(0.5) - (floor + 0.15 * sun) / std::f32::consts::PI;
        if short <= 0.02 * level {
            return None;
        }
        let tint = (seen * (1. / level) + Vec3::splat(1.)) * (0.5 * short);
        // From the far side of the sun and above, a little round to one side.
        let (sin, cos) = 0.6f32.sin_cos();
        let from = v3(-toward.x * cos - toward.z * sin, 1., toward.x * sin - toward.z * cos);
        let radius = 12f32.to_radians();
        let spread = std::f32::consts::TAU * (1. - radius.cos());
        Some(Self {
            ambient: tint * 0.45,
            lamp: GpuLight::sun(from, radius, tint * (0.55 * std::f32::consts::PI * std::f32::consts::SQRT_2 / spread)).without_shadows().unseen(),
        })
    }
}

/// A painted sky as the renderer's own, kept while its scene is in use.
fn panorama(sky: &Arc<pm_code3d::Sky>) -> Result<EnvironmentMap, String> {
    static MAPS: Mutex<Vec<(std::sync::Weak<pm_code3d::Sky>, EnvironmentMap)>> = Mutex::new(Vec::new());
    let mut kept = MAPS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    kept.retain(|(s, _)| s.strong_count() > 0);
    if let Some((_, map)) = kept.iter().find(|(s, _)| std::ptr::eq(s.as_ptr(), Arc::as_ptr(sky))) {
        return Ok(map.clone());
    }
    let map = EnvironmentMap {
        width: sky.width as u32,
        height: sky.height as u32,
        pixels: sky.pixels.iter().map(|c| v3(c[0], c[1], c[2])).collect(),
        ..EnvironmentMap::default()
    }
    .into_shared()?;
    kept.push((Arc::downgrade(sky), map.clone()));
    Ok(map)
}

type Volumes = Arc<Vec<(Volume, VolumeNoise, Arc<VolumeGrid>)>>;
type VolumeKey = (std::sync::Weak<pm_code3d::Scene>, [u32; 16]);
static VOLUMES: Mutex<Vec<(VolumeKey, Volumes)>> = Mutex::new(Vec::new());

/// The renderer's volumes are upright boxes, so a turned one is read again
/// into the upright box around it.
fn volumes(built: &Arc<pm_code3d::Scene>, world: &Transform) -> Volumes {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let bits = world.0.map(f32::to_bits);
    let mut kept = VOLUMES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    kept.retain(|((scene, _), _)| scene.strong_count() > 0);
    if let Some((_, made)) = kept.iter().find(|((scene, at), _)| std::ptr::eq(scene.as_ptr(), Arc::as_ptr(built)) && *at == bits) {
        return made.clone();
    }
    let m = world.0;
    let place = |p: [f32; 3]| -> [f32; 3] { std::array::from_fn(|a| m[a] * p[0] + m[a + 4] * p[1] + m[a + 8] * p[2] + m[a + 12]) };
    let axis = [0, 4, 8].map(|i| v3(m[i], m[i + 1], m[i + 2]).length().max(1e-9));
    let upright = (0..3).all(|a| (0..3).all(|b| if a == b { m[a * 5] > 0. } else { m[a * 4 + b].abs() < 1e-5 * axis[a] }));
    let made = built.volumes.iter().map(|v| {
        let corners: [[f32; 3]; 8] = std::array::from_fn(|k| place(std::array::from_fn(|a| if k >> a & 1 == 0 { v.min[a] } else { v.max[a] })));
        let lo: [f32; 3] = std::array::from_fn(|a| corners.iter().fold(f32::MAX, |x, c| x.min(c[a])));
        let hi: [f32; 3] = std::array::from_fn(|a| corners.iter().fold(f32::MIN, |x, c| x.max(c[a])));
        let peak = v.density.iter().copied().fold(0f32, f32::max).max(1e-9);
        let tinted = v.color.len() > 1;
        let (dims, density, color) = if upright {
            (v.dims, v.density.iter().map(|d| d / peak).collect(), if tinted { v.color.clone() } else { vec![] })
        } else {
            let cell = (0..3).map(|a| (v.max[a] - v.min[a]) * axis[a] / v.dims[a] as f32).fold(f32::MAX, f32::min).max(1e-9);
            let mut dims: [usize; 3] = std::array::from_fn(|a| (((hi[a] - lo[a]) / cell).ceil() as usize).clamp(2, 256));
            while dims.iter().product::<usize>() > VolumeGrid::MAX_CELLS {
                dims = dims.map(|d| (d * 4 / 5).max(2));
            }
            let inverse = pm_scene3d::geometry::inverse(m.map(f64::from)).unwrap_or_else(|_| Transform::default().0.map(f64::from)).map(|x| x as f32);
            let slices = pm_model::parallel::map(dims[2], |z| {
                let mut out = Vec::with_capacity(dims[0] * dims[1]);
                for y in 0..dims[1] {
                    for x in 0..dims[0] {
                        let i = [x, y, z];
                        let p: [f32; 3] = std::array::from_fn(|a| lo[a] + (hi[a] - lo[a]) * (i[a] as f32 + 0.5) / dims[a] as f32);
                        let q: [f32; 3] = std::array::from_fn(|a| {
                            let local = inverse[a] * p[0] + inverse[a + 4] * p[1] + inverse[a + 8] * p[2] + inverse[a + 12];
                            (local - v.min[a]) / (v.max[a] - v.min[a]) * v.dims[a] as f32 - 0.5
                        });
                        out.push(blend(v, q));
                    }
                }
                out
            });
            let cells = slices.into_iter().flatten();
            let (density, color): (Vec<f32>, Vec<Vec3>) = cells.map(|(d, c)| (d / peak, v3(c[0], c[1], c[2]))).unzip();
            let color = if tinted { color.iter().map(|c| c.to_array()).collect() } else { vec![] };
            (dims, density, color)
        };
        let one = v.color.first().copied().unwrap_or([0.8; 3]);
        let half = |a: usize| (hi[a] - lo[a]) / 2.;
        let volume = Volume {
            shape: VolumeShape::Box,
            center: v3(lo[0] + half(0), lo[1] + half(1), lo[2] + half(2)),
            size: v3(half(0), half(1), half(2)),
            density: peak * 3. / axis.iter().sum::<f32>(),
            color: v3(one[0], one[1], one[2]),
            anisotropy: v.scatter,
        };
        let grid = VolumeGrid {
            dims: dims.map(|d| d as u32),
            density,
            color: color.iter().map(|c| v3(c[0], c[1], c[2])).collect(),
            id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        };
        (volume, VolumeNoise { emission: v.glow, ..VolumeNoise::default() }, Arc::new(grid))
    });
    let made = Arc::new(made.collect::<Vec<_>>());
    kept.push(((Arc::downgrade(built), bits), made.clone()));
    made
}
/// Density between the eight cells around a point, and the nearest one's tint.
fn blend(v: &pm_code3d::Volume, q: [f32; 3]) -> (f32, [f32; 3]) {
    if (0..3).any(|a| q[a] < -0.5 || q[a] > v.dims[a] as f32 - 0.5) {
        return (0., v.color[0]);
    }
    let at = |i: [usize; 3]| i[0] + v.dims[0] * (i[1] + v.dims[1] * i[2]);
    let low = q.map(|x| x.max(0.).floor() as usize);
    let mut d = 0.;
    for k in 0..8 {
        let mut share = 1.;
        let i: [usize; 3] = std::array::from_fn(|a| {
            let f = (q[a] - low[a] as f32).clamp(0., 1.);
            share *= if k >> a & 1 == 1 { f } else { 1. - f };
            (low[a] + (k >> a & 1)).min(v.dims[a] - 1)
        });
        d += share * v.density[at(i)];
    }
    let near: [usize; 3] = std::array::from_fn(|a| (q[a].max(0.).round() as usize).min(v.dims[a] - 1));
    (d, if v.color.len() > 1 { v.color[at(near)] } else { v.color[0] })
}

fn baked(part: &Part, moves: bool) -> bool {
    let (each, count) = (part.geo.triangles.len(), part.places.len());
    // The renderer holds a placed mesh once for each of its materials, and a
    // place weighs about as much as four triangles.
    let placed = each * part.materials.len().min(count) + count * 4;
    let glows = || part.materials.iter().flatten().any(|m| m.glow.iter().any(|c| *c > 0.));
    each * count <= match moves {
        true if each < SPARK && glows() => BAKED_SPARKS,
        true if placed * 2 < each * count => BAKED_MOVING,
        _ => BAKED,
    }
}
fn meshes(built: &Arc<pm_code3d::Scene>) -> Result<Meshes, String> {
    let same = |weak: &std::sync::Weak<pm_code3d::Scene>| std::ptr::eq(weak.as_ptr(), Arc::as_ptr(built));
    if let Some((_, meshes)) = MESHES.lock().map_err(|_| "Code mesh cache poisoned")?.iter().find(|(scene, _)| same(scene)) {
        return Ok(meshes.clone());
    }
    let made: Meshes = pm_model::parallel::map(built.parts.len(), |i| {
        let part = &built.parts[i];
        Ok::<_, String>((Arc::new(mesh(part, built.moves)?), rest(part, built.moves)?))
    }).into_iter().collect::<Result<_, _>>()?;
    let mut kept = MESHES.lock().map_err(|_| "Code mesh cache poisoned")?;
    kept.retain(|(scene, _)| scene.strong_count() > 0);
    // Another thread may have made the same ones meanwhile.
    if let Some((_, meshes)) = kept.iter().find(|(scene, _)| same(scene)) {
        return Ok(meshes.clone());
    }
    kept.push((Arc::downgrade(built), made.clone()));
    Ok(made)
}
/// The corners as a look written in code knows them.
fn rest(part: &Part, moves: bool) -> Result<Option<Arc<VertexAttributes>>, String> {
    let (Some(_), Some(rest)) = (&part.look, &part.rest) else { return Ok(None) };
    if rest.positions.len() != part.geo.positions.len() || rest.normals.len() != rest.positions.len() {
        return Ok(None);
    }
    let times = if part.places.is_empty() || !baked(part, moves) { 1 } else { part.places.len() };
    let one: Vec<[f32; 4]> = rest.positions.iter().zip(&rest.normals)
        .map(|(p, n)| [p[0], p[1], p[2], VertexAttributes::facing(v3(n[0], n[1], n[2]))])
        .collect();
    let items = if rest.item.len() == one.len() { rest.item.repeat(times) } else { vec![] };
    VertexAttributes { rest: Arc::new(one.repeat(times)), items: Arc::new(items), ..Default::default() }.shared().map(Some)
}
fn mesh(part: &Part, moves: bool) -> Result<Mesh, String> {
    let g = &part.geo;
    let v = |p: &[f32; 3]| v3(p[0], p[1], p[2]);
    let made = if part.places.is_empty() || !baked(part, moves) {
        Mesh {
            positions: g.positions.iter().map(v).collect(),
            normals: g.normals.iter().map(v).collect(),
            uvs: g.uvs.clone(),
            indices: g.triangles.clone(),
            colors: part.colors.iter().map(v).collect(),
            triangle_materials: part.faces.iter().map(|f| *f as usize).collect(),
        }
    } else {
        let count = part.places.len();
        let mut out = Mesh {
            positions: Vec::with_capacity(count * g.positions.len()),
            normals: Vec::with_capacity(count * g.positions.len()),
            uvs: Vec::with_capacity(count * g.positions.len()),
            indices: Vec::with_capacity(count * g.triangles.len()),
            ..Mesh::default()
        };
        let many = part.materials.len() > 1;
        for (m, slot) in &part.places {
            let first = out.positions.len() as u32;
            out.positions.extend(g.positions.iter().map(|p| v(&pm_code3d::place(m, *p))));
            out.normals.extend(g.normals.iter().map(|n| v(&pm_code3d::turn(m, *n))));
            out.uvs.extend_from_slice(&g.uvs);
            out.indices.extend(g.triangles.iter().map(|t| t.map(|i| i + first)));
            out.colors.extend(part.colors.iter().map(v));
            if many && part.faces.is_empty() {
                out.triangle_materials.extend(std::iter::repeat_n(*slot as usize, g.triangles.len()));
            } else {
                out.triangle_materials.extend(part.faces.iter().map(|f| *f as usize));
            }
        }
        out
    };
    pm_studio3d_engine::extract::validate_mesh(&made, None)?;
    Ok(made)
}
fn look(m: &pm_code3d::Material) -> (Material, GpuMaterial) {
    let c = |c: [f32; 3]| v3(c[0], c[1], c[2]);
    let mut material = if m.hair > 0.5 { Material::hair(c(m.color), m.rough) } else { Material::dielectric(c(m.color), m.rough) };
    if m.hair <= 0.5 {
        material = Material {
            metallic: m.metal,
            transmission: m.glass,
            ior: m.ior,
            coat: m.coat,
            sheen: m.sheen,
            film_nm: m.film,
            dispersion: m.rainbow,
            droplets: m.wet,
            anisotropy: m.brushed,
            subsurface: m.soft,
            ..material
        };
    }
    material.emission = c(m.glow);
    let mut gpu = material.gpu();
    gpu.extra[2] = m.opacity;
    if m.bump > 0. && m.hair <= 0.5 {
        gpu.policy[3] = 9.;
        gpu.imported[0] = [m.bump, 1. / m.grain, m.flow, 0.];
    }
    (material, gpu)
}
/// Another layer's triangles, seen from this one.
fn shape_of(instances: &[MeshInstance], from: &str, own: &Transform) -> Result<Geo, String> {
    let inverse = pm_scene3d::geometry::inverse(own.0.map(f64::from)).map_err(|e| e.to_string())?;
    let mut out = Geo::default();
    for i in instances.iter().filter(|i| i.layer == from) {
        let m = pm_scene3d::render::gltf::math::multiply(&inverse, &i.world.0.map(f64::from)).map(|v| v as f32);
        let m = [m[0], m[4], m[8], m[12], m[1], m[5], m[9], m[13], m[2], m[6], m[10], m[14]];
        let mesh = &i.mesh;
        let mut shape = Geo {
            positions: mesh.positions.iter().map(|p| pm_code3d::place(&m, p.to_array())).collect(),
            normals: mesh.normals.iter().map(|n| pm_code3d::turn(&m, n.to_array())).collect(),
            uvs: (0..mesh.positions.len()).map(|k| mesh.uvs.get(k).copied().unwrap_or_default()).collect(),
            triangles: mesh.indices.clone(),
            item: vec![],
        };
        // A model file may leave its normals out.
        if shape.normals.len() != shape.positions.len() {
            shape.normals = vec![[0.; 3]; shape.positions.len()];
            shape.smooth();
        }
        out.append(&shape);
    }
    if out.triangles.is_empty() {
        return Err(format!("{from} has no shape to use here"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_studio3d_engine::{gpu::Renderer, scene::Camera};

    /// What the renderer makes of a program must be what the language does.
    #[test]
    fn the_renderer_runs_a_sky_as_the_language_does() {
        // Every operation, in terms that change slowly enough for the picture.
        let words = [
            "noise(d*3)*.5+.5",
            "cell(d*3)*.6",
            "(hash(floor(d.x*3+9),floor(d.y*3))+hash(floor(d.x*3),0))*.4",
            "sin(d.x*4)*.3+cos(d.y*3)*.2+.5",
            "tan(d.x*.6)*.3+atan2(d.y,d.z)*.1+.5",
            "asin(d.x*.9)*.2+acos(d.y*.9)*.2+.2",
            "exp(d.x)*.2+log(d.y+2)*.3",
            "pow(d.y+1.1,1.7)*.2+sqrt(d.x+1)*.2",
            "abs(d.x)*.5+max(min(d.y,.3),-.2)*.4+.2",
            "mod(d.x*2+7,3)*.2+sign(d.y-.05)*.1+.2",
            "(floor(d.x*3)+ceil(d.y*3)+round(d.z*3))*.06+.4+fract(d.y*.5+.5)*.2",
            "smoothstep(-.4,.5,d.x)*.6+(d.y<=.2&&d.x!=.3?.1:.3)",
        ];
        let mut r = Renderer::new(96, 96).expect("GPU");
        for w in words {
            let built = pm_scene3d::code::build(&format!("sky(d=>{{v={w};return [v,v*.5+.1,.3]}})"), Default::default()).unwrap_or_else(|e| panic!("{w}: {e}"));
            let sky = built.sky.as_ref().unwrap();
            let mut scene = Scene {
                meters_per_unit: 1.,
                world: Default::default(),
                objects: vec![],
                materials: vec![Material::dielectric(Vec3::splat(0.5), 1.)],
                camera: Camera::lens(Vec3::ZERO, v3(0.5, 0.4, 1.), 24., 0.),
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
            let mut see = |exact: bool| {
                let mut map = panorama(sky).unwrap();
                map.rotation = 40.;
                scene.world = Default::default();
                if exact {
                    let flat = sky.exact.as_ref().unwrap_or_else(|| panic!("{w} has no program"));
                    map.program = Programs::default().add(program(flat, &[("color", 3)]), &mut scene.world);
                }
                scene.world.hdri = Some(map);
                r.set_scene(&scene, &scene.prepare());
                r.trace(32, 1, true, 1_000_000);
                r.linear_beauty()
            };
            let (picture, exact) = (see(false), see(true));
            let far = picture.iter().zip(&exact).filter(|(a, b)| (*a - *b).abs() > 0.02).count();
            // The picture is soft where a step is not.
            assert!(far < picture.len() / 25, "{w}: {far} of {} differ", picture.len());
            assert!(picture.iter().any(|v| *v > 0.05));
        }
    }

    /// Copies that move are placed, not written out for every picture, unless
    /// they are few, or sparks.
    #[test]
    fn moving_copies_are_placed_unless_they_are_sparks() {
        let part = |code: &str| {
            let built = pm_scene3d::code::build(code, Default::default()).unwrap();
            (built.parts[0].clone(), built.moves)
        };
        for (code, one) in [
            ("copies(sphere(1,{n:24}),i=>({at:[i*3,sin(t),0]}),{n:400})", false),
            ("copies(sphere(1,{n:24}),i=>({at:[i*3,0,0]}),{n:400})", true),
            ("copies(box(1),i=>({at:[i*3,sin(t),0]}),{n:20000})", false),
            ("copies(box(1),i=>({at:[i*3,sin(t),0],glow:[1,.5,.2]}),{n:20000})", true),
            ("copies(sphere(1,{n:24}),i=>({at:[i*3,sin(t),0]}),{n:10})", true),
        ] {
            let (part, moves) = part(code);
            assert_eq!(baked(&part, moves), one, "{code}: {} x {}", part.geo.triangles.len(), part.places.len());
            let mesh = mesh(&part, moves).unwrap();
            assert_eq!(mesh.indices.len(), part.geo.triangles.len() * if one { part.places.len() } else { 1 });
        }
    }
}
