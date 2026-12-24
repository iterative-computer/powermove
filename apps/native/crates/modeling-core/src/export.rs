//! Plain triangle files for printing and for other tools: binary STL, OBJ and 3MF.
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use crate::dsl::BuiltScene;
use crate::glb::{push_f64, push_usize};
use crate::math::{V3, fround, scramble};
use crate::preview::{crc32, deflate};

/// Every part's corners and triangles, in the script's own space.
fn corners(scene: &BuiltScene, part: usize) -> impl Iterator<Item = V3> + '_ {
    let p = &scene.parts[part];
    scene.meshes[p.mesh_idx].baked.positions.iter().map(|q| {
        p.transform.apply(V3::new(q[0] as f64, q[1] as f64, q[2] as f64))
    })
}

/// Every part's triangles, facing outward: a mirrored part turns them around.
fn triangles(scene: &BuiltScene, part: usize) -> impl Iterator<Item = [u32; 3]> + '_ {
    let p = &scene.parts[part];
    let k = p.transform.scale;
    let mirrored = k.x * k.y * k.z < 0.0;
    scene.meshes[p.mesh_idx].baked.indices.chunks_exact(3).map(move |t| {
        if mirrored { [t[0], t[2], t[1]] } else { [t[0], t[1], t[2]] }
    })
}

/// Binary STL in millimetres with z up, as printers expect.
pub fn stl(scene: &BuiltScene) -> Vec<u8> {
    let mut out = Vec::with_capacity(84 + 50 * scene.total_triangles);
    out.resize(80, 0);
    out.extend_from_slice(&[0; 4]);
    let mm = scene.unit_scale * 1000.0;
    let mut count = 0u32;
    for i in 0..scene.parts.len() {
        let p: Vec<[f32; 3]> = corners(scene, i)
            .map(|v| [(v.x * mm) as f32, (-v.z * mm) as f32, (v.y * mm) as f32])
            .collect();
        for t in triangles(scene, i) {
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
        for t in triangles(scene, i) {
            s.push('f');
            for v in t {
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

/// 3MF in millimetres with z up. Parts keep their names and colours, and share
/// one corner wherever their faces meet, as slicers expect.
pub fn three_mf(scene: &BuiltScene) -> Vec<u8> {
    let mut s = String::with_capacity(96 * scene.total_triangles + 1024);
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?><model unit=\"millimeter\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\"><resources><basematerials id=\"1\">");
    for m in &scene.materials {
        s.push_str("<base name=\"");
        push_xml(&mut s, &m.name);
        s.push_str("\" displaycolor=\"#");
        for b in m.preview_rgb.iter().flat_map(|c| [c >> 4, c & 15]) {
            s.push(b"0123456789ABCDEF"[b as usize] as char);
        }
        s.push_str("\"/>");
    }
    s.push_str("</basematerials>");
    // Corners count as one when they round to the same 0.1 micrometre.
    let k = scene.unit_scale * 1e7;
    for (i, part) in scene.parts.iter().enumerate() {
        s.push_str("<object id=\"");
        push_usize(&mut s, i + 2);
        s.push_str("\" name=\"");
        push_xml(&mut s, &part.id);
        s.push_str("\" pid=\"1\" pindex=\"");
        push_usize(&mut s, part.material_idx);
        s.push_str("\"><mesh><vertices>");
        let baked = &scene.meshes[part.mesh_idx].baked;
        let mask = (baked.positions.len() * 2).next_power_of_two() - 1;
        let mut table = vec![u32::MAX; mask + 1];
        let mut kept: Vec<[i64; 3]> = Vec::new();
        let mut index = Vec::with_capacity(baked.positions.len());
        for v in corners(scene, i) {
            let v = [v.x, -v.z, v.y].map(|c| fround(c * k) as i64);
            let mut at = v.iter().fold(0, |h, &c| scramble(h ^ c as u64)) as usize & mask;
            while table[at] != u32::MAX && kept[table[at] as usize] != v {
                at = (at + 1) & mask;
            }
            if table[at] == u32::MAX {
                table[at] = kept.len() as u32;
                kept.push(v);
                for (name, c) in ["<vertex x=\"", "\" y=\"", "\" z=\""].into_iter().zip(v) {
                    s.push_str(name);
                    push_f64(&mut s, c as f64 * 1e-4);
                }
                s.push_str("\"/>");
            }
            index.push(table[at] as usize);
        }
        s.push_str("</vertices><triangles>");
        for t in triangles(scene, i) {
            let t = t.map(|v| index[v as usize]);
            if t[0] == t[1] || t[1] == t[2] || t[2] == t[0] {
                continue;
            }
            for (name, v) in ["<triangle v1=\"", "\" v2=\"", "\" v3=\""].into_iter().zip(t) {
                s.push_str(name);
                push_usize(&mut s, v);
            }
            s.push_str("\"/>");
        }
        s.push_str("</triangles></mesh></object>");
    }
    s.push_str("</resources><build>");
    for i in 0..scene.parts.len() {
        s.push_str("<item objectid=\"");
        push_usize(&mut s, i + 2);
        s.push_str("\"/>");
    }
    s.push_str("</build></model>");
    zip(&[
        ("[Content_Types].xml", "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"model\" ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/></Types>"),
        ("_rels/.rels", "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Target=\"/3D/3dmodel.model\" Id=\"rel0\" Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/></Relationships>"),
        ("3D/3dmodel.model", &s),
    ])
}

fn push_xml(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            c if c < ' ' => {}
            c => out.push(c),
        }
    }
}

fn zip(files: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut list = Vec::new();
    for (name, text) in files {
        let data = deflate(text.as_bytes());
        let mut head = Vec::new();
        // Version 2.0, no flags, deflate, dated 1 January 1980.
        for v in [20u16, 0, 8, 0, 33] {
            head.extend_from_slice(&v.to_le_bytes());
        }
        for v in [crc32(text.as_bytes()), data.len() as u32, text.len() as u32, name.len() as u32] {
            head.extend_from_slice(&v.to_le_bytes());
        }
        list.extend_from_slice(b"PK\x01\x02\x14\0");
        list.extend_from_slice(&head);
        list.extend_from_slice(&[0; 10]);
        list.extend_from_slice(&(out.len() as u32).to_le_bytes());
        list.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&head);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&data);
    }
    let (at, size, n) = (out.len() as u32, list.len() as u32, files.len() as u8);
    out.extend_from_slice(&list);
    out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
    out.extend_from_slice(&[n, 0, n, 0]);
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&at.to_le_bytes());
    out.extend_from_slice(&[0; 2]);
    out
}
