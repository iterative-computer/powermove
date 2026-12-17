//! A pure, bounded bridge between Studio's script API and Sculta.
//! No project access, file loading, scripting language, or renderer dependency.
mod solid;
use sculta_core::{PolyMesh, math::Vec3, render, spatial};
use serde::Deserialize;
use serde_json::{Value, json};
use solid::{Solid, kernel, studio};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Part {
    id: String,
    solid: Solid,
    #[serde(default)]
    at: [f64; 3],
    on: Option<String>,
    #[serde(default)]
    floor: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    parts: Vec<Part>,
    #[serde(default)]
    bake: bool,
    preview: Option<String>,
    #[serde(default)]
    pairs: Vec<[String; 2]>,
    section: Option<f64>,
    #[serde(default)]
    features: bool,
    #[serde(default)]
    strict: bool,
}

pub struct Output {
    pub value: Value,
    pub preview: Option<Vec<u8>>,
}

pub fn evaluate(args: &Value) -> Result<Output, String> {
    if args.to_string().len() > 262144 {
        return Err("modeling request exceeds 256 KiB".into());
    }
    let req: Request = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
    std::panic::catch_unwind(|| assemble(req))
        .map_err(|_| "modeling operation failed; simplify the solid".to_string())?
}

fn assemble(req: Request) -> Result<Output, String> {
    if !(1..=64).contains(&req.parts.len()) || req.pairs.len() > 64 {
        return Err("expected 1..64 parts and at most 64 clearance pairs".into());
    }
    let mut pending = BTreeMap::new();
    for p in &req.parts {
        if p.id.len() > 64
            || !p.id.starts_with(|c: char| c.is_ascii_alphabetic())
            || !p
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            || pending.insert(p.id.as_str(), p).is_some()
        {
            return Err(format!("invalid or duplicate model ID: {}", p.id));
        }
        if p.on.is_some() && p.floor {
            return Err(format!("{}: choose floor or on", p.id));
        }
    }
    let mut meshes: BTreeMap<&str, PolyMesh> = BTreeMap::new();
    let mut facts = vec![];
    let mut sources = vec![];
    let mut triangles = 0;
    while !pending.is_empty() {
        let Some((&id, &part)) = pending
            .iter()
            .find(|(_, p)| p.on.as_deref().is_none_or(|base| meshes.contains_key(base)))
        else {
            return Err(format!(
                "missing support or placement cycle involving {}",
                pending.keys().next().unwrap()
            ));
        };
        pending.remove(id);
        let mut warnings = vec![];
        let (mut mesh, info) = part
            .solid
            .compile(&mut warnings)
            .map_err(|e| format!("{id}: {e}"))?;
        triangles += info.tris;
        if triangles > 24000 {
            return Err("split the assembly into batches of at most 24000 triangles".into());
        }
        if req.bake {
            sources.push(solid::source(&mesh));
        }
        let local = mesh.aabb();
        let mut offset = kernel(part.at);
        if let Some(base) = part.on.as_deref() {
            let other = meshes[base].aabb();
            let d = (other.min + other.max - local.min - local.max) * 0.5;
            offset += Vec3::new(d.x, d.y, other.max.z - local.min.z);
        } else if part.floor {
            offset.z -= local.min.z;
        }
        mesh.translate(offset);
        let bb = mesh.aabb();
        let mut min = studio(bb.min);
        let mut max = studio(bb.max);
        std::mem::swap(&mut min[2], &mut max[2]);
        if min
            .iter()
            .chain(max.iter())
            .any(|v| !v.is_finite() || v.abs() > 100000.)
        {
            return Err(format!("{id}: placement outside scene range"));
        }
        let mut report = json!({"id":id,"position":studio(offset),"min":min,"max":max,
            "triangles":info.tris,"volume":info.volume,"genus":info.genus,"watertight":info.watertight,"warnings":warnings});
        if let Some(y) = req.section {
            let s = spatial::section_z(&mesh, y);
            report["section"] =
                json!({"y":y,"loops":s.loops,"area":s.area,"perimeter":s.perimeter});
        }
        if req.features {
            let f = sculta_core::features::extract_features(&mesh);
            let cylinders=f.cylinders.iter().take(8).map(|c|json!({
                "kind":c.kind,"radius":c.radius,"height":c.height,
                "center":studio(Vec3::from_array(c.center)), "axis":studio(Vec3::from_array(c.axis))
            })).collect::<Vec<_>>();
            report["features"] = json!({
                "symmetry":[f.symmetry[0],f.symmetry[2],f.symmetry[1]],
                "wallThickness":f.wall_thickness,"planes":f.planes.len(),
                "cylinderCount":f.cylinders.len(),"cylinders":cylinders
            });
        }
        facts.push(report);
        meshes.insert(id, mesh);
    }
    let mut contacts = vec![];
    for (&id, a) in &meshes {
        for (&other, b) in &meshes {
            if id >= other {
                continue;
            }
            let (kind, _) = spatial::classify_contact(a, b, 0.001, None);
            if req.strict && kind == sculta_core::ContactKind::Intersecting {
                return Err(format!("{id} intersects {other}"));
            }
            if kind != sculta_core::ContactKind::Disjoint {
                contacts.push(json!({"a":id,"b":other,"kind":kind.as_str()}));
            }
        }
    }
    let mut clearances = vec![];
    for [a, b] in req.pairs {
        let get = |id: &str| meshes.get(id).ok_or_else(|| format!("unknown part {id}"));
        let c = spatial::clearance(get(&a)?, get(&b)?);
        clearances.push(json!({"a":a,"b":b,"distance":c.min_distance,"intersecting":c.intersecting,
            "pointA":studio(Vec3::from_array(c.closest_a)),"pointB":studio(Vec3::from_array(c.closest_b))}));
    }
    let preview = if let Some(view) = req.preview {
        let mut all = PolyMesh::new();
        for m in meshes.values() {
            all.append_mesh(m);
        }
        Some(render::render_view_png_bytes(&all, 640, &view)?)
    } else {
        None
    };
    let value = json!({"report":{"parts":facts,"contacts":contacts,"clearances":clearances},"sources":sources});
    Ok(Output { value, preview })
}
