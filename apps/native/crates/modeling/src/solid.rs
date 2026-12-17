//! Typed modeling recipes, evaluated entirely in Studio space.
use crate::{
    MAX, Result, V, boolean, edit,
    generate::{self, Profile},
    mesh::{Builder, Mesh},
};
use serde::Deserialize;
use std::f64::consts::{PI, TAU};
type Point = [f64; 3];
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
pub enum Mode {
    Cut,
    Union,
    Intersect,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Solid {
    shape: Shape,
    #[serde(default)]
    ops: Vec<Op>,
    #[serde(default)]
    pub unwrap: bool,
    #[serde(default)]
    pub smooth: Option<f64>,
}

impl Shape {
    fn make(&self) -> Result<Mesh> {
        let m = match self {
            Shape::Box { size } => {
                for &v in size {
                    positive(v)?;
                }
                generate::cuboid(V::from(*size), "all", 0., 1)?
            }
            Shape::Cylinder {
                radius,
                height,
                segments,
            } => {
                let r = positive(*radius)?;
                let h = positive(*height)? * 0.5;
                generate::revolve(&vec![(r, -h), (r, h)], count(*segments)?)?
            }
            Shape::Sphere { radius, segments } => {
                let r = positive(*radius)?;
                let n = count(*segments)?;
                let rows = (n / 2).max(3);
                let profile = (0..=rows)
                    .map(|i| {
                        let a = PI * i as f64 / rows as f64;
                        (
                            if i == 0 || i == rows { 0. } else { r * a.sin() },
                            -r * a.cos(),
                        )
                    })
                    .collect();
                generate::revolve(&profile, n)?
            }
            Shape::Revolve { profile, segments } => generate::revolve(profile, count(*segments)?)?,
            Shape::Loft { sections } => generate::loft(sections)?,
            Shape::Sweep { profile, path } => generate::sweep(profile, path, 64)?,
            Shape::Tube {
                path,
                radius,
                segments,
            } => generate::sweep(
                &generate::circle(positive(*radius)?, count(*segments)?),
                path,
                96,
            )?,
        };
        m.budget()?;
        Ok(m)
    }
}
fn pattern(m: &Mesh, n: usize, step: V, radial: bool) -> Result<Mesh> {
    if !(1..=128).contains(&n) || n * m.faces.iter().map(|f| f.len() - 2).sum::<usize>() > MAX {
        return Err("pattern requires 1..128 copies within the triangle budget".into());
    }
    let mut b = Builder::default();
    for i in 0..n {
        let a = i as f64;
        let rot = glam::DQuat::from_rotation_y(a * TAU / n as f64);
        for f in &m.faces {
            b.face(f.iter().map(|&j| {
                if radial {
                    rot * (m.p[j] + step)
                } else {
                    m.p[j] + step * a
                }
            }))
        }
    }
    Ok(b.mesh)
}
impl Solid {
    pub fn compile(&self, warnings: &mut Vec<String>) -> Result<Mesh> {
        if self.ops.len() > 24 {
            return Err("at most 24 modifiers".into());
        }
        if self.smooth.is_some_and(|a| !(0.0..=180.).contains(&a)) {
            return Err("smooth angle must be 0..180 degrees".into());
        }
        let mut m = self.shape.make()?;
        for (index, op) in self.ops.iter().enumerate() {
            let apply = || -> Result<Mesh> {
                match op {
                    Op::Bevel {
                        edges,
                        width,
                        segments,
                    } => {
                        if !matches!(
                            edges.as_str(),
                            "vertical"
                                | "horizontal"
                                | "all"
                                | "sharp"
                                | "seam"
                                | "top_rim"
                                | "bottom_rim"
                                | "outer_rim"
                        ) || !(1..=8).contains(segments)
                        {
                            return Err("invalid bevel selection or segment count".into());
                        }
                        let r = positive(*width)?;
                        if index == 0
                            && let Shape::Box { size } = self.shape
                        {
                            return generate::cuboid(size.into(), edges, r, *segments);
                        }
                        boolean::bevel(&m, edges, r, *segments)
                    }
                    Op::Inset {
                        faces,
                        amount,
                        depth,
                    } => edit::relief(&m, faces, positive(*amount)?, *depth),
                    Op::Extrude { faces, distance } => edit::relief(&m, faces, 0., *distance),
                    Op::Shell {
                        thickness,
                        open_top,
                    } => edit::shell(&m, positive(*thickness)?, *open_top),
                    Op::Boolean {
                        mode,
                        tool,
                        at,
                        rotation,
                    } => {
                        let mut cutter = tool.make()?;
                        let [x, y, z] = rotation.map(f64::to_radians);
                        let rot = glam::DQuat::from_euler(glam::EulerRot::ZYX, z, y, x);
                        for p in &mut cutter.p {
                            *p = rot * *p + V::from(*at)
                        }
                        cutter.budget()?;
                        boolean::combine(&m, &cutter, mode)
                    }
                    Op::Array { count, step } => pattern(&m, *count, V::from(*step), false),
                    Op::Radial { count, radius } => {
                        pattern(&m, *count, V::X * positive(*radius)?, true)
                    }
                    Op::Subdivide => edit::subdivide(&m),
                    Op::Simplify { ratio } => edit::simplify(&m, *ratio),
                }
            };
            let next = apply().map_err(|e| format!("modifier {}: {e}", index + 1))?;
            next.budget()?;
            if let Op::Simplify { ratio } = op {
                let target = m.faces.iter().map(|f| f.len() - 2).sum::<usize>() as f64 * ratio;
                if next.faces.len() as f64 > target + 1. {
                    warnings.push("simplification stopped to preserve topology".into())
                }
            }
            m = next;
        }
        Ok(m)
    }
}
