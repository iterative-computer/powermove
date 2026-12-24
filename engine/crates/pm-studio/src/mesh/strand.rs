//! Tapered open strands. The U tangent follows the strand for anisotropic BSDFs.
use super::*;

impl Mesh {
    /// Append a strand to an unindexed-material mesh. Points are center and radius.
    /// Projecting the previous radial axis into each tangent plane avoids flips
    /// at inflections. The duplicated seam preserves a continuous UV derivative.
    pub fn add_strand(&mut self, points: &[(Vec3, f32)], sides: usize) -> Result<(), &'static str> {
        if points.len() < 2
            || !(3..=64).contains(&sides)
            || !self.triangle_materials.is_empty()
            || !self.colors.is_empty()
            || points.iter().any(|(p, r)| {
                !r.is_finite() || *r <= 0. || !p.to_array().iter().all(|x| x.is_finite())
            })
        {
            return Err("invalid strand profile or mesh attributes");
        }
        let mut distances = vec![0.];
        for pair in points.windows(2) {
            let d = (pair[0].0 - pair[1].0).length();
            if !d.is_finite() || d <= 0. {
                return Err("degenerate strand segment");
            }
            distances.push(distances.last().unwrap() + d);
        }
        let length = *distances.last().unwrap();
        let mut axis = Vec3::ZERO;
        for (i, &(p, r)) in points.iter().enumerate() {
            let lo = i.saturating_sub(1);
            let hi = (i + 1).min(points.len() - 1);
            let mut tangent = (points[hi].0 - points[lo].0).normalize();
            if tangent == Vec3::ZERO {
                tangent = (points[hi].0 - p).normalize();
            }
            axis = axis - tangent * axis.dot(tangent);
            if axis.length() < 1e-5 {
                axis = tangent.cross(if tangent.y.abs() < 0.9 {
                    Vec3::Y
                } else {
                    v3(1., 0., 0.)
                });
            }
            axis = axis.normalize();
            let other = tangent.cross(axis);
            let slope = (points[hi].1 - points[lo].1) / (distances[hi] - distances[lo]);
            for j in 0..=sides {
                let v = j as f32 / sides as f32;
                let (sin, cos) = (v.fract() * std::f32::consts::TAU).sin_cos();
                let n = axis * cos + other * sin;
                let k = self.vertex(p + n * r, n - tangent * slope, [distances[i] / length, v]);
                if j != 0 && i != 0 {
                    let b = k - (sides + 1) as u32;
                    self.indices.extend([[b - 1, b, k], [b - 1, k, k - 1]]);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn continuous_taper_and_outward_winding() {
        let mut m = Mesh::default();
        let a = (Vec3::ZERO, 0.1);
        assert!(m.add_strand(&[a, a], 5).is_err());
        m.add_strand(&[a, (Vec3::Y, 0.06), (v3(0.1, 2., 0.), 0.01)], 5)
            .unwrap();
        assert_eq!(m.indices.len(), 20);
        for [a, b, c] in m.indices {
            let [p, q, r] = [a, b, c].map(|i| m.positions[i as usize]);
            assert!((q - p).cross(r - p).dot(m.normals[a as usize]) > 0.);
        }
        for ring in m.positions.chunks_exact(6) {
            assert_eq!(ring[0], ring[5]);
        }
        assert_eq!(m.uvs[17], [1., 1.]);
    }
}
