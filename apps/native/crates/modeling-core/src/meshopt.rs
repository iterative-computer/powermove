//! Pure-Rust zero-dependency `EXT_meshopt_compression` encoder:
//! - Vertex Buffer Codec v0 (header 0xa0) with 2-bit/4-bit escape encoding & 32-byte min tail
//! - Triangle Index Buffer Codec v1 (header 0xe1)
//! 100% bit-compatible with meshoptimizer / Blender 5.2 `libbf_intern_meshopt_bridge`.
use alloc::vec;
use alloc::vec::Vec;

const VERTEX_HEADER_V0: u8 = 0xa0;
const INDEX_HEADER_V1: u8 = 0xe1;
const VERTEX_BLOCK_MAX_BYTES: usize = 8192;
const VERTEX_BLOCK_MAX_SIZE: usize = 256;
const BYTE_GROUP_SIZE: usize = 16;
const TAIL_MIN_SIZE: usize = 32;

#[inline]
fn vertex_block_size(vertex_size: usize) -> usize {
    let mut res = VERTEX_BLOCK_MAX_BYTES / vertex_size;
    res &= !(BYTE_GROUP_SIZE - 1);
    res.min(VERTEX_BLOCK_MAX_SIZE).max(BYTE_GROUP_SIZE)
}

#[inline(always)]
fn zigzag_u8(v: u8) -> u8 {
    let s = v as i8;
    (v << 1) ^ ((s >> 7) as u8)
}

/// Choose optimal `bitslog2` (0, 1, 2, or 3) including meshopt v0 escape bytes!
fn choose_group_mode(grp: &[u8; 16]) -> u8 {
    let mut all_zero = true;
    let mut esc2 = 0usize;
    let mut esc4 = 0usize;
    for &v in grp {
        if v != 0 { all_zero = false; }
        if v >= 3 { esc2 += 1; }
        if v >= 15 { esc4 += 1; }
    }
    if all_zero {
        return 0;
    }
    let size2 = 4 + esc2;
    let size4 = 8 + esc4;
    let size8 = 16;
    if size2 <= size4 && size2 <= size8 {
        1
    } else if size4 <= size8 {
        2
    } else {
        3
    }
}

fn encode_byte_group(out: &mut Vec<u8>, data: &[u8; 16], bitslog2: u8) {
    match bitslog2 {
        0 => {}
        1 => {
            // 2 bits per value (MSB-first within each byte); value 3 = escape byte appended after 4 bytes
            let mut escapes = [0u8; 16];
            let mut n_esc = 0usize;
            for i in (0..16).step_by(4) {
                let mut byte = 0u8;
                for k in 0..4 {
                    let v = data[i + k];
                    let code = if v < 3 {
                        v
                    } else {
                        escapes[n_esc] = v;
                        n_esc += 1;
                        3
                    };
                    byte = (byte << 2) | code;
                }
                out.push(byte);
            }
            out.extend_from_slice(&escapes[..n_esc]);
        }
        2 => {
            // 4 bits per value (MSB-first within each byte); value 15 = escape byte appended after 8 bytes
            let mut escapes = [0u8; 16];
            let mut n_esc = 0usize;
            for i in (0..16).step_by(2) {
                let mut byte = 0u8;
                for k in 0..2 {
                    let v = data[i + k];
                    let code = if v < 15 {
                        v
                    } else {
                        escapes[n_esc] = v;
                        n_esc += 1;
                        15
                    };
                    byte = (byte << 4) | code;
                }
                out.push(byte);
            }
            out.extend_from_slice(&escapes[..n_esc]);
        }
        _ => {
            out.extend_from_slice(data);
        }
    }
}

fn encode_bytes(out: &mut Vec<u8>, data: &[u8]) {
    let count = data.len();
    debug_assert!(count % BYTE_GROUP_SIZE == 0);
    let groups = count / BYTE_GROUP_SIZE;
    let header_len = (groups + 3) / 4;
    let header_pos = out.len();
    out.resize(header_pos + header_len, 0u8);

    for g in 0..groups {
        let mut grp = [0u8; 16];
        grp.copy_from_slice(&data[g * 16..(g + 1) * 16]);
        let bitslog2 = choose_group_mode(&grp);
        // meshopt v0 packs 4 groups per header byte LSB-first: group 0 in bits 0..1!
        out[header_pos + (g / 4)] |= bitslog2 << ((g % 4) * 2);
        encode_byte_group(out, &grp, bitslog2);
    }
}

