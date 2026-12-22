//! TEST ONLY (`yardstick` feature): writes exactly what Studio is about to
//! trace, so `engine/tools/cycles-yardstick/shot_scene.py` can rebuild a real
//! project's frame in Blender Cycles. Files stay outside the repository.
use crate::{SceneExt, extract::{SceneInput, SceneRequest, VertexAttributes}};
use pm_studio::{math::Vec3, mesh::Mesh};
use std::{collections::HashMap, fs, path::Path, sync::Arc};

/// `STUDIO_DUMP_SCENE=<dir>` writes the frame at `STUDIO_DUMP_TICKS`.
pub(crate) fn write_if_requested(input: &SceneInput, request: &SceneRequest) -> Result<(), String> {
    let Some(dir) = std::env::var_os("STUDIO_DUMP_SCENE") else { return Ok(()) };
    let wanted = std::env::var("STUDIO_DUMP_TICKS").ok().and_then(|v| v.parse::<i64>().ok());
    if wanted.is_some_and(|t| t != request.ticks) {
        return Ok(());
    }
    write(input, request, Path::new(&dir))
}

fn write(input: &SceneInput, request: &SceneRequest, dir: &Path) -> Result<(), String> {
    let io = |e: std::io::Error| format!("yardstick: {e}");
    fs::create_dir_all(dir).map_err(io)?;
    let save = |name: String, bytes: &[u8]| fs::write(dir.join(name), bytes).map_err(io);

    let mut meshes = Vec::new();
    let mut seen: HashMap<(usize, usize), usize> = HashMap::new();
    let mut instances = Vec::new();
    for part in &input.instances {
        if part.mesh.indices.is_empty() {
            continue;
        }
        let key = (
            Arc::as_ptr(&part.mesh) as usize,
            part.attributes.as_ref().map_or(0, |a| Arc::as_ptr(a) as usize),
        );
        let index = match seen.get(&key) {
            Some(&index) => index,
            None => {
                let index = meshes.len();
                seen.insert(key, index);
                save(format!("mesh-{index}.bin"), &pack(&part.mesh, part.attributes.as_deref()))?;
                meshes.push(serde_json::json!({
                    "vertices": part.mesh.positions.len(),
                    "triangles": part.mesh.indices.len(),
                    "flat": part.attributes.as_ref().is_some_and(|a| a.flat_shading),
                    "face_materials": !part.mesh.triangle_materials.is_empty(),
                }));
                index
            }
        };
        instances.push(serde_json::json!({
            "layer": part.layer, "mesh": index, "material": part.material,
            "palette": part.material_palette.as_deref(), "primary_visible": part.primary_visible,
            "world": part.world.0,
        }));
    }
    let maps = match &input.maps {
        Some(maps) => {
            for (index, layer) in maps.layers.iter().enumerate() {
                save(format!("map-{index}.rgba"), layer)?;
            }
            serde_json::json!({"width": maps.width, "height": maps.height, "layers": maps.layers.len()})
        }
        None => serde_json::Value::Null,
    };

    let mut scene = input.scene.clone();
    let mut environment = serde_json::Value::Null;
    if let Some(map) = &mut scene.world.hdri {
        save("world.f32".into(), bytemuck::cast_slice(&triples(map.pixel_slice())))?;
        environment = serde_json::json!({
            "width": map.width, "height": map.height, "rotation": map.rotation,
            "intensity": map.intensity, "visible": map.visible,
        });
    } else if let Some(sky) = scene.world.sky {
        // The same bake `World::pack_parts` uploads.
        let map = sky.bake(128, 64);
        save("world.f32".into(), bytemuck::cast_slice(&triples(map.pixel_slice())))?;
        environment = serde_json::json!({
            "width": map.width, "height": map.height, "rotation": map.rotation,
            "intensity": map.intensity, "visible": map.visible,
        });
    }
    scene.world.hdri = None;
    scene.objects.clear();
    let mut materials = input.materials.clone().unwrap_or_else(|| input.scene.gpu_materials());
    for part in &input.instances {
        if !part.mesh.colors.is_empty()
            || part.attributes.as_ref().is_some_and(|a| !a.colors.is_empty())
        {
            let slots: Vec<usize> = if let Some(p) = &part.material_palette {
                p.to_vec()
            } else if !part.mesh.triangle_materials.is_empty() {
                part.mesh.triangle_materials.clone()
            } else {
                vec![part.material]
            };
            for slot in slots {
                if let Some(m) = materials.get_mut(slot) {
                    m.policy[1] = (m.policy[1] as u32 | 16) as f32;
                }
            }
        }
    }
    let view = &input.view;
    let record = serde_json::json!({
        "width": request.width, "height": request.height, "ticks": request.ticks,
        "scene": scene, "lights": input.scene.gpu_lights(), "environment": environment,
        "materials": materials,
        "maps": maps, "meshes": meshes, "instances": instances,
        "view": {
            "basis": view.basis, "ground": view.ground, "floor_y": view.floor_y,
            "backdrop_opaque": view.backdrop_opaque, "shadows": view.shadows,
            "ambient": view.ambient, "orthographic_span": view.orthographic_span,
            "clip_planes": view.clip_planes, "iris": view.iris,
        },
    });
    save("shot.json".into(), &serde_json::to_vec(&record).map_err(|e| e.to_string())?)?;
    eprintln!("yardstick: wrote {}", dir.display());
    Ok(())
}

