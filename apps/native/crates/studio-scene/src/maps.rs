//! Image and compositor-backed material maps share the Studio texture array.
use super::*;
pub(super) fn overrides(object: &Value, index: Option<usize>, basic: bool) -> Value {
    let mut maps = object["material"]["maps"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    if let Some(indexed) = index.and_then(|i| object["sourceMaterials"][i.to_string()].as_object())
    {
        maps.extend(indexed.clone());
    }
    if let Some(composition) = object["material"]["screen"].as_str() {
        maps.insert(
            "emissive".into(),
            serde_json::json!({"compositionId": composition}),
        );
    }
    if basic {
        let source = maps.get("emissive").or_else(|| maps.get("color")).cloned();
        maps.clear();
        if let Some(source) = source {
            maps.insert("color".into(), source.clone());
            maps.insert("emissive".into(), source);
        }
    }
    serde_json::json!({"maps": maps})
}
/// A screen emits its composition with white gain, independently of the
/// underlying finish's emission color, matching the Studio source contract.
pub(super) fn screen(
    object: &Value,
    index: Option<usize>,
    material: &mut Material,
    gpu: &mut GpuMaterial,
    basic: bool,
) {
    if basic || !object["material"]["screen"].is_string() {
        return;
    }
    let intensity = index
        .and_then(|i| object["sourceMaterialProperties"][i.to_string()].get("emissionIntensity"))
        .or_else(|| object["materialProperties"].get("emissionIntensity"))
        .map(val)
        .and_then(Value::as_f64)
        .map(|v| v as f32)
        .unwrap_or_else(|| n(&object["material"]["p"], "emissiveIntensity", 1.))
        .max(0.);
    material.emission = Vec3::splat(intensity);
    gpu.emit[..3].fill(intensity);
}
#[derive(Default)]
pub(super) struct BoundMaps {
    pub color: bool,
    pub emissive: bool,
    pub roughness: bool,
    pub metalness: bool,
}

impl DocumentSource {
    fn material_image(&self, source: &Value) -> Result<Arc<Vec<u8>>, String> {
        let id = source
            .as_str()
            .ok_or("Live layer/group material capture is not connected yet")?;
        let path = self
            .media
            .paths
            .get(id)
            .ok_or_else(|| format!("Material image is not loaded: {id}"))?;
        let mut cache = self
            .material_images
            .lock()
            .map_err(|_| "Material image cache poisoned")?;
        // The uploaded map array owns these pixels. Weak entries reuse all
        // its images without another cache of pixels or a 16-image LRU that
        // reloads every image on every frame of a larger scene.
        if let Some(pixels) = cache.get(id).and_then(std::sync::Weak::upgrade) {
            return Ok(pixels);
        }
        use std::io::Read;
        let mut bytes = vec![];
        std::fs::File::open(path)
            .map_err(|e| format!("Material image: {e}"))?
            .take(pm_scene3d::import::MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > pm_scene3d::import::MAX_BYTES {
            return Err("Material image exceeds the import byte budget".into());
        }
        let pixels = pm_scene3d::render::texture_rgba(&bytes).map_err(|e| e.to_string())?;
        cache.retain(|_, pixels| pixels.strong_count() > 0);
        cache.insert(id.into(), Arc::downgrade(&pixels));
        Ok(pixels)
    }
    pub(super) fn bind_material_maps(
        &self,
        request: &SceneRequest,
        owner: &str,
        material: &Value,
        gpu: &mut GpuMaterial,
        layers: &mut Vec<Arc<Vec<u8>>>,
        indices: &mut HashMap<(String, usize), usize>,
    ) -> Result<BoundMaps, String> {
        let mut bound = BoundMaps::default();
        for (slot, source) in material["maps"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.iter())
        {
            if source.is_null() {
                continue;
            }
            let (key, captured) = if let Some(id) = source.as_str() {
                ((format!("image:{id}"), 0), None)
            } else {
                if !matches!(slot.as_str(), "color" | "emissive") {
                    return Err("Live material sources support color and emissive maps".into());
                }
                let Some((key, pixels)) = self.captured_material(request, owner, source)? else {
                    // Pending or unreadable live footage leaves the original
                    // material slot intact, including its imported texture.
                    continue;
                };
                ((key, 0), Some(pixels))
            };
            let index = if let Some(index) = indices.get(&key) {
                *index
            } else {
                let is_captured = captured.is_some();
                let pixels = match captured {
                    Some(pixels) => pixels,
                    None => self.material_image(source)?,
                };
                let index = if let Some(existing) = layers
                    .iter()
                    .position(|layer| Arc::ptr_eq(layer, &pixels))
                {
                    existing
                } else {
                    if layers.len() >= 256 {
                        if is_captured {
                            continue;
                        }
                        return Err("Studio map array exceeds 256 layers".into());
                    }
                    let index = layers.len();
                    layers.push(pixels);
                    index
                };
                indices.insert(key, index);
                index
            } as f32;
            match slot.as_str() {
                "color" => {
                    bound.color = true;
                    gpu.maps[0] = index;
                }
                "emissive" => {
                    bound.emissive = true;
                    gpu.maps[1] = index;
                }
                "normal" => gpu.maps[3] = index,
                "roughness" => {
                    bound.roughness = true;
                    gpu.maps2[0] = index;
                }
                "metalness" => {
                    bound.metalness = true;
                    gpu.maps2[1] = index;
                }
                "ao" => gpu.maps2[2] = index,
                _ => return Err("Unknown Studio material map".into()),
            }
            if gpu.imported[5][3] > 0.5 {
                let slot = match slot.as_str() {
                    "color" => 0,
                    "emissive" => 1,
                    "roughness" => 2,
                    "metalness" => 3,
                    "normal" => 4,
                    "ao" => 5,
                    _ => unreachable!(),
                };
                // Image replacement inherits the original slot's coordinates,
                // matching textureCoordinates(original) in the source runtime.
                let mut map = gpu.physical_maps[slot];
                if map.info[0] < 0. {
                    map = pm_studio3d_engine::scene::GpuTextureMap {
                        info: [index, 0., 0., 0.],
                        u: [1., 0., 0., 0.],
                        v: [0., 1., 0., 0.],
                    };
                }
                map.info[0] = index;
                gpu.physical_maps[slot] = map;
            }
        }
        Ok(bound)
    }
}