/// Encode vertex buffer in meshoptimizer v0 format (`EXT_meshopt_compression`, mode = `ATTRIBUTES`).
/// `vertex_size` must be a multiple of 4 (4..=256) and `vertices.len() == vertex_count * vertex_size`.
pub fn encode_vertex_buffer(vertices: &[u8], vertex_count: usize, vertex_size: usize) -> Vec<u8> {
    debug_assert!(vertex_size > 0 && vertex_size % 4 == 0 && vertex_size <= 256);
    debug_assert_eq!(vertices.len(), vertex_count * vertex_size);

    let tail_size = vertex_size.max(TAIL_MIN_SIZE);
    let mut out = Vec::with_capacity(vertices.len() / 2 + tail_size + 16);
    out.push(VERTEX_HEADER_V0);

    if vertex_count == 0 {
        out.resize(out.len() + tail_size, 0);
        return out;
    }

    let mut first_vertex = vec![0u8; vertex_size];
    first_vertex.copy_from_slice(&vertices[..vertex_size]);

    let mut last_vertex = first_vertex.clone();
    let block_size = vertex_block_size(vertex_size);
    let mut lane = Vec::with_capacity(block_size);

    let mut offset = 0usize;
    while offset < vertex_count {
        let count = (vertex_count - offset).min(block_size);
        let aligned = (count + BYTE_GROUP_SIZE - 1) & !(BYTE_GROUP_SIZE - 1);

        for k in 0..vertex_size {
            lane.clear();
            let mut prev = last_vertex[k];
            for i in 0..count {
                let cur = vertices[(offset + i) * vertex_size + k];
                lane.push(zigzag_u8(cur.wrapping_sub(prev)));
                prev = cur;
            }
            lane.resize(aligned, 0);
            encode_bytes(&mut out, &lane);
            last_vertex[k] = prev;
        }
        offset += count;
    }

    // meshopt v0 tail is `max(vertex_size, 32)` bytes, with `first_vertex` at the END!
    if vertex_size < TAIL_MIN_SIZE {
        out.resize(out.len() + (TAIL_MIN_SIZE - vertex_size), 0);
    }
    out.extend_from_slice(&first_vertex);
    out
}

#[inline]
fn encode_vbyte(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
            out.push(b);
        } else {
            out.push(b);
            break;
        }
    }
}

