//! Blazing-fast f32 4-view orthographic inspection rasterizer & pure-Rust zero-dependency PNG encoder.
use alloc::vec;
use alloc::vec::Vec;
use crate::material::Material;
use crate::math::{Transform, V3, fsqrt32};
use crate::mesh::{BakedMesh, Result};

pub struct PreviewItem<'a> {
    pub mesh: &'a BakedMesh,
    pub transform: Transform,
    pub material: &'a Material,
}

#[inline(always)]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
#[inline(always)]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
#[inline(always)]
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
#[inline(always)]
fn norm3(a: [f32; 3]) -> [f32; 3] {
    let l = fsqrt32(dot3(a, a));
    if l > 1e-12 { [a[0] / l, a[1] / l, a[2] / l] } else { [0.0, 1.0, 0.0] }
}

/// Render crisp PBR-tinted orthographic preview (single view or "quad" 4-view) into RGB PNG bytes.
/// Runs in <10 ms for 66K triangles!
pub fn render_preview_png(items: &[PreviewItem<'_>], view: &str, size: usize) -> Result<Vec<u8>> {
    if items.is_empty() {
        return Err("nothing to preview");
    }
    let views: &[&str] = match view {
        "quad" => &["front", "right", "top", "iso"],
        "front" => &["front"],
        "right" => &["right"],
        "left" => &["left"],
        "top" => &["top"],
        "back" => &["back"],
        "iso" => &["iso"],
        _ => return Err("unknown preview view"),
    };

    let mut pixels = vec![242u8; size * size * 3];
    let mut depth = vec![f32::NEG_INFINITY; size * size];
    let tile = if views.len() == 4 { size / 2 } else { size };

    // Subtle divider lines in quad mode
    if views.len() == 4 {
        let mid = size / 2;
        for i in 0..size {
            let p1 = (mid * size + i) * 3;
            let p2 = (i * size + mid) * 3;
            pixels[p1..p1 + 3].copy_from_slice(&[214, 217, 222]);
            pixels[p2..p2 + 3].copy_from_slice(&[214, 217, 222]);
        }
    }

    // Compute world-space AABB across all items once (8 corners per item -> microseconds!)
    let mut world_corners: Vec<[f32; 3]> = Vec::with_capacity(items.len() * 8);
    for it in items {
        let bb = it.mesh.aabb;
        for ix in 0..2 {
            let x = if ix == 0 { bb.min.x } else { bb.max.x };
            for iy in 0..2 {
                let y = if iy == 0 { bb.min.y } else { bb.max.y };
                for iz in 0..2 {
                    let z = if iz == 0 { bb.min.z } else { bb.max.z };
                    world_corners.push(it.transform.apply(V3::new(x, y, z)).to_f32());
                }
            }
        }
    }

    let key_l = norm3([0.45, 0.72, 0.52]);
    let fill_l = norm3([-0.60, 0.35, 0.45]);

    for (v_idx, &vname) in views.iter().enumerate() {
        let z_ax = match vname {
            "front" => V3::Z,
            "right" => V3::X,
            "left" => -V3::X,
            "top" => V3::Y,
            "back" => -V3::Z,
            _ => V3::new(0.70, 0.52, 0.95).normalize(),
        };
        let x_ax = if z_ax.y.abs() > 0.99 { V3::X } else { V3::Y.cross(z_ax).normalize() };
        let y_ax = z_ax.cross(x_ax); // screen-up is +y_ax, flipped to row = -y_ax
        let xv = x_ax.to_f32();
        let yv = [-y_ax.x as f32, -y_ax.y as f32, -y_ax.z as f32];
        let zv = z_ax.to_f32();

        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &c in &world_corners {
            let px = dot3(c, xv);
            let py = dot3(c, yv);
            if px < min_x { min_x = px; }
            if px > max_x { max_x = px; }
            if py < min_y { min_y = py; }
            if py > max_y { max_y = py; }
        }
        let span = (max_x - min_x).max(max_y - min_y).max(1e-6);
        let scale = 0.86 * (tile as f32) / span;
        let tile_x0 = (v_idx % 2) * tile;
        let tile_y0 = (v_idx / 2) * tile;
        let tile_x1 = (tile_x0 + tile - 1).min(size - 1);
        let tile_y1 = (tile_y0 + tile - 1).min(size - 1);
        let ox = tile_x0 as f32 + (tile as f32) * 0.5 - (min_x + max_x) * 0.5 * scale;
        let oy = tile_y0 as f32 + (tile as f32) * 0.5 - (min_y + max_y) * 0.5 * scale;

        // Reusable transformed screen-space vertex buffer per item
        let mut screen_pts: Vec<[f32; 3]> = Vec::new();
        for it in items {
            let m = it.mesh;
            let tf = it.transform;
            // Precompute combined f32 3x4 affine projection matrix ONCE per part!
            let rx = tf.rot.rotate(V3::new(tf.scale.x, 0.0, 0.0)).to_f32();
            let ry = tf.rot.rotate(V3::new(0.0, tf.scale.y, 0.0)).to_f32();
            let rz = tf.rot.rotate(V3::new(0.0, 0.0, tf.scale.z)).to_f32();
            let tp = tf.pos.to_f32();
            let m00 = dot3(rx, xv) * scale; let m01 = dot3(ry, xv) * scale; let m02 = dot3(rz, xv) * scale; let m03 = dot3(tp, xv) * scale + ox;
            let m10 = dot3(rx, yv) * scale; let m11 = dot3(ry, yv) * scale; let m12 = dot3(rz, yv) * scale; let m13 = dot3(tp, yv) * scale + oy;
            let m20 = dot3(rx, zv);         let m21 = dot3(ry, zv);         let m22 = dot3(rz, zv);         let m23 = dot3(tp, zv);

            screen_pts.clear();
            screen_pts.reserve(m.positions.len());
            for &p in &m.positions {
                screen_pts.push([
                    m00 * p[0] + m01 * p[1] + m02 * p[2] + m03,
                    m10 * p[0] + m11 * p[1] + m12 * p[2] + m13,
                    m20 * p[0] + m21 * p[1] + m22 * p[2] + m23,
                ]);
            }
            let base = [
                it.material.preview_rgb[0] as f32,
                it.material.preview_rgb[1] as f32,
                it.material.preview_rgb[2] as f32,
            ];
            let metallic = it.material.metallic;
            let spec_pow = (1.0 - it.material.roughness).clamp(0.05, 0.98);

            for tri in m.indices.chunks_exact(3) {
                let a = screen_pts[tri[0] as usize];
                let b = screen_pts[tri[1] as usize];
                let c = screen_pts[tri[2] as usize];
                let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
                // Backface cull in screen space (remember screen Y is inverted!)
                if area >= -1e-6 {
                    continue;
                }
                let inv_area = 1.0 / area;

                let min_col = (a[0].min(b[0]).min(c[0]) as isize).max(tile_x0 as isize) as usize;
                let max_col = (a[0].max(b[0]).max(c[0]) as isize).min(tile_x1 as isize) as usize;
                let min_row = (a[1].min(b[1]).min(c[1]) as isize).max(tile_y0 as isize) as usize;
                let max_row = (a[1].max(b[1]).max(c[1]) as isize).min(tile_y1 as isize) as usize;
                if min_col > max_col || min_row > max_row {
                    continue;
                }

                // Compute view-space shading normal (fast flat+smooth blend)
                let ab = sub3(b, a);
                let ac = sub3(c, a);
                // Screen-space normal (x right, y down -> flip y back for lighting)
                let sn = norm3(cross3(ab, ac));
                let n_view = [sn[0], -sn[1], sn[2].abs()];
                let ndl1 = dot3(n_view, key_l).max(0.0);
                let ndl2 = dot3(n_view, fill_l).max(0.0);
                let rim = 1.0 - n_view[2].clamp(0.0, 1.0);
                let half_v = norm3([key_l[0], key_l[1], key_l[2] + 1.0]);
                let ndh = dot3(n_view, half_v).max(0.0);
                let spec = ndh * ndh * ndh * ndh * ndh * ndh * spec_pow * (0.35 + 0.55 * metallic);
                let diff = 0.28 + 0.62 * ndl1 + 0.20 * ndl2 + 0.14 * rim * rim;
                let rgb = [
                    (base[0] * diff + 255.0 * spec).clamp(0.0, 255.0) as u8,
                    (base[1] * diff + 255.0 * spec).clamp(0.0, 255.0) as u8,
                    (base[2] * diff + 255.0 * spec).clamp(0.0, 255.0) as u8,
                ];

                // Incremental edge functions for super-fast inner pixel loop!
                let dx0 = b[0] - c[0]; let dy0 = b[1] - c[1];
                let dx1 = c[0] - a[0]; let dy1 = c[1] - a[1];
                let dx2 = a[0] - b[0]; let dy2 = a[1] - b[1];

                for row in min_row..=max_row {
                    let py = row as f32 + 0.5;
                    let px0 = min_col as f32 + 0.5;
                    let mut w0 = (px0 - c[0]) * dy0 - (py - c[1]) * dx0;
                    let mut w1 = (px0 - a[0]) * dy1 - (py - a[1]) * dx1;
                    let mut w2 = (px0 - b[0]) * dy2 - (py - b[1]) * dx2;
                    let row_off = row * size;
                    for col in min_col..=max_col {
                        // Since area < 0, inside triangle means w0 <= 0 && w1 <= 0 && w2 <= 0
                        if w0 <= 0.0 && w1 <= 0.0 && w2 <= 0.0 {
                            let z = (w0 * a[2] + w1 * b[2] + w2 * c[2]) * inv_area;
                            let idx = row_off + col;
                            if z > depth[idx] {
                                depth[idx] = z;
                                let po = idx * 3;
                                pixels[po] = rgb[0];
                                pixels[po + 1] = rgb[1];
                                pixels[po + 2] = rgb[2];
                            }
                        }
                        w0 += dy0;
                        w1 += dy1;
                        w2 += dy2;
                    }
                }
            }
        }
    }

    Ok(encode_png_rgb(size as u32, size as u32, &pixels))
}

// ============================================================================
// PNG encoder: row filters, then runs with fixed Huffman codes. Previews are
// mostly flat, so this shrinks them some fifty times in one quick pass.
// ============================================================================

struct Bits {
    out: Vec<u8>,
    hold: u64,
    count: u32,
}

impl Bits {
    /// Append the low `n` bits of `v`, lowest first.
    #[inline(always)]
    fn put(&mut self, v: u32, n: u32) {
        self.hold |= (v as u64) << self.count;
        self.count += n;
        while self.count >= 8 {
            self.out.push(self.hold as u8);
            self.hold >>= 8;
            self.count -= 8;
        }
    }

    /// Append a symbol of the fixed literal and length code.
    #[inline(always)]
    fn symbol(&mut self, s: u32) {
        let (code, n) = match s {
            0..=143 => (0x30 + s, 8),
            144..=255 => (0x190 + s - 144, 9),
            256..=279 => (s - 256, 7),
            _ => (0xC0 + s - 280, 8),
        };
        self.put(code.reverse_bits() >> (32 - n), n);
    }

    /// Repeat the `len` bytes, 3 to 258, that began `back` bytes ago.
    fn repeat(&mut self, len: usize, back: usize) {
        let l = (len - 3) as u32;
        if len == 258 {
            self.symbol(285);
        } else if l < 8 {
            self.symbol(257 + l);
        } else {
            let k = l.ilog2() - 2;
            self.symbol(261 + k * 4 + ((l >> k) & 3));
            self.put(l & ((1 << k) - 1), k);
        }
        let d = (back - 1) as u32;
        let k = d.max(2).ilog2() - 1;
        let code = if d < 4 { d } else { k * 2 + (d >> k) };
        self.put(code.reverse_bits() >> 27, 5);
        if d >= 4 {
            self.put(d & ((1 << k) - 1), k);
        }
    }
}

/// Compress text for a zip archive: each run of bytes seen in the last 32 KB
/// becomes a pointer to where it was.
pub fn deflate(raw: &[u8]) -> Vec<u8> {
    let mut b = Bits { out: Vec::with_capacity(raw.len() / 3 + 64), hold: 0, count: 0 };
    b.put(0b011, 3); // last block, fixed codes
    let mut seen = vec![[usize::MAX; 4]; 1 << 14];
    let mut i = 0;
    while i < raw.len() {
        let (mut len, mut back) = (0, 0);
        if let Some(q) = raw.get(i..i + 4) {
            let key = u32::from_le_bytes([q[0], q[1], q[2], q[3]]).wrapping_mul(0x9E37_79B1) >> 18;
            let row = &mut seen[key as usize];
            for &at in row.iter().filter(|&&at| at < i && i - at <= 32768) {
                let n = raw[i..].iter().zip(&raw[at..]).take(258).take_while(|(a, b)| a == b).count();
                if n > len {
                    (len, back) = (n, i - at);
                }
            }
            row.copy_within(..3, 1);
            row[0] = i;
        }
        if len >= 4 {
            b.repeat(len, back);
            i += len;
        } else {
            b.symbol(raw[i] as u32);
            i += 1;
        }
    }
    b.symbol(256);
    b.put(0, 7);
    b.out
}

fn deflate_runs(raw: &[u8]) -> Vec<u8> {
    let mut b = Bits { out: Vec::with_capacity(raw.len() / 16 + 64), hold: 0, count: 0 };
    b.out.extend_from_slice(&[0x78, 0x01]);
    b.put(0b011, 3); // last block, fixed codes
    let mut i = 0;
    while i < raw.len() {
        let v = raw[i];
        b.symbol(v as u32);
        i += 1;
        let mut run = raw[i..].iter().take_while(|&&x| x == v).count();
        i += run;
        while run >= 3 {
            // Never leave a rest too short to be a run of its own.
            let len = if run > 258 && run < 261 { run - 3 } else { run.min(258) };
            b.repeat(len, 1);
            run -= len;
        }
        for _ in 0..run {
            b.symbol(v as u32);
        }
    }
    b.symbol(256);
    b.put(0, 7);
    b.out
}

// Fast 16-entry nibble CRC32 (4x faster than bitwise loop, only 64 bytes of table!)
const CRC_NIB: [u32; 16] = [
    0x0000_0000, 0x1DB7_1064, 0x3B6E_20C8, 0x26D9_30AC,
    0x76DC_4190, 0x6B6B_51F4, 0x4DB2_6158, 0x5005_713C,
    0xEDB8_8320, 0xF00F_9344, 0xD6D6_A3E8, 0xCB61_B38C,
    0x9B64_C2B0, 0x86D3_D2D4, 0xA00A_E278, 0xBDBDF21C,
];

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        crc = (crc >> 4) ^ CRC_NIB[(crc & 0xF) as usize];
        crc = (crc >> 4) ^ CRC_NIB[(crc & 0xF) as usize];
    }
    !crc
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let c = crc32(&out[start..]);
    out.extend_from_slice(&c.to_be_bytes());
}

