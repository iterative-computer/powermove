//! Streaming zero-dependency glTF 2.0 binary (.glb) exporter with:
//! - Automatic mesh instancing (shared glTF meshes across repeated/mirrored/def parts)
//! - KHR_mesh_quantization (u16 per-mesh tight-AABB positions -> <0.002mm precision, i8 normals, u16 indices)
//! - EXT_meshopt_compression (v0 vertex + v1 triangle index codec, natively decoded by Blender 5.2)
//! - Full PBR metallicRoughness + clearcoat + transmission + IOR + emissive materials
use alloc::string::String;
use alloc::vec::Vec;
use crate::material::Material;
use crate::math::{Aabb, Quat, Transform, V3, fround};
use crate::mesh::BakedMesh;
use crate::meshopt;

pub struct GlbMesh {
    pub baked: BakedMesh,
    pub material_idx: usize,
}

pub struct GlbInstance {
    pub name: String,
    pub mesh_idx: usize,
    pub transform: Transform,
}

pub struct GlbOptions {
    /// Use KHR_mesh_quantization + EXT_meshopt_compression (default true, 10x-20x smaller!).
    pub compress: bool,
    /// Global uniform scale factor (e.g. 0.001 when authoring in mm for meter-scale glTF/Blender).
    pub unit_scale: f64,
}

impl Default for GlbOptions {
    fn default() -> Self {
        Self { compress: true, unit_scale: 1.0 }
    }
}

struct BufViewMeta {
    /// Uncompressed buffer index (1 when compressed, 0 when raw)
    buffer: usize,
    byte_offset: usize,
    byte_length: usize,
    byte_stride: Option<usize>,
    target: u32,
    /// Compressed ext metadata (offset into buffer 0, compressed len, count, mode)
    ext: Option<(usize, usize, usize, usize, &'static str)>,
}

struct AccessorMeta {
    buffer_view: usize,
    component_type: u32,
    count: usize,
    kind: &'static str,
    normalized: bool,
    min: Option<[f64; 3]>,
    max: Option<[f64; 3]>,
}

struct MeshQuant {
    /// Local dequantization: `p_local = q * q_scale + q_offset`
    q_offset: V3,
    q_scale: V3,
    pos_acc: usize,
    norm_acc: usize,
    idx_acc: usize,
    mat_idx: usize,
}

// Fast minimal JSON formatting helpers (zero core::fmt / std::fmt overhead!)
#[inline(never)]
fn push_str_escaped(out: &mut String, s: &str) {
    out.push('"');
    for b in s.bytes() {
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            0..=31 => {}
            _ => out.push(b as char),
        }
    }
    out.push('"');
}

