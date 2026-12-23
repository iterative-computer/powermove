//! Plain triangle files for printing and for other tools: binary STL and OBJ.
use alloc::string::String;
use alloc::vec::Vec;
use crate::dsl::BuiltScene;
use crate::glb::{push_f64, push_usize};
use crate::math::V3;

/// Every part's corners and triangles, in the script's own space.
fn corners(scene: &BuiltScene, part: usize) -> impl Iterator<Item = V3> + '_ {
    let p = &scene.parts[part];
    scene.meshes[p.mesh_idx].baked.positions.iter().map(|q| {
        p.transform.apply(V3::new(q[0] as f64, q[1] as f64, q[2] as f64))
    })
}

/// Binary STL in millimetres with z up, as printers expect.
pub fn stl(scene: &BuiltScene) -> Vec<u8> {
    let mut out = Vec::with_capacity(84 + 50 * scene.total_triangles);
    out.resize(80, 0);
    out.extend_from_slice(&[0; 4]);
    let mm = scene.unit_scale * 1000.0;
    let mut count = 0u32;
    for (i, part) in scene.parts.iter().enumerate() {
        let p: Vec<[f32; 3]> = corners(scene, i)
            .map(|v| [(v.x * mm) as f32, (-v.z * mm) as f32, (v.y * mm) as f32])
            .collect();
        for t in scene.meshes[part.mesh_idx].baked.indices.chunks_exact(3) {
            let q = [p[t[0] as usize], p[t[1] as usize], p[t[2] as usize]];
            let v = q.map(|c| V3::new(c[0] as f64, c[1] as f64, c[2] as f64));
            let n = (v[1] - v[0]).cross(v[2] - v[0]).normalize_or_zero().to_f32();
            for c in [n, q[0], q[1], q[2]] {
                for x in c {
                    out.extend_from_slice(&x.to_le_bytes());
                }
            }
            out.extend_from_slice(&[0; 2]);
            count += 1;
        }
    }
    out[80..84].copy_from_slice(&count.to_le_bytes());
    out
}

/// OBJ in metres with y up, one object per part.
pub fn obj(scene: &BuiltScene) -> Vec<u8> {
    let mut s = String::with_capacity(64 * scene.total_triangles);
    let mut base = 1usize;
    for (i, part) in scene.parts.iter().enumerate() {
        let baked = &scene.meshes[part.mesh_idx].baked;
        s.push_str("o ");
        s.push_str(&part.id);
        s.push_str("\nusemtl ");
        s.push_str(&scene.materials[part.material_idx].name);
        s.push('\n');
        for v in corners(scene, i) {
            s.push('v');
            for x in [v.x, v.y, v.z] {
                s.push(' ');
                push_f64(&mut s, x * scene.unit_scale);
            }
            s.push('\n');
        }
        let k = part.transform.scale;
        for n in &baked.normals {
            let n = part.transform.rot.rotate(V3::new(n[0] as f64 / k.x, n[1] as f64 / k.y, n[2] as f64 / k.z)).normalize_or_zero();
            s.push_str("vn");
            for x in [n.x, n.y, n.z] {
                s.push(' ');
                push_f64(&mut s, crate::math::fround(x * 1e4) * 1e-4);
            }
            s.push('\n');
        }
        for t in baked.indices.chunks_exact(3) {
            s.push('f');
            for &v in t {
                s.push(' ');
                push_usize(&mut s, base + v as usize);
                s.push_str("//");
                push_usize(&mut s, base + v as usize);
            }
            s.push('\n');
        }
        base += baked.positions.len();
    }
    s.into_bytes()
}
