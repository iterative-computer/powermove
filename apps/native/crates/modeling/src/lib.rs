//! Studio modeling kernel wrapper over `pm-modeling-core`.
//! Supports both the typed JSON assembly schema (used by `pm.scene.build/inspect/preview`)
//! and the ultra-compact `.pmm` parametric DSL (`{"script": "..."}`).
pub mod round;

use pm_modeling_core::{
    boolean::{self, BoolMode},
    dsl, edit,
    generate::{self, Profile},
    material::Material,
    math::{Quat, Transform, V3},
    mesh::Mesh,
    preview::{PreviewItem, render_preview_png},
    spatial::{self, Surface},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, String>;
const MAX_PART_TRIS_JSON: usize = 250_000;
const MAX_TOTAL_TRIS_JSON: usize = 1_000_000;
type Point = [f64; 3];

fn segments() -> usize { 32 }
fn one() -> usize { 1 }
fn positive(v: f64) -> Result<f64> {
    if !(0.000001..=100000.0).contains(&v) {
        return Err("dimension outside 0.000001..100000".into());
    }
    Ok(v)
}
fn count(n: usize) -> Result<usize> {
    if !(3..=128).contains(&n) {
        return Err("expected 3..128 segments".into());
    }
    Ok(n)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum Shape {
    Box { size: Point },
    Cylinder { radius: f64, height: f64, #[serde(default = "segments")] segments: usize },
    Cone { #[serde(rename = "radiusBottom")] radius_bottom: f64, #[serde(rename = "radiusTop", default)] radius_top: f64, height: f64, #[serde(default = "segments")] segments: usize },
    Sphere { radius: f64, #[serde(default = "segments")] segments: usize },
    Capsule { radius: f64, height: f64, #[serde(default = "segments")] segments: usize },
    Torus { #[serde(rename = "majorRadius")] major_radius: f64, #[serde(rename = "minorRadius")] minor_radius: f64, #[serde(default = "segments")] segments: usize, #[serde(default = "segments", rename = "tubeSegments")] tube_segments: usize },
    Ring { #[serde(rename = "outerRadius")] outer_radius: f64, #[serde(rename = "innerRadius")] inner_radius: f64, height: f64, #[serde(default = "segments")] segments: usize, #[serde(default)] bevel: f64 },
    Revolve { profile: Profile, #[serde(default = "segments")] segments: usize },
    Loft { sections: Vec<(f64, Profile)> },
    Sweep { profile: Profile, path: Vec<Point> },
    Tube { radius: f64, path: Vec<Point>, #[serde(default = "segments")] segments: usize },
    Plate { outer: Profile, height: f64, #[serde(default)] holes: Vec<Profile> },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Op {
    Bevel { edges: String, width: f64, #[serde(default = "one")] segments: usize },
    Inset { faces: String, amount: f64, #[serde(default)] depth: f64 },
    Extrude { faces: String, distance: f64 },
    Shell { thickness: f64, #[serde(default, rename = "openTop")] open_top: bool },
    Boolean { mode: Mode, tool: Shape, #[serde(default)] at: Point, #[serde(default)] rotation: Point },
    Array { count: usize, step: Point },
    Radial { count: usize, radius: f64 },
    Subdivide,
    Simplify { ratio: f64 },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Mode { Cut, Union, Intersect }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Solid {
    shape: Shape,
    #[serde(default)]
    ops: Vec<Op>,
    #[serde(default)]
    unwrap: bool,
    #[serde(default)]
    smooth: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Part {
    id: String,
    solid: Solid,
    #[serde(default)]
    at: Point,
    #[serde(default)]
    rotation: Point,
    #[serde(default)]
    scale: Option<Point>,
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

impl Shape {
    fn make(&self) -> Result<Mesh> {
        let m = match self {
            Shape::Box { size } => {
                for &v in size { positive(v)?; }
                generate::sharp_box(V3::from(*size))?
            }
            Shape::Cylinder { radius, height, segments } => {
                generate::frustum(positive(*radius)?, positive(*radius)?, positive(*height)?, count(*segments)?)?
            }
            Shape::Cone { radius_bottom, radius_top, height, segments } => {
                generate::frustum(*radius_bottom, *radius_top, positive(*height)?, count(*segments)?)?
            }
            Shape::Sphere { radius, segments } => generate::sphere(positive(*radius)?, count(*segments)?)?,
            Shape::Capsule { radius, height, segments } => generate::capsule(positive(*radius)?, positive(*height)?, count(*segments)?)?,
            Shape::Torus { major_radius, minor_radius, segments, tube_segments } => {
                generate::torus(positive(*major_radius)?, positive(*minor_radius)?, count(*segments)?, count(*tube_segments)?)?
            }
            Shape::Ring { outer_radius, inner_radius, height, segments, bevel } => {
                generate::ring(positive(*outer_radius)?, positive(*inner_radius)?, positive(*height)?, count(*segments)?, *bevel)?
            }
            Shape::Revolve { profile, segments } => generate::revolve(profile, count(*segments)?)?,
            Shape::Loft { sections } => generate::loft(sections)?,
            Shape::Sweep { profile, path } => {
                let pts: Vec<V3> = path.iter().copied().map(V3::from).collect();
                generate::sweep(profile, &pts, 128, false)?
            }
            Shape::Tube { radius, path, segments } => {
                let pts: Vec<V3> = path.iter().copied().map(V3::from).collect();
                generate::tube(&pts, positive(*radius)?, count(*segments)?, false)?
            }
            Shape::Plate { outer, height, holes } => generate::extrude_plate(outer, holes, positive(*height)?)?,
        };
        m.budget()?;
        Ok(m)
    }
}

impl Solid {
    fn compile(&self, warnings: &mut Vec<String>) -> Result<Mesh> {
        if self.ops.len() > 256 {
            return Err("at most 256 modifiers".into());
        }
        if self.smooth.is_some_and(|a| !(0.0..=180.0).contains(&a)) {
            return Err("smooth angle must be 0..180 degrees".into());
        }
        let mut m = self.shape.make()?;
        for (index, op) in self.ops.iter().enumerate() {
            let apply = || -> Result<Mesh> {
                match op {
                    Op::Bevel { edges, width, segments } => {
                        if !matches!(
                            edges.as_str(),
                            "vertical" | "horizontal" | "all" | "sharp" | "seam" | "top_rim" | "bottom_rim" | "outer_rim"
                        ) || !(1..=8).contains(segments)
                        {
                            return Err("invalid bevel selection or segment count".into());
                        }
                        let r = positive(*width)?;
                        if index == 0
                            && let Shape::Box { size } = self.shape
                        {
                            return Ok(generate::cuboid(V3::from(size), edges, r, *segments)?);
                        }
                        Ok(boolean::bevel(&m, edges, r, *segments)?)
                    }
                    Op::Inset { faces, amount, depth } => Ok(edit::relief(&m, faces, positive(*amount)?, *depth)?),
                    Op::Extrude { faces, distance } => Ok(edit::relief(&m, faces, 0.0, *distance)?),
                    Op::Shell { thickness, open_top } => Ok(edit::shell(&m, positive(*thickness)?, *open_top)?),
                    Op::Boolean { mode, tool, at, rotation } => {
                        let mut cutter = tool.make()?;
                        cutter.transform(Transform {
                            pos: V3::from(*at),
                            rot: Quat::from_euler_deg(*rotation),
                            scale: V3::ONE,
                        });
                        cutter.budget()?;
                        let bm = match mode {
                            Mode::Cut => BoolMode::Cut,
                            Mode::Union => BoolMode::Union,
                            Mode::Intersect => BoolMode::Intersect,
                        };
                        Ok(boolean::combine(&m, &cutter, bm)?)
                    }
                    Op::Array { count, step } => {
                        if *count > 128 || *count * m.tri_count_estimate() > 8192 {
                            return Err("pattern requires 1..128 copies within the triangle budget".into());
                        }
                        Ok(edit::pattern(&m, *count, V3::from(*step), false)?)
                    }
                    Op::Radial { count, radius } => {
                        if *count > 128 || *count * m.tri_count_estimate() > 8192 {
                            return Err("pattern requires 1..128 copies within the triangle budget".into());
                        }
                        Ok(edit::pattern(&m, *count, V3::new(positive(*radius)?, 0.0, 0.0), true)?)
                    }
                    Op::Subdivide => Ok(edit::subdivide(&m)?),
                    Op::Simplify { ratio } => Ok(edit::simplify(&m, *ratio)?),
                }
            };
            let next = apply().map_err(|e| format!("modifier {}: {e}", index + 1))?;
            if next.tri_count_estimate() > MAX_PART_TRIS_JSON {
                return Err("part exceeds triangle budget".into());
            }
            next.budget()?;
            if let Op::Simplify { ratio } = op {
                let target = m.tri_count_estimate() as f64 * ratio;
                if next.face_count() as f64 > target + 1.0 {
                    warnings.push("simplification stopped to preserve topology".into());
                }
            }
            m = next;
        }
        Ok(m)
    }
}

pub fn evaluate(args: &Value) -> Result<Output> {
    if args.to_string().len() > 2 * 1024 * 1024 {
        return Err("modeling request exceeds 2 MiB".into());
    }
    std::panic::catch_unwind(|| run(args))
        .map_err(|_| "modeling operation failed; simplify the solid".to_string())?
}

fn run(args: &Value) -> Result<Output> {
    // Fast path: ultra-compact `.pmm` DSL script!
    if let Some(script) = args.get("script").and_then(|v| v.as_str()) {
        let strict = args.get("strict").and_then(|v| v.as_bool()).unwrap_or(false);
        let preview_view = args.get("preview").and_then(|v| v.as_str());
        let bake = args.get("bake").and_then(|v| v.as_bool()).unwrap_or(false);
        let scene = dsl::eval_dsl(script, strict)?;
        let preview = preview_view
            .map(|v| scene.preview_png(v, 640))
            .transpose()?;
        let parts: Vec<Value> = scene
            .parts
            .iter()
            .map(|p| {
                json!({
                    "id": p.id,
                    "position": (p.transform.pos * scene.unit_scale).to_array(),
                    "min": (p.world_aabb.min * scene.unit_scale).to_array(),
                    "max": (p.world_aabb.max * scene.unit_scale).to_array(),
                    "triangles": p.triangles,
                    "volume": p.volume,
                    "genus": p.genus,
                    "watertight": p.watertight,
                    "warnings": []
                })
            })
            .collect();
        let sources: Vec<Value> = if bake {
            scene
                .parts
                .iter()
                .map(|p| {
                    let b = &scene.meshes[p.mesh_idx].baked;
                    let positions: Vec<f32> = b.positions.iter().flat_map(|v| *v).collect();
                    let normals: Vec<f32> = b.normals.iter().flat_map(|v| *v).collect();
                    json!({"mesh": {"positions": positions, "normals": normals, "indices": b.indices}})
                })
                .collect()
        } else {
            vec![]
        };
        let value = json!({
            "report": {
                "parts": parts,
                "contacts": [],
                "clearances": [],
                "summary": serde_json::from_str::<Value>(&scene.to_report_json()).unwrap_or(Value::Null)
            },
            "sources": sources
        });
        return Ok(Output { value, preview });
    }

    let req: Request = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
    assemble(req)
}

fn assemble(req: Request) -> Result<Output> {
    if !(1..=2048).contains(&req.parts.len()) || req.pairs.len() > 256 {
        return Err("expected 1..2048 parts and at most 256 clearance pairs".into());
    }
    let mut pending = BTreeMap::new();
    for p in &req.parts {
        if p.id.len() > 64
            || !p.id.starts_with(|c: char| c.is_ascii_alphabetic())
            || !p.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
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
    let mut triangles = 0usize;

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

        let mut mesh = part.solid.compile(&mut warnings).map_err(|e| format!("{id}: {e}"))?;
        let rot = Quat::from_euler_deg(part.rotation);
        let scale = part.scale.map(V3::from).unwrap_or(V3::ONE);
        if !rot.is_identity() || (scale - V3::ONE).len_sq() > 1e-24 {
            mesh.transform(Transform { pos: V3::ZERO, rot, scale });
        }
        let bb = mesh.bounds();
        let mut offset = V3::from(part.at);
        if let Some(base) = part.on.as_deref() {
            let sbb = meshes[base].bounds();
            let d = (sbb.min + sbb.max - bb.min - bb.max) * 0.5;
            offset += V3::new(d.x, sbb.max.y - bb.min.y, d.z);
        } else if part.floor {
            offset.y -= bb.min.y;
        }
        let min = bb.min + offset;
        let max = bb.max + offset;
        if !min.is_finite() || !max.is_finite() || min.abs().max(max.abs()).max_elem() > 100000.0 {
            return Err(format!("{id}: placement outside scene range"));
        }
        triangles += mesh.tri_count_estimate();
        if triangles > MAX_TOTAL_TRIS_JSON {
            return Err("assembly exceeds 1,000,000 triangles".into());
        }
        let mut surface = Surface::new(mesh, true).map_err(|e| format!("{id}: {e}"))?;
        if req.bake {
            let baked = surface.mesh.bake_compact(
                &surface.tris,
                part.solid.smooth.unwrap_or(40.0),
                part.solid.unwrap,
            );
            let positions: Vec<f64> = baked.positions.iter().flat_map(|v| [v[0] as f64, v[1] as f64, v[2] as f64]).collect();
            let normals: Vec<f64> = baked.normals.iter().flat_map(|v| [v[0] as f64, v[1] as f64, v[2] as f64]).collect();
            let mut mjson = json!({"positions": positions, "normals": normals, "indices": baked.indices});
            if part.solid.unwrap {
                let uvs: Vec<f64> = baked.uvs.iter().flat_map(|v| [v[0] as f64, v[1] as f64]).collect();
                mjson["uvs"] = json!(uvs);
            }
            sources.push(json!({"mesh": mjson}));
        }
        surface.translate(offset);
        let mut report = json!({
            "id": id, "position": offset.to_array(), "min": min.to_array(), "max": max.to_array(),
            "triangles": surface.tris.len(), "volume": surface.volume, "genus": surface.genus,
            "watertight": true, "warnings": warnings
        });
        if let Some(y) = req.section {
            let sec = spatial::section(&surface, y);
            report["section"] = json!({"y": sec.y, "loops": sec.loops, "area": sec.area, "perimeter": sec.perimeter});
        }
        if req.features {
            let feat = spatial::features(&surface);
            let cyls: Vec<Value> = feat.cylinders.into_iter().map(|c| {
                json!({"center": c.center, "axis": c.axis, "radius": c.radius, "height": c.height, "kind": c.kind})
            }).collect();
            let wt = feat.wall_thickness.map(|w| {
                json!({"min": w.min, "p01": w.p01, "median": w.median, "samples": w.samples})
            });
            report["features"] = json!({
                "planes": feat.planes, "cylinders": cyls, "cylinderCount": feat.cylinder_count,
                "symmetry": feat.symmetry, "wallThickness": wt
            });
        }
        facts.push(report);
        meshes.insert(id, surface);
    }

    let keys: Vec<&str> = meshes.keys().copied().collect();
    let mut contacts = vec![];
    for i in 0..keys.len() {
        for j in (i + 1)..keys.len() {
            let id = keys[i];
            let other = keys[j];
            let mut a = meshes.remove(id).unwrap();
            let mut b = meshes.remove(other).unwrap();
            let cmp = a.compare(&mut b, false);
            meshes.insert(id, a);
            meshes.insert(other, b);
            if let Some(c) = cmp? {
                if c.overlap && req.strict {
                    return Err(format!("{id} intersects {other}"));
                }
                contacts.push(json!({"a": id, "b": other, "kind": c.kind()}));
            }
        }
    }
    let mut clearances = vec![];
    for [a_id, b_id] in req.pairs {
        if a_id == b_id {
            return Err(format!("clearance needs two different parts, got {a_id} twice"));
        }
        if !meshes.contains_key(a_id.as_str()) {
            return Err(format!("unknown part {a_id}"));
        }
        if !meshes.contains_key(b_id.as_str()) {
            return Err(format!("unknown part {b_id}"));
        }
        let mut a = meshes.remove(a_id.as_str()).unwrap();
        let mut b = meshes.remove(b_id.as_str()).unwrap();
        let cmp = a.compare(&mut b, true);
        meshes.insert(keys[keys.iter().position(|&k| k == a_id).unwrap()], a);
        meshes.insert(keys[keys.iter().position(|&k| k == b_id).unwrap()], b);
        let c = cmp?.ok_or("could not measure clearance")?;
        clearances.push(json!({
            "a": a_id, "b": b_id, "distance": c.d2.sqrt(),
            "intersecting": c.overlap, "pointA": c.a.to_array(), "pointB": c.b.to_array()
        }));
    }

    let preview = if let Some(view) = req.preview.as_deref() {
        let palette = [
            Material::from_srgb("p0", [110, 160, 200], 0.0, 0.45),
            Material::from_srgb("p1", [222, 155, 86], 0.0, 0.45),
            Material::from_srgb("p2", [104, 176, 148], 0.0, 0.45),
            Material::from_srgb("p3", [165, 152, 193], 0.0, 0.45),
        ];
        let baked_list: Vec<_> = meshes.values().map(|s| s.mesh.bake_compact(&s.tris, 40.0, false)).collect();
        let items: Vec<PreviewItem<'_>> = baked_list
            .iter()
            .enumerate()
            .map(|(i, b)| PreviewItem {
                mesh: b,
                transform: Transform::default(),
                material: &palette[i % 4],
            })
            .collect();
        Some(render_preview_png(&items, view, 640)?)
    } else {
        None
    };

    let value = json!({"report": {"parts": facts, "contacts": contacts, "clearances": clearances}, "sources": sources});
    Ok(Output { value, preview })
}