#[inline(never)]
pub fn push_usize(out: &mut String, mut v: usize) {
    if v == 0 {
        out.push('0');
        return;
    }
    let mut buf = [0u8; 24];
    let mut n = 0;
    while v > 0 {
        buf[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
    }
    while n > 0 {
        n -= 1;
        out.push(buf[n] as char);
    }
}

pub fn push_i64(out: &mut String, v: i64) {
    if v < 0 {
        out.push('-');
        push_usize(out, v.wrapping_neg() as usize);
    } else {
        push_usize(out, v as usize);
    }
}

#[inline(never)]
pub fn push_f64(out: &mut String, v: f64) {
    if !v.is_finite() {
        out.push('0');
        return;
    }
    if v.abs() < 1e-12 {
        out.push('0');
        return;
    }
    let neg = v < 0.0;
    let a = v.abs();
    // 6 decimal digits is sub-micron in meters and tiny in JSON
    let scaled = fround(a * 1_000_000.0) as u64;
    if scaled == 0 {
        out.push('0');
        return;
    }
    if neg {
        out.push('-');
    }
    let int_part = scaled / 1_000_000;
    let mut frac = scaled % 1_000_000;
    push_usize(out, int_part as usize);
    if frac > 0 {
        out.push('.');
        let mut digits = [b'0'; 6];
        for i in (0..6).rev() {
            digits[i] = b'0' + (frac % 10) as u8;
            frac /= 10;
        }
        let mut len = 6;
        while len > 0 && digits[len - 1] == b'0' {
            len -= 1;
        }
        for &d in &digits[..len] {
            out.push(d as char);
        }
    }
}

fn pad4(buf: &mut Vec<u8>) {
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

pub struct GlbStream {
    pub compress: bool,
    bin: Vec<u8>,
    virtual_off: usize,
    views: Vec<BufViewMeta>,
    accessors: Vec<AccessorMeta>,
    mesh_quants: Vec<MeshQuant>,
}

pub struct GlbChunks {
    pub json: Vec<u8>,
    pub bin: Vec<u8>,
}

impl GlbChunks {
    pub fn total_len(&self) -> usize {
        12 + 8 + self.json.len() + 8 + self.bin.len()
    }
    pub fn header_bytes(&self) -> [u8; 12] {
        let mut h = [0u8; 12];
        h[0..4].copy_from_slice(&0x4654_6C67u32.to_le_bytes());
        h[4..8].copy_from_slice(&2u32.to_le_bytes());
        h[8..12].copy_from_slice(&(self.total_len() as u32).to_le_bytes());
        h
    }
    pub fn to_vec(self) -> Vec<u8> {
        let mut glb = Vec::with_capacity(self.total_len());
        glb.extend_from_slice(&self.header_bytes());
        glb.extend_from_slice(&(self.json.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
        glb.extend_from_slice(&self.json);
        glb.extend_from_slice(&(self.bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E_4942u32.to_le_bytes());
        glb.extend_from_slice(&self.bin);
        glb
    }
}

impl GlbStream {
    pub fn new(compress: bool) -> Self {
        Self {
            compress,
            bin: Vec::with_capacity(32 * 1024),
            virtual_off: 0,
            views: Vec::with_capacity(128),
            accessors: Vec::with_capacity(128),
            mesh_quants: Vec::with_capacity(64),
        }
    }

    pub fn push_mesh(&mut self, baked: &BakedMesh, material_idx: usize) -> usize {
        let v_count = baked.positions.len();
        let i_count = baked.indices.len();
        let use_u16_idx = v_count <= 65535;
        let idx = self.mesh_quants.len();

        if self.compress {
            let mut bb = Aabb::EMPTY;
            for &p in &baked.positions {
                bb.include(V3::new(p[0] as f64, p[1] as f64, p[2] as f64));
            }
            let ext = bb.extent();
            let q_scale = V3::new(
                if ext.x > 1e-12 { ext.x } else { 1.0 },
                if ext.y > 1e-12 { ext.y } else { 1.0 },
                if ext.z > 1e-12 { ext.z } else { 1.0 },
            );
            let q_offset = bb.min;

            let mut pos_raw = Vec::with_capacity(v_count * 8);
            let mut qmin = [65535u16; 3];
            let mut qmax = [0u16; 3];
            for &p in &baked.positions {
                let qx = if ext.x > 1e-12 {
                    fround(((p[0] as f64 - q_offset.x) / ext.x * 65535.0).clamp(0.0, 65535.0)) as u16
                } else { 0 };
                let qy = if ext.y > 1e-12 {
                    fround(((p[1] as f64 - q_offset.y) / ext.y * 65535.0).clamp(0.0, 65535.0)) as u16
                } else { 0 };
                let qz = if ext.z > 1e-12 {
                    fround(((p[2] as f64 - q_offset.z) / ext.z * 65535.0).clamp(0.0, 65535.0)) as u16
                } else { 0 };
                qmin[0] = qmin[0].min(qx); qmin[1] = qmin[1].min(qy); qmin[2] = qmin[2].min(qz);
                qmax[0] = qmax[0].max(qx); qmax[1] = qmax[1].max(qy); qmax[2] = qmax[2].max(qz);
                pos_raw.extend_from_slice(&qx.to_le_bytes());
                pos_raw.extend_from_slice(&qy.to_le_bytes());
                pos_raw.extend_from_slice(&qz.to_le_bytes());
                pos_raw.extend_from_slice(&0u16.to_le_bytes());
            }
            let pos_cmp = meshopt::encode_vertex_buffer(&pos_raw, v_count, 8);
            drop(pos_raw);
            pad4(&mut self.bin);
            let c_off = self.bin.len();
            self.bin.extend_from_slice(&pos_cmp);
            let pos_bv = self.views.len();
            self.views.push(BufViewMeta {
                buffer: 1,
                byte_offset: self.virtual_off,
                byte_length: v_count * 8,
                byte_stride: Some(8),
                target: 34962,
                ext: Some((c_off, pos_cmp.len(), 8, v_count, "ATTRIBUTES")),
            });
            self.virtual_off += v_count * 8;
            let pos_acc = self.accessors.len();
            self.accessors.push(AccessorMeta {
                buffer_view: pos_bv,
                component_type: 5123,
                count: v_count,
                kind: "VEC3",
                normalized: true,
                min: Some([qmin[0] as f64 / 65535.0, qmin[1] as f64 / 65535.0, qmin[2] as f64 / 65535.0]),
                max: Some([qmax[0] as f64 / 65535.0, qmax[1] as f64 / 65535.0, qmax[2] as f64 / 65535.0]),
            });

            let mut norm_raw = Vec::with_capacity(v_count * 4);
            for &n in &baked.normals {
                // Compensate for the non-uniform position dequantization scale on the GLB
                // node: glTF transforms normals by inverse-transpose(diag(q_scale)), so
                // storing normalize(n * q_scale) restores the exact world normal on decode.
                let cn = V3::new(
                    n[0] as f64 * q_scale.x,
                    n[1] as f64 * q_scale.y,
                    n[2] as f64 * q_scale.z,
                ).normalize_or_zero();
                let nx = fround(cn.x.clamp(-1.0, 1.0) * 127.0) as i8;
                let ny = fround(cn.y.clamp(-1.0, 1.0) * 127.0) as i8;
                let nz = fround(cn.z.clamp(-1.0, 1.0) * 127.0) as i8;
                norm_raw.push(nx as u8);
                norm_raw.push(ny as u8);
                norm_raw.push(nz as u8);
                norm_raw.push(0u8);
            }
            let norm_cmp = meshopt::encode_vertex_buffer(&norm_raw, v_count, 4);
            drop(norm_raw);
            pad4(&mut self.bin);
            let nc_off = self.bin.len();
            self.bin.extend_from_slice(&norm_cmp);
            let norm_bv = self.views.len();
            self.views.push(BufViewMeta {
                buffer: 1,
                byte_offset: self.virtual_off,
                byte_length: v_count * 4,
                byte_stride: Some(4),
                target: 34962,
                ext: Some((nc_off, norm_cmp.len(), 4, v_count, "ATTRIBUTES")),
            });
            self.virtual_off += v_count * 4;
            let norm_acc = self.accessors.len();
            self.accessors.push(AccessorMeta {
                buffer_view: norm_bv,
                component_type: 5120,
                count: v_count,
                kind: "VEC3",
                normalized: true,
                min: None,
                max: None,
            });

            let idx_stride = if use_u16_idx { 2 } else { 4 };
            let idx_cmp = meshopt::encode_index_buffer(&baked.indices);
            pad4(&mut self.bin);
            let ic_off = self.bin.len();
            self.bin.extend_from_slice(&idx_cmp);
            let idx_bv = self.views.len();
            let idx_uncomp = i_count * idx_stride;
            self.views.push(BufViewMeta {
                buffer: 1,
                byte_offset: self.virtual_off,
                byte_length: idx_uncomp,
                byte_stride: None,
                target: 34963,
                ext: Some((ic_off, idx_cmp.len(), idx_stride, i_count, "TRIANGLES")),
            });
            self.virtual_off += (idx_uncomp + 3) & !3;
            let idx_acc = self.accessors.len();
            self.accessors.push(AccessorMeta {
                buffer_view: idx_bv,
                component_type: if use_u16_idx { 5123 } else { 5125 },
                count: i_count,
                kind: "SCALAR",
                normalized: false,
                min: None,
                max: None,
            });

            self.mesh_quants.push(MeshQuant {
                q_offset,
                q_scale,
                pos_acc,
                norm_acc,
                idx_acc,
                mat_idx: material_idx,
            });
        } else {
            let mut pmin = [f64::INFINITY; 3];
            let mut pmax = [f64::NEG_INFINITY; 3];
            pad4(&mut self.bin);
            let p_off = self.bin.len();
            for &p in &baked.positions {
                for a in 0..3 {
                    let v = p[a] as f64;
                    if v < pmin[a] { pmin[a] = v; }
                    if v > pmax[a] { pmax[a] = v; }
                    self.bin.extend_from_slice(&p[a].to_le_bytes());
                }
            }
            let pos_bv = self.views.len();
            self.views.push(BufViewMeta {
                buffer: 0, byte_offset: p_off, byte_length: v_count * 12,
                byte_stride: None, target: 34962, ext: None,
            });
            let pos_acc = self.accessors.len();
            self.accessors.push(AccessorMeta {
                buffer_view: pos_bv, component_type: 5126, count: v_count,
                kind: "VEC3", normalized: false, min: Some(pmin), max: Some(pmax),
            });

            pad4(&mut self.bin);
            let n_off = self.bin.len();
            for &n in &baked.normals {
                for a in 0..3 { self.bin.extend_from_slice(&n[a].to_le_bytes()); }
            }
            let norm_bv = self.views.len();
            self.views.push(BufViewMeta {
                buffer: 0, byte_offset: n_off, byte_length: v_count * 12,
                byte_stride: None, target: 34962, ext: None,
            });
            let norm_acc = self.accessors.len();
            self.accessors.push(AccessorMeta {
                buffer_view: norm_bv, component_type: 5126, count: v_count,
                kind: "VEC3", normalized: false, min: None, max: None,
            });

            pad4(&mut self.bin);
            let i_off = self.bin.len();
            if use_u16_idx {
                for &id in &baked.indices {
                    self.bin.extend_from_slice(&(id as u16).to_le_bytes());
                }
            } else {
                for &id in &baked.indices {
                    self.bin.extend_from_slice(&id.to_le_bytes());
                }
            }
            let idx_bv = self.views.len();
            self.views.push(BufViewMeta {
                buffer: 0, byte_offset: i_off, byte_length: i_count * if use_u16_idx { 2 } else { 4 },
                byte_stride: None, target: 34963, ext: None,
            });
            let idx_acc = self.accessors.len();
            self.accessors.push(AccessorMeta {
                buffer_view: idx_bv, component_type: if use_u16_idx { 5123 } else { 5125 },
                count: i_count, kind: "SCALAR", normalized: false, min: None, max: None,
            });

            self.mesh_quants.push(MeshQuant {
                q_offset: V3::ZERO,
                q_scale: V3::ONE,
                pos_acc,
                norm_acc,
                idx_acc,
                mat_idx: material_idx,
            });
        }
        idx
    }

    pub fn finish_chunks(mut self, instances: &[GlbInstance], materials: &[Material], unit_scale: f64) -> GlbChunks {
        let mut need_clearcoat = false;
        let mut need_transmission = false;
        let mut need_ior = false;
        for m in materials {
            if m.clearcoat > 0.001 { need_clearcoat = true; }
            if m.transmission > 0.001 { need_transmission = true; }
            if (m.ior - 1.5).abs() > 0.001 { need_ior = true; }
        }
        pad4(&mut self.bin);
        let opts_compress = self.compress;
        let bin = self.bin;
        let virtual_off = self.virtual_off;
        let views = self.views;
        let accessors = self.accessors;
        let mesh_quants = self.mesh_quants;
        assemble_glb_chunks(bin, virtual_off, &views, &accessors, &mesh_quants, instances, materials, opts_compress, unit_scale, need_clearcoat, need_transmission, need_ior)
    }

    pub fn finish(self, instances: &[GlbInstance], materials: &[Material], unit_scale: f64) -> Vec<u8> {
        self.finish_chunks(instances, materials, unit_scale).to_vec()
    }
}

pub fn export_glb(
    meshes: &[GlbMesh],
    instances: &[GlbInstance],
    materials: &[Material],
    opts: &GlbOptions,
) -> Vec<u8> {
    let mut stream = GlbStream::new(opts.compress);
    for gm in meshes {
        stream.push_mesh(&gm.baked, gm.material_idx);
    }
    stream.finish(instances, materials, opts.unit_scale)
}

fn assemble_glb_chunks(
    bin: Vec<u8>,
    virtual_off: usize,
    views: &[BufViewMeta],
    accessors: &[AccessorMeta],
    mesh_quants: &[MeshQuant],
    instances: &[GlbInstance],
    materials: &[Material],
    compress: bool,
    u: f64,
    need_clearcoat: bool,
    need_transmission: bool,
    need_ior: bool,
) -> GlbChunks {
    let mut js = String::with_capacity(4096 + instances.len() * 110);
    js.push_str("{\"asset\":{\"version\":\"2.0\",\"generator\":\"Powermove Modeling\"}");

    let mut ext_used: Vec<&'static str> = Vec::new();
    let mut ext_req: Vec<&'static str> = Vec::new();
    if compress {
        ext_used.push("KHR_mesh_quantization");
        ext_used.push("EXT_meshopt_compression");
        ext_req.push("KHR_mesh_quantization");
        ext_req.push("EXT_meshopt_compression");
    }
    if need_clearcoat { ext_used.push("KHR_materials_clearcoat"); }
    if need_transmission { ext_used.push("KHR_materials_transmission"); }
    if need_ior { ext_used.push("KHR_materials_ior"); }

    if !ext_used.is_empty() {
        js.push_str(",\"extensionsUsed\":[");
        for (i, e) in ext_used.iter().enumerate() {
            if i > 0 { js.push(','); }
            push_str_escaped(&mut js, e);
        }
        js.push(']');
    }
    if !ext_req.is_empty() {
        js.push_str(",\"extensionsRequired\":[");
        for (i, e) in ext_req.iter().enumerate() {
            if i > 0 { js.push(','); }
            push_str_escaped(&mut js, e);
        }
        js.push(']');
    }

    struct GlbNode {
        name: String,
        mesh: Option<usize>,
        children: Vec<usize>,
        t: Option<V3>,
        r: Option<Quat>,
        s: Option<V3>,
    }
    let mut nodes: Vec<GlbNode> = Vec::with_capacity(instances.len() * 2);
    let mut root_nodes: Vec<usize> = Vec::with_capacity(instances.len());

    for inst in instances {
        let mq = &mesh_quants[inst.mesh_idx];
        let tf = inst.transform;
        let world_pos = tf.pos * u;
        let world_scale = tf.scale * u;

        if compress {
            if tf.rot.is_identity() {
                let id = nodes.len();
                nodes.push(GlbNode {
                    name: inst.name.clone(),
                    mesh: Some(inst.mesh_idx),
                    children: Vec::new(),
                    t: Some(world_pos + world_scale.mul_vec(mq.q_offset)),
                    r: None,
                    s: Some(world_scale.mul_vec(mq.q_scale)),
                });
                root_nodes.push(id);
            } else {
                let child_id = nodes.len();
                nodes.push(GlbNode {
                    name: String::new(),
                    mesh: Some(inst.mesh_idx),
                    children: Vec::new(),
                    t: Some(mq.q_offset),
                    r: None,
                    s: Some(mq.q_scale),
                });
                let parent_id = nodes.len();
                nodes.push(GlbNode {
                    name: inst.name.clone(),
                    mesh: None,
                    children: alloc::vec![child_id],
                    t: Some(world_pos),
                    r: Some(tf.rot),
                    s: Some(world_scale),
                });
                root_nodes.push(parent_id);
            }
        } else {
            let id = nodes.len();
            nodes.push(GlbNode {
                name: inst.name.clone(),
                mesh: Some(inst.mesh_idx),
                children: Vec::new(),
                t: if world_pos.len_sq() > 1e-24 { Some(world_pos) } else { None },
                r: if !tf.rot.is_identity() { Some(tf.rot) } else { None },
                s: if (world_scale - V3::ONE).len_sq() > 1e-24 { Some(world_scale) } else { None },
            });
            root_nodes.push(id);
        }
    }

    js.push_str(",\"scene\":0,\"scenes\":[{\"nodes\":[");
    for (i, &rn) in root_nodes.iter().enumerate() {
        if i > 0 { js.push(','); }
        push_usize(&mut js, rn);
    }
    js.push_str("]}],\"nodes\":[");
    for (i, n) in nodes.iter().enumerate() {
        if i > 0 { js.push(','); }
        js.push('{');
        let mut first = true;
        if !n.name.is_empty() {
            js.push_str("\"name\":");
            push_str_escaped(&mut js, &n.name);
            first = false;
        }
        if let Some(mi) = n.mesh {
            if !first { js.push(','); }
            js.push_str("\"mesh\":");
            push_usize(&mut js, mi);
            first = false;
        }
        if !n.children.is_empty() {
            if !first { js.push(','); }
            js.push_str("\"children\":[");
            for (ci, &c) in n.children.iter().enumerate() {
                if ci > 0 { js.push(','); }
                push_usize(&mut js, c);
            }
            js.push(']');
            first = false;
        }
        if let Some(t) = n.t {
            if !first { js.push(','); }
            js.push_str("\"translation\":[");
            push_f64(&mut js, t.x); js.push(',');
            push_f64(&mut js, t.y); js.push(',');
            push_f64(&mut js, t.z); js.push(']');
            first = false;
        }
        if let Some(r) = n.r {
            if !first { js.push(','); }
            js.push_str("\"rotation\":[");
            push_f64(&mut js, r.x); js.push(',');
            push_f64(&mut js, r.y); js.push(',');
            push_f64(&mut js, r.z); js.push(',');
            push_f64(&mut js, r.w); js.push(']');
            first = false;
        }
        if let Some(s) = n.s {
            if !first { js.push(','); }
            js.push_str("\"scale\":[");
            push_f64(&mut js, s.x); js.push(',');
            push_f64(&mut js, s.y); js.push(',');
            push_f64(&mut js, s.z); js.push(']');
        }
        js.push('}');
    }
    js.push(']');

    js.push_str(",\"materials\":[");
    for (i, m) in materials.iter().enumerate() {
        if i > 0 { js.push(','); }
        js.push_str("{\"name\":");
        push_str_escaped(&mut js, &m.name);
        js.push_str(",\"pbrMetallicRoughness\":{\"baseColorFactor\":[");
        push_f64(&mut js, m.base_color[0] as f64); js.push(',');
        push_f64(&mut js, m.base_color[1] as f64); js.push(',');
        push_f64(&mut js, m.base_color[2] as f64); js.push(',');
        push_f64(&mut js, m.base_color[3] as f64);
        js.push_str("],\"metallicFactor\":");
        push_f64(&mut js, m.metallic as f64);
        js.push_str(",\"roughnessFactor\":");
        push_f64(&mut js, m.roughness as f64);
        js.push('}');
        if m.emissive[0] > 0.0 || m.emissive[1] > 0.0 || m.emissive[2] > 0.0 {
            js.push_str(",\"emissiveFactor\":[");
            push_f64(&mut js, m.emissive[0] as f64); js.push(',');
            push_f64(&mut js, m.emissive[1] as f64); js.push(',');
            push_f64(&mut js, m.emissive[2] as f64); js.push(']');
        }
        let has_cc = m.clearcoat > 0.001;
        let has_tr = m.transmission > 0.001;
        let has_ior = (m.ior - 1.5).abs() > 0.001;
        if has_cc || has_tr || has_ior {
            js.push_str(",\"extensions\":{");
            let mut ef = true;
            if has_cc {
                js.push_str("\"KHR_materials_clearcoat\":{\"clearcoatFactor\":");
                push_f64(&mut js, m.clearcoat as f64);
                js.push_str(",\"clearcoatRoughnessFactor\":");
                push_f64(&mut js, m.clearcoat_roughness as f64);
                js.push('}');
                ef = false;
            }
            if has_tr {
                if !ef { js.push(','); }
                js.push_str("\"KHR_materials_transmission\":{\"transmissionFactor\":");
                push_f64(&mut js, m.transmission as f64);
                js.push('}');
                ef = false;
            }
            if has_ior {
                if !ef { js.push(','); }
                js.push_str("\"KHR_materials_ior\":{\"ior\":");
                push_f64(&mut js, m.ior as f64);
                js.push('}');
            }
            js.push('}');
        }
        js.push('}');
    }
    js.push(']');

    js.push_str(",\"meshes\":[");
    for (i, mq) in mesh_quants.iter().enumerate() {
        if i > 0 { js.push(','); }
        js.push_str("{\"primitives\":[{\"attributes\":{\"POSITION\":");
        push_usize(&mut js, mq.pos_acc);
        js.push_str(",\"NORMAL\":");
        push_usize(&mut js, mq.norm_acc);
        js.push_str("},\"indices\":");
        push_usize(&mut js, mq.idx_acc);
        js.push_str(",\"material\":");
        push_usize(&mut js, mq.mat_idx);
        js.push_str("}]}");
    }
    js.push(']');

    js.push_str(",\"accessors\":[");
    for (i, a) in accessors.iter().enumerate() {
        if i > 0 { js.push(','); }
        js.push_str("{\"bufferView\":");
        push_usize(&mut js, a.buffer_view);
        js.push_str(",\"componentType\":");
        push_usize(&mut js, a.component_type as usize);
        js.push_str(",\"count\":");
        push_usize(&mut js, a.count);
        js.push_str(",\"type\":");
        push_str_escaped(&mut js, a.kind);
        if a.normalized {
            js.push_str(",\"normalized\":true");
        }
        if let Some(mn) = a.min {
            js.push_str(",\"min\":[");
            push_f64(&mut js, mn[0]); js.push(',');
            push_f64(&mut js, mn[1]); js.push(',');
            push_f64(&mut js, mn[2]); js.push(']');
        }
        if let Some(mx) = a.max {
            js.push_str(",\"max\":[");
            push_f64(&mut js, mx[0]); js.push(',');
            push_f64(&mut js, mx[1]); js.push(',');
            push_f64(&mut js, mx[2]); js.push(']');
        }
        js.push('}');
    }
    js.push(']');

    js.push_str(",\"bufferViews\":[");
    for (i, bv) in views.iter().enumerate() {
        if i > 0 { js.push(','); }
        js.push_str("{\"buffer\":");
        push_usize(&mut js, bv.buffer);
        js.push_str(",\"byteOffset\":");
        push_usize(&mut js, bv.byte_offset);
        js.push_str(",\"byteLength\":");
        push_usize(&mut js, bv.byte_length);
        if let Some(st) = bv.byte_stride {
            js.push_str(",\"byteStride\":");
            push_usize(&mut js, st);
        }
        js.push_str(",\"target\":");
        push_usize(&mut js, bv.target as usize);
        if let Some((co, cl, cs, cnt, mode)) = bv.ext {
            js.push_str(",\"extensions\":{\"EXT_meshopt_compression\":{\"buffer\":0,\"byteOffset\":");
            push_usize(&mut js, co);
            js.push_str(",\"byteLength\":");
            push_usize(&mut js, cl);
            js.push_str(",\"byteStride\":");
            push_usize(&mut js, cs);
            js.push_str(",\"count\":");
            push_usize(&mut js, cnt);
            js.push_str(",\"mode\":");
            push_str_escaped(&mut js, mode);
            js.push_str("}}");
        }
        js.push('}');
    }
    js.push(']');

    js.push_str(",\"buffers\":[{\"byteLength\":");
    push_usize(&mut js, bin.len());
    js.push('}');
    if compress {
        js.push_str(",{\"byteLength\":");
        push_usize(&mut js, virtual_off.max(4));
        js.push_str(",\"extensions\":{\"EXT_meshopt_compression\":{\"fallback\":true}}}");
    }
    js.push_str("]}");

    let mut js_bytes = js.into_bytes();
    while js_bytes.len() % 4 != 0 {
        js_bytes.push(b' ');
    }
    GlbChunks { json: js_bytes, bin }
}