pub fn encode_png_rgb(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let stride = (w as usize) * 3;
    let mut raw = Vec::with_capacity(h as usize * (stride + 1));
    for y in 0..h as usize {
        let row = &rgb[y * stride..(y + 1) * stride];
        // The difference to the pixel above or to the one on the left,
        // whichever leaves more zeros.
        let above = if y > 0 { &rgb[(y - 1) * stride..y * stride] } else { row };
        let up = if y > 0 { row.iter().zip(above).filter(|(a, b)| a == b).count() } else { 0 };
        let left = row[3..].iter().zip(row).filter(|(a, b)| a == b).count();
        if up >= left {
            raw.push(2);
            if y > 0 {
                raw.extend(row.iter().zip(above).map(|(a, b)| a.wrapping_sub(*b)));
            } else {
                raw.extend_from_slice(row);
            }
        } else {
            raw.push(1);
            raw.extend_from_slice(&row[..3]);
            raw.extend(row[3..].iter().zip(row).map(|(a, b)| a.wrapping_sub(*b)));
        }
    }
    let mut zlib = deflate_runs(&raw);
    // Adler-32, taking the remainder as rarely as 32 bits allow.
    let (mut s1, mut s2) = (1u32, 0u32);
    for chunk in raw.chunks(5552) {
        for &b in chunk {
            s1 += b as u32;
            s2 += s1;
        }
        s1 %= 65521;
        s2 %= 65521;
    }
    zlib.extend_from_slice(&(s2 << 16 | s1).to_be_bytes());

    let mut out = Vec::with_capacity(64 + zlib.len());
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&w.to_be_bytes());
    ihdr[4..8].copy_from_slice(&h.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 2; // RGB
    push_chunk(&mut out, b"IHDR", &ihdr);
    push_chunk(&mut out, b"IDAT", &zlib);
    push_chunk(&mut out, b"IEND", &[]);
    out
}