/// Encode triangle index buffer in meshoptimizer v1 format (`EXT_meshopt_compression`, mode = `TRIANGLES`).
pub fn encode_index_buffer(indices: &[u32]) -> Vec<u8> {
    debug_assert!(indices.len() % 3 == 0);
    let tri_count = indices.len() / 3;
    if tri_count == 0 {
        let mut out = vec![INDEX_HEADER_V1];
        out.extend_from_slice(&[0u8; 16]);
        return out;
    }

    const CODEAUX: [u8; 16] = [
        0x00, 0x76, 0x87, 0x56, 0x67, 0x78, 0xa9, 0x86,
        0x65, 0x89, 0x68, 0x98, 0x01, 0x69, 0x00, 0x00,
    ];

    let mut codes = Vec::with_capacity(tri_count);
    let mut data = Vec::with_capacity(tri_count * 2);

    let pair = |a: u32, b: u32| (a as u64) << 32 | b as u64;
    let mut edge_fifo = [u64::MAX; 16];
    let mut edge_pos = 0usize;
    let mut vert_fifo = [u32::MAX; 16];
    let mut vert_pos = 0usize;
    let mut next = 0u32;
    let mut last = 0u32;

    let push_edge = |fifo: &mut [u64; 16], pos: &mut usize, a: u32, b: u32| {
        fifo[*pos] = pair(a, b);
        *pos = (*pos + 1) & 15;
    };
    let push_vert = |fifo: &mut [u32; 16], pos: &mut usize, v: u32| {
        fifo[*pos] = v;
        *pos = (*pos + 1) & 15;
    };
    // How long ago the edge was seen, comparing all 16 at once.
    let find_edge = |fifo: &[u64; 16], pos: usize, a: u32, b: u32| -> Option<usize> {
        let key = pair(a, b);
        if !fifo.iter().fold(false, |any, &e| any | (e == key)) {
            return None;
        }
        (0..16).find(|i| fifo[pos.wrapping_sub(1 + i) & 15] == key)
    };
    let find_vert = |fifo: &[u32; 16], pos: usize, v: u32| -> Option<usize> {
        if !fifo.iter().fold(false, |any, &e| any | (e == v)) {
            return None;
        }
        (0..16).find(|i| fifo[pos.wrapping_sub(1 + i) & 15] == v)
    };
    let encode_idx_delta = |data: &mut Vec<u8>, v: u32, last: u32| {
        let d = v.wrapping_sub(last) as i32;
        let zz = ((d << 1) ^ (d >> 31)) as u32;
        encode_vbyte(data, zz);
    };

    for t in indices.chunks_exact(3) {
        let mut a = t[0];
        let mut b = t[1];
        let mut c = t[2];

        let mut edge_hit = None;
        for rot in 0..3 {
            let (x, y, z) = match rot {
                0 => (a, b, c),
                1 => (b, c, a),
                _ => (c, a, b),
            };
            if let Some(e) = find_edge(&edge_fifo, edge_pos, x, y) {
                a = x; b = y; c = z;
                edge_hit = Some(e);
                break;
            }
        }

        if let Some(e) = edge_hit {
            if e < 15 {
                if c == next {
                    codes.push(((e as u8) << 4) | 0);
                    next += 1;
                    push_vert(&mut vert_fifo, &mut vert_pos, c);
                } else if let Some(vi) = find_vert(&vert_fifo, vert_pos, c) {
                    // In meshopt v1, fec=1..=12 index vert_fifo; fec=13/14 are last-1 / last+1!
                    if (1..=12).contains(&vi) {
                        codes.push(((e as u8) << 4) | (vi as u8));
                    } else {
                        codes.push(((e as u8) << 4) | 15);
                        encode_idx_delta(&mut data, c, last);
                        last = c;
                        push_vert(&mut vert_fifo, &mut vert_pos, c);
                    }
                } else {
                    codes.push(((e as u8) << 4) | 15);
                    encode_idx_delta(&mut data, c, last);
                    last = c;
                    push_vert(&mut vert_fifo, &mut vert_pos, c);
                }
                push_edge(&mut edge_fifo, &mut edge_pos, c, b);
                push_edge(&mut edge_fifo, &mut edge_pos, a, c);
                continue;
            }
        }

        if b == next {
            let (na, nb, nc) = (b, c, a);
            a = na; b = nb; c = nc;
        } else if c == next {
            let (na, nb, nc) = (c, a, b);
            a = na; b = nb; c = nc;
        }

        if a == next {
            next += 1;
            let feb = if b == next { next += 1; 0u8 } else { 15u8 };
            let fec2 = if c == next { next += 1; 0u8 } else { 15u8 };
            let aux = (feb << 4) | fec2;
            if let Some(pos) = CODEAUX[..14].iter().position(|&x| x == aux) {
                codes.push(0xf0 | (pos as u8));
            } else {
                codes.push(0xfe);
                data.push(aux);
            }
            if feb == 15 {
                encode_idx_delta(&mut data, b, last);
                last = b;
            }
            if fec2 == 15 {
                encode_idx_delta(&mut data, c, last);
                last = c;
            }
            push_vert(&mut vert_fifo, &mut vert_pos, a);
            push_vert(&mut vert_fifo, &mut vert_pos, b);
            push_vert(&mut vert_fifo, &mut vert_pos, c);
            push_edge(&mut edge_fifo, &mut edge_pos, b, a);
            push_edge(&mut edge_fifo, &mut edge_pos, c, b);
            push_edge(&mut edge_fifo, &mut edge_pos, a, c);
        } else {
            codes.push(0xff);
            data.push(0xff);
            encode_idx_delta(&mut data, a, last);
            last = a;
            encode_idx_delta(&mut data, b, last);
            last = b;
            encode_idx_delta(&mut data, c, last);
            last = c;
            push_vert(&mut vert_fifo, &mut vert_pos, a);
            push_vert(&mut vert_fifo, &mut vert_pos, b);
            push_vert(&mut vert_fifo, &mut vert_pos, c);
            push_edge(&mut edge_fifo, &mut edge_pos, b, a);
            push_edge(&mut edge_fifo, &mut edge_pos, c, b);
            push_edge(&mut edge_fifo, &mut edge_pos, a, c);
        }
    }

    let mut out = Vec::with_capacity(1 + codes.len() + data.len() + 16);
    out.push(INDEX_HEADER_V1);
    out.extend_from_slice(&codes);
    out.extend_from_slice(&data);
    out.extend_from_slice(&CODEAUX);
    out
}
