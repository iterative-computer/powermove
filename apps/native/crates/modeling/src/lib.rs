//! Independent Studio modeling kernel. All geometry is in Y-up Studio units.
mod boolean;
mod edit;
mod generate;
mod inspect;
mod mesh;
mod preview;
mod solid;
mod spatial;
use glam::DVec3 as V;
use serde::Deserialize;
use serde_json::{Value, json};
use solid::Solid;
use spatial::Surface;

use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, String>;
const MAX: usize = 8192;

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

pub fn evaluate(args: &Value) -> Result<Output> {
    if args.to_string().len() > 262144 {
        return Err("modeling request exceeds 256 KiB".into());
    }
    let req: Request = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
    std::panic::catch_unwind(|| assemble(req))
        .map_err(|_| "modeling operation failed; simplify the solid".to_string())?
}

fn assemble(req: Request) -> Result<Output> {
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
    let mut meshes: BTreeMap<&str, Surface> = BTreeMap::new();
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

        let mesh = part
            .solid
            .compile(&mut warnings)
            .map_err(|e| format!("{id}: {e}"))?;
        let (lo, hi) = mesh::bounds(&mesh.p);
        let mut offset = V::from(part.at);
        if let Some(base) = part.on.as_deref() {
            let (a, b) = mesh::bounds(&meshes[base].mesh.p);
            let d = (a + b - lo - hi) * 0.5;
            offset += V::new(d.x, b.y - lo.y, d.z);
        } else if part.floor {
            offset.y -= lo.y
        }
        let min = lo + offset;
        let max = hi + offset;
        if !min.is_finite() || !max.is_finite() || min.abs().max(max.abs()).max_element() > 100000.
        {
            return Err(format!("{id}: placement outside scene range"));
        }
        triangles += mesh.faces.iter().map(|f| f.len() - 2).sum::<usize>();
        if triangles > 24000 {
            return Err("split assembly into batches of at most 24000 triangles".into());
        }
        let mut surface = Surface::new(mesh).map_err(|e| format!("{id}: {e}"))?;
        if req.bake {
            sources.push(surface.mesh.bake(
                &surface.tris,
                part.solid.smooth.unwrap_or(40.),
                part.solid.unwrap,
            ))
        }
        surface.translate(offset);
        let mut report = json!({
            "id": id, "position": offset.to_array(), "min": min.to_array(), "max": max.to_array(),
            "triangles": surface.tris.len(), "volume": surface.volume, "genus": surface.genus,
            "watertight": true, "warnings": warnings
        });
        if let Some(y) = req.section {
            report["section"] = inspect::section(&surface, y)
        }
        if req.features {
            report["features"] = inspect::features(&surface)
        }
        facts.push(report);
        meshes.insert(id, surface);
    }
    let mut contacts = vec![];
    for (&id, a) in &meshes {
        for (&other, b) in &meshes {
            if id >= other {
                continue;
            }
            if let Some(c) = a.compare(b, false)? {
                if c.overlap && req.strict {
                    return Err(format!("{id} intersects {other}"));
                }
                contacts.push(json!({"a":id,"b":other,"kind":c.kind()}));
            }
        }
    }
    let mut clearances = vec![];
    for [a, b] in req.pairs {
        let get = |id: &str| meshes.get(id).ok_or_else(|| format!("unknown part {id}"));
        let c = get(&a)?
            .compare(get(&b)?, true)?
            .ok_or("could not measure clearance")?;
        clearances.push(c.report(&a, &b));
    }
    let preview = req
        .preview
        .as_deref()
        .map(|view| preview::png(meshes.values().collect(), view))
        .transpose()?;
    let value = json!({"report":{"parts":facts,"contacts":contacts,"clearances":clearances},"sources":sources});
    Ok(Output { value, preview })
}
