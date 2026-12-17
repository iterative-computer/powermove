//! Orthographic depth-buffer preview of validated assembly geometry.
use crate::{Result, V, mesh::bounds, spatial::Surface};
const SIZE: usize = 640;
pub fn png(surfaces: Vec<&Surface>, view: &str) -> Result<Vec<u8>> {
    let mut pixels = vec![241u8; SIZE * SIZE * 3];
    let mut depth = vec![f64::NEG_INFINITY; SIZE * SIZE];
    let views = if view == "quad" {
        vec!["front", "right", "top", "iso"]
    } else {
        vec![view]
    };
    let size = if views.len() == 4 { SIZE / 2 } else { SIZE };
    for (idx, view) in views.into_iter().enumerate() {
        let z = match view {
            "front" => V::Z,
            "right" => V::X,
            "left" => -V::X,
            "top" => V::Y,
            "back" => -V::Z,
            "iso" => V::new(0.72, 0.58, 1.).normalize(),
            _ => return Err("unknown preview view".into()),
        };
        let x = if z == V::Y {
            V::X
        } else {
            V::Y.cross(z).normalize()
        };
        let y = x.cross(z);
        let project = |p: V| V::new(p.dot(x), p.dot(y), p.dot(z));
        let (min, max) = bounds(
            &surfaces
                .iter()
                .flat_map(|s| s.mesh.p.iter().copied().map(project))
                .collect::<Vec<_>>(),
        );
        let scale = 0.87 * size as f64 / (max.x - min.x).max(max.y - min.y);
        let offset = size as f64 * V::new((idx % 2) as f64 + 0.5, (idx / 2) as f64 + 0.5, 0.)
            - (min + max) * scale * 0.5;
        let mut budget = 100_000_000;
        for (part, s) in surfaces.iter().enumerate() {
            for i in 0..s.tris.len() {
                let t = s.tri(i).map(|p| project(p) * scale + offset);
                let [a, b, c] = t;
                let u = b - a;
                let v = c - a;
                let n = u.cross(v);
                if n.z >= -1e-10 {
                    continue;
                }
                let light = 0.48 + 0.52 * n.normalize().dot(V::new(0.48, 0.68, -0.55)).max(0.);
                let base = [
                    [110., 160., 200.],
                    [222., 155., 86.],
                    [104., 176., 148.],
                    [165., 152., 193.],
                ][part % 4];
                let rgb = base.map(|c| (c * light) as u8);
                let (l, h) = bounds(&t);
                for row in l.y as usize..=(h.y as usize).min(SIZE - 1) {
                    for col in l.x as usize..=(h.x as usize).min(SIZE - 1) {
                        budget -= 1;
                        if budget < 0 {
                            return Err("preview exceeds raster budget".into());
                        }
                        let d = V::new(col as f64 + 0.5, row as f64 + 0.5, 0.) - a;
                        let p = d.cross(v).z / n.z;
                        let q = u.cross(d).z / n.z;
                        if p < 0. || q < 0. || p + q > 1. {
                            continue;
                        }
                        let z = a.z + p * u.z + q * v.z;
                        let j = row * SIZE + col;
                        if z > depth[j] {
                            depth[j] = z;
                            pixels[j * 3..j * 3 + 3].copy_from_slice(&rgb)
                        }
                    }
                }
            }
        }
    }
    let mut bytes = vec![];
    {
        let mut encoder = png::Encoder::new(&mut bytes, SIZE as u32, SIZE as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder
            .write_header()
            .and_then(|mut w| w.write_image_data(&pixels))
            .map_err(|e| e.to_string())?;
    }
    Ok(bytes)
}