fn triples(values: &[Vec3]) -> Vec<[f32; 3]> {
    values.iter().map(|v| v.to_array()).collect()
}

/// positions, normals, uv, second uv, rgba color (f32), indices, face materials (u32).
fn pack(mesh: &Mesh, extra: Option<&VertexAttributes>) -> Vec<u8> {
    let count = mesh.positions.len();
    let mut out = Vec::new();
    out.extend_from_slice(bytemuck::cast_slice(&triples(&mesh.positions)));
    let mut normals = triples(&mesh.normals);
    normals.resize(count, [0.; 3]);
    out.extend_from_slice(bytemuck::cast_slice(&normals));
    let mut uvs = mesh.uvs.clone();
    uvs.resize(count, [0.; 2]);
    out.extend_from_slice(bytemuck::cast_slice(&uvs));
    let mut second = extra.map(|a| a.secondary_uvs.to_vec()).unwrap_or_default();
    let from = second.len();
    second.extend_from_slice(uvs.get(from..).unwrap_or_default());
    out.extend_from_slice(bytemuck::cast_slice(&second));
    let colors: Vec<[f32; 4]> = (0..count)
        .map(|i| {
            extra.and_then(|a| a.colors.get(i)).copied().unwrap_or_else(|| {
                mesh.colors.get(i).map_or([1.; 4], |c| [c.x, c.y, c.z, 1.])
            })
        })
        .collect();
    out.extend_from_slice(bytemuck::cast_slice(&colors));
    out.extend_from_slice(bytemuck::cast_slice(&mesh.indices));
    let faces: Vec<u32> = mesh.triangle_materials.iter().map(|&m| m as u32).collect();
    out.extend_from_slice(bytemuck::cast_slice(&faces));
    out
}

/// `STUDIO_SUBSTITUTE=<file>` replaces the traced picture with another
/// renderer's (top-down premultiplied display sRGB, RGBA8, the same size), so
/// both go through the same layers, effects, grade and output conversion.
pub(crate) fn substitute(rendered: &mut crate::service::RenderedScene, device: &wgpu::Device, queue: &wgpu::Queue, flip_y: bool) -> Result<(), String> {
    let Some(path) = std::env::var_os("STUDIO_SUBSTITUTE") else { return Ok(()) };
    let wanted = std::env::var("STUDIO_DUMP_TICKS").ok().and_then(|v| v.parse::<i64>().ok());
    if wanted.is_some_and(|t| t != rendered.request.ticks) {
        return Ok(());
    }
    let mut pixels = fs::read(&path).map_err(|e| format!("yardstick: {e}"))?;
    // The geometry group has no name of its own. A separate backdrop stays.
    let Some(layer) = rendered.layers.iter_mut().find(|l| l.layer.is_empty()) else {
        return Err("yardstick: substitution needs one combined geometry layer".into());
    };
    let size = layer.texture.size();
    let row = size.width as usize * 4;
    if pixels.len() != row * size.height as usize {
        return Err("yardstick: substitute image has the wrong size".into());
    }
    if flip_y {
        pixels = pixels.chunks_exact(row).rev().flatten().copied().collect();
    }
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("yardstick reference"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    queue.write_texture(
        texture.as_image_copy(),
        &pixels,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row as u32), rows_per_image: None },
        size,
    );
    layer.texture = texture;
    Ok(())
}

/// `STUDIO_RAW_SPP=<n>` renders a still with n unfiltered samples per pixel.
/// Use it with `STUDIO_FORCE_OIDN=1`, which turns the fast paths off.
pub(crate) fn raw_samples() -> Option<u32> {
    std::env::var("STUDIO_RAW_SPP").ok()?.parse().ok()
}
