//! Typed operations only. No Sculta language evaluator, external paths or I/O.
use sculta_core::{
    EdgeSelector, FaceSelector, MeshInvariants, PolyMesh,
    boolean::{self, BoolOp},
    math::Vec3,
    ops, primitives as prim,
};
use serde::Deserialize;
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, String>;
type Point = [f64; 3];
type Profile = Vec<(f64, f64)>;
const MAX: usize = 8192;

// Powermove is Y-up. Rotate into the kernel's right-handed Z-up space.
pub fn kernel([x, y, z]: Point) -> Vec3 {
    Vec3::new(x, -z, y)
}
pub fn studio(p: Vec3) -> Point {
    [p.x, p.z, -p.y]
}
fn segments() -> usize {
    32
}
fn positive(v: f64) -> Result<f64> {
    if !(0.000001..=100000.).contains(&v) {
        return Err("dimension outside 0.000001..100000".into());
    }
    Ok(v)
}
fn count(n: usize) -> Result<usize> {
    if !(3..=96).contains(&n) {
        return Err("expected 3..96 segments".into());
    }
    Ok(n)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum Shape {
    Box {
        size: Point,
    },
    Cylinder {
        radius: f64,
        height: f64,
        #[serde(default = "segments")]
        segments: usize,
    },
    Sphere {
        radius: f64,
        #[serde(default = "segments")]
        segments: usize,
    },
    Revolve {
        profile: Profile,
        #[serde(default = "segments")]
        segments: usize,
    },
    Loft {
        sections: Vec<(f64, Profile)>,
    },
    Sweep {
        profile: Profile,
        path: Vec<Point>,
    },
    Tube {
        radius: f64,
        path: Vec<Point>,
        #[serde(default = "segments")]
        segments: usize,
    },
}

impl Shape {
    fn make(&self, id: u32) -> Result<PolyMesh> {
        let m = match self {
            Self::Box { size: [x, y, z] } => {
                prim::make_box(positive(*x)?, positive(*z)?, positive(*y)?, id)
            }
            Self::Cylinder {
                radius,
                height,
                segments,
            } => prim::make_cylinder(
                positive(*radius)?,
                positive(*height)?,
                count(*segments)?,
                id,
            ),
            Self::Sphere { radius, segments } => prim::make_sphere(
                positive(*radius)?,
                count(*segments)?,
                (*segments / 2).max(3),
                id,
            ),
            Self::Revolve { profile, segments } if profile.len() <= 64 => {
                prim::make_revolve(profile, count(*segments)?, id)?
            }
            Self::Loft { sections }
                if sections.len() <= 32 && sections.iter().all(|(_, p)| p.len() <= 64) =>
            {
                prim::make_loft(sections, 32, id)?
            }
            Self::Sweep { profile, path } if profile.len() <= 64 && path.len() <= 64 => {
                prim::make_sweep(
                    profile,
                    &path.iter().copied().map(kernel).collect::<Vec<_>>(),
                    false,
                    id,
                )?
            }
            Self::Tube {
                radius,
                path,
                segments,
            } if path.len() <= 64 => prim::make_tube(
                &path.iter().copied().map(kernel).collect::<Vec<_>>(),
                positive(*radius)?,
                count(*segments)?,
                false,
                id,
            )?,
            _ => return Err("use at most 64 points and 32 loft sections".into()),
        };
        budget(&m)?;
        Ok(m)
    }
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Op {
    Bevel {
        edges: String,
        width: f64,
        #[serde(default = "one")]
        segments: usize,
    },
    Inset {
        faces: String,
        amount: f64,
        #[serde(default)]
        depth: f64,
    },
    Extrude {
        faces: String,
        distance: f64,
    },
    Shell {
        thickness: f64,
        #[serde(default, rename = "openTop")]
        open_top: bool,
    },
    Boolean {
        mode: Mode,
        tool: Shape,
        #[serde(default)]
        at: Point,
        #[serde(default)]
        rotation: Point,
    },
    Array {
        count: usize,
        step: Point,
    },
    Radial {
        count: usize,
        radius: f64,
    },
    Subdivide,
    Simplify {
        ratio: f64,
    },
}
fn one() -> usize {
    1
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Mode {
    Cut,
    Union,
    Intersect,
}

fn budget(m: &PolyMesh) -> Result<()> {
    if m.faces.is_empty()
        || m.verts.len() > MAX
        || m.faces
            .iter()
            .map(|f| f.verts.len().saturating_sub(2))
            .sum::<usize>()
            > MAX
        || m.verts.iter().any(|v| {
            v.to_array()
                .iter()
                .any(|x| !x.is_finite() || x.abs() > 100000.)
        })
    {
        return Err("empty solid or geometry outside 8192 triangles / ±100000 units".into());
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Solid {
    shape: Shape,
    #[serde(default)]
    ops: Vec<Op>,
    #[serde(default)]
    unwrap: bool,
    #[serde(default)]
    smooth: Option<f64>,
}

impl Op {
    fn apply(&self, m: &PolyMesh, id: u32, warnings: &mut Vec<String>) -> Result<PolyMesh> {
        let result = match self {
            Op::Bevel {
                edges,
                width,
                segments,
            } => {
                if !(1..=8).contains(segments) || m.faces.len() > 2048 {
                    return Err("bevel requires 1..8 segments and at most 2048 faces".into());
                }
                let (mesh, warning) = ops::bevel_edges_with_warning(
                    m,
                    &EdgeSelector::parse_simple(edges)?,
                    positive(*width)?,
                    *segments,
                    id,
                )?;
                warnings.extend(warning);
                mesh
            }
            Op::Inset {
                faces,
                amount,
                depth,
            } => ops::inset_faces(
                m,
                &FaceSelector::parse_simple(faces)?,
                positive(*amount)?,
                *depth,
                id,
            )?,
            Op::Extrude { faces, distance } => {
                ops::extrude_faces(m, &FaceSelector::parse_simple(faces)?, *distance, None, id)?
            }
            Op::Shell {
                thickness,
                open_top,
            } => ops::shell_solid(m, positive(*thickness)?, *open_top, id)?,
            Op::Boolean {
                mode,
                tool,
                at,
                rotation: [x, y, z],
            } => {
                let mut cutter = tool.make(id)?;
                if cutter.faces.len().saturating_mul(m.faces.len()) > 2_000_000 {
                    return Err("boolean pair too complex".into());
                }
                cutter.rotate_deg(*x, -*z, *y);
                cutter.translate(kernel(*at));
                let kind = match mode {
                    Mode::Cut => BoolOp::Difference,
                    Mode::Union => BoolOp::Union,
                    Mode::Intersect => BoolOp::Intersect,
                };
                let (mesh, nudges) = boolean::with_tool_nudge_report(|| {
                    boolean::boolean_op(m, &cutter, kind, None, id)
                })?;
                if nudges.iter().any(|n| n.kind.perturbs_result()) {
                    return Err("approximate boolean rejected; adjust the tool offset".into());
                }
                mesh
            }
            Op::Array { count, step } => {
                if !(1..=128).contains(count) {
                    return Err("array count must be 1..128".into());
                }
                ops::array_linear_bounded(m, *count, kernel(*step), false, MAX, id)?
            }
            Op::Radial { count, radius } => {
                if !(1..=128).contains(count) {
                    return Err("radial count must be 1..128".into());
                }
                ops::array_radial_ex_bounded(m, *count, positive(*radius)?, 'z', false, MAX, id)?
            }
            Op::Subdivide => ops::subsurf_catmull_clark(m, 1, id),
            Op::Simplify { ratio } => ops::decimate_mesh(m, *ratio, None, id)?,
        };
        budget(&result)?;
        Ok(result)
    }
}

impl Solid {
    pub fn compile(&self, warnings: &mut Vec<String>) -> Result<(PolyMesh, MeshInvariants)> {
        if self.ops.len() > 24 {
            return Err("at most 24 modifiers".into());
        }
        let mut m = self.shape.make(1)?;
        for (index, op) in self.ops.iter().enumerate() {
            m = op
                .apply(&m, index as u32 + 2, warnings)
                .map_err(|e| format!("modifier {}: {e}", index + 1))?;
        }
        let facts = MeshInvariants::compute(&m);
        if !facts.is_valid_solid() || facts.degenerate_faces != 0 {
            return Err(format!("invalid solid: {}", facts.summary_line("result")));
        }
        if !matches!(
            boolean::check_self_intersections(&m, 2_000_000),
            boolean::OverlapCheck::Clear
        ) {
            return Err("self-intersection detected or validation budget exceeded".into());
        }
        if let Some(angle) = self.smooth {
            if !(0.0..=180.).contains(&angle) {
                return Err("smooth angle must be 0..180 degrees".into());
            }
            m.smooth_angle_deg = Some(angle);
        }
        if self.unwrap {
            sculta_core::uv::unwrap_lscm(&mut m, 60., 0.01)?;
        }
        Ok((m, facts))
    }
}

// Split face corners so hard edges and UV seams survive the indexed mesh bridge.
pub fn source(m: &PolyMesh) -> Value {
    let normals = m.compute_corner_normals();
    let mut positions = vec![];
    let mut shading = vec![];
    let mut indices = vec![];
    let mut uvs = vec![];
    for (i, face) in m.faces.iter().enumerate() {
        let start = positions.len() / 3;
        for &vertex in &face.verts {
            positions.extend(studio(m.verts[vertex]));
        }
        for &n in &normals[i] {
            shading.extend(studio(n).map(|x| x.clamp(-1., 1.)));
        }
        for uv in &face.uvs {
            uvs.extend_from_slice(uv);
        }
        for tri in m.triangulate_face_corners(i) {
            indices.extend(tri.map(|j| start + j));
        }
    }
    let mut mesh = json!({"positions":positions,"normals":shading,"indices":indices});
    if !uvs.is_empty() {
        mesh["uvs"] = json!(uvs);
    }
    json!({"mesh":mesh})
}
