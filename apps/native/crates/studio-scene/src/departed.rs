//! Objects that left a scene which plays on.
//!
//! The models of a scene share their GPU buffers and textures, so without one
//! of them everything is loaded again: a pause, each time an object leaves. In
//! a moving picture it stays where it was in the list instead, too small to be
//! seen. A picture at rest and an export never have any.
use super::*;

/// More than this is worth the pause: it would weigh on every frame after.
const MOST_TRIANGLES: usize = 250_000;
/// Far below a pixel, and still a transform that can be inverted.
const SCALE: f32 = 1e-4;

/// The objects of the last moving picture of a composition, in order.
#[derive(Default)]
pub(super) struct Shown(Vec<ShownObject>);
#[derive(Clone)]
pub(super) struct ShownObject {
    id: String,
    /// The last scene it was in, and its place among the objects there.
    scene: Arc<pm_scene3d::service::ResolvedScene>,
    index: usize,
    /// When it was posed.
    pub seconds: f64,
    meshes: Vec<Arc<Mesh>>,
}
impl ShownObject {
    pub fn object(&self) -> &Value {
        &self.scene.scene["objects"][self.index]
    }
    pub fn scene(&self) -> &pm_scene3d::service::ResolvedScene {
        &self.scene
    }
}

/// Only what comes out the same when it is made again, on its own.
fn can_stay(object: &Value) -> bool {
    !code::is(object)
        && ["world", "fog", "scatter", "terrain"].iter().all(|key| object.get(key).is_none())
        && object["source"].get("nature").is_none()
}

impl Shown {
    /// The objects to draw in their order: the current ones by their index in
    /// `r`, and between them the departed ones. `held` is what the GPU has.
    pub fn with_departed(
        &self,
        r: &pm_scene3d::service::ResolvedScene,
        held: &[MeshInstance],
    ) -> Vec<Result<usize, ShownObject>> {
        let objects = r.scene["objects"].as_array().map_or(&[][..], Vec::as_slice);
        let alone = || (0..objects.len()).map(Ok).collect();
        // Copies of a departed model would be drawn at full size.
        if objects.is_empty() || objects.iter().any(|o| o.get("scatter").is_some()) {
            return alone();
        }
        let mut before = self.0.iter();
        let mut all = Vec::with_capacity(self.0.len());
        for (index, object) in objects.iter().enumerate() {
            loop {
                // Something new comes with a load of its own.
                let Some(shown) = before.next() else { return alone() };
                if object["id"] == shown.id.as_str() {
                    break;
                }
                all.push(Err(shown.clone()));
            }
            all.push(Ok(index));
        }
        all.extend(before.cloned().map(Err));
        let departed = || all.iter().filter_map(|entry| entry.as_ref().err());
        let triangles: usize = departed().flat_map(|o| &o.meshes).map(|m| m.indices.len()).sum();
        let mut held = held.iter();
        // Another service may have loaded this scene without them.
        if triangles > MOST_TRIANGLES
            || !departed().all(|o| can_stay(o.object()))
            || !self.0.iter().filter(|o| can_stay(o.object()))
                .flat_map(|o| &o.meshes)
                .all(|mesh| held.any(|i| Arc::ptr_eq(&i.mesh, mesh)))
        {
            return alone();
        }
        all
    }
    pub fn note(
        &mut self,
        id: &str,
        scene: &Arc<pm_scene3d::service::ResolvedScene>,
        index: usize,
        seconds: f64,
        instances: &[MeshInstance],
    ) {
        self.0.push(ShownObject {
            id: id.into(),
            scene: scene.clone(),
            index,
            seconds,
            // An invisible one is never loaded.
            meshes: instances
                .iter()
                .filter(|_| val(&scene.scene["objects"][index]["p"]["visible"]) != false)
                .map(|i| i.mesh.clone())
                .collect(),
        });
    }
    pub fn keep(&mut self, object: ShownObject) {
        self.0.push(object);
    }
}

/// Hides what is left of the objects that departed as a speck of the visible
/// one before it, whose layer it takes: there is no layer of its own to answer
/// for any more. It lights nothing. Returns which instances those are.
pub(super) fn hide(
    departed: &[&Value],
    instances: &mut Vec<MeshInstance>,
    scene_materials: &mut [Material],
    materials: &mut [GpuMaterial],
) -> std::collections::HashSet<usize> {
    let ids: std::collections::HashSet<_> = departed.iter().filter_map(|o| o["id"].as_str()).collect();
    let mut hidden = std::collections::HashSet::new();
    if ids.is_empty() {
        return hidden;
    }
    let gone = |i: &MeshInstance| ids.contains(i.layer.as_str());
    let Some(first) = instances.iter().find(|i| !gone(i)) else {
        instances.clear();
        return hidden;
    };
    let mut host = (first.layer.clone(), first.world, first.primary_visible);
    for (index, instance) in instances.iter_mut().enumerate() {
        if !gone(instance) {
            host = (instance.layer.clone(), instance.world, instance.primary_visible);
            continue;
        }
        hidden.insert(index);
        for (k, v) in instance.world.0.iter_mut().enumerate() {
            *v = match k {
                12..=14 => host.1.0[k],
                15 => 1.,
                _ => *v * SCALE,
            };
        }
        instance.layer.clone_from(&host.0);
        instance.primary_visible = host.2;
        for &slot in instance.material_palette.iter().flat_map(|p| p.iter()).chain([&instance.material]) {
            materials[slot].emit[..3].fill(0.);
            scene_materials[slot].emission = Vec3::ZERO;
        }
    }
    hidden
}
