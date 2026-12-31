//! What a coded stream says of itself, read without a decoder: four-character
//! codes, NAL units and configuration records.

pub fn fourcc(v: u32) -> String {
    let b = v.to_be_bytes();
    if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
        String::from_utf8_lossy(&b).into_owned()
    } else {
        format!("0x{v:08x}")
    }
}

pub const fn fcc(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

/// Whether the stream is ProRes (decoded only through VideoToolbox, decision 12).
pub fn is_prores_fourcc(f: &[u8; 4]) -> bool {
    matches!(f, b"apch" | b"apcn" | b"apcs" | b"apco" | b"ap4h" | b"ap4x")
}

/// FFmpeg's ProRes profile (`AV_PROFILE_PRORES_*`) as a four-character code.
pub fn prores_fourcc(profile: i32) -> [u8; 4] {
    match profile {
        0 => *b"apco",
        1 => *b"apcs",
        3 => *b"apch",
        4 => *b"ap4h",
        5 => *b"ap4x",
        _ => *b"apcn",
    }
}

/// The parameter-set NAL units of an hvcC record with their types, up to
/// where the record is cut short.
fn hvcc_nals(hvcc: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = Vec::new();
    if hvcc.len() < 23 {
        return out;
    }
    let mut p = 23;
    for _ in 0..hvcc[22] {
        if p + 3 > hvcc.len() {
            return out;
        }
        let ty = hvcc[p] & 0x3F;
        let n = u16::from_be_bytes([hvcc[p + 1], hvcc[p + 2]]) as usize;
        p += 3;
        for _ in 0..n {
            if p + 2 > hvcc.len() {
                return out;
            }
            let len = u16::from_be_bytes([hvcc[p], hvcc[p + 1]]) as usize;
            out.push((
                ty,
                &hvcc[(p + 2).min(hvcc.len())..(p + 2 + len).min(hvcc.len())],
            ));
            p += 2 + len;
        }
    }
    out
}

/// vps_max_layers_minus1 + 1 from the first VPS in an hvcC record.
pub fn hevc_max_layers(hvcc: &[u8]) -> u32 {
    hvcc_nals(hvcc)
        .into_iter()
        .find(|(ty, nal)| *ty == 32 && nal.len() >= 4)
        .map_or(1, |(_, nal)| {
            // 2-byte NAL header, then id(4) base_internal(1) base_available(1) max_layers_minus1(6).
            ((u16::from_be_bytes([nal[2], nal[3]]) >> 4) & 0x3F) as u32 + 1
        })
}

/// Whether an hvcC record's alpha channel information (H.265 F.14, SEI
/// payload 165) says the picture is already multiplied by its alpha. `None`
/// without that message.
pub fn hevc_alpha_premultiplied(hvcc: &[u8]) -> Option<bool> {
    let (_, nal) = hvcc_nals(hvcc).into_iter().find(|(ty, _)| *ty == 39)?;
    // Payloads this small hold no emulation prevention bytes worth undoing:
    // the type, the size and the first payload byte are all that is read.
    let mut b = nal.get(2..)?;
    loop {
        let mut field = || {
            let mut v = 0;
            loop {
                let (&x, rest) = b.split_first()?;
                b = rest;
                v += x as usize;
                if x != 0xFF {
                    return Some(v);
                }
            }
        };
        let (ty, size) = (field()?, field()?);
        if ty == 165 {
            // cancel_flag(1) use_idc(3) ...
            let v = *b.first()?;
            return (size > 0 && v & 0x80 == 0).then_some((v >> 4) & 7 == 1);
        }
        b = b.get(size..)?;
    }
}

/// Splits an Annex B byte stream into NAL units.
pub fn annexb_nals(b: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= b.len() {
        if b[i] == 0 && b[i + 1] == 0 && b[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let mut e = if k + 1 < starts.len() {
            starts[k + 1] - 3
        } else {
            b.len()
        };
        while e > s && b[e - 1] == 0 {
            e -= 1;
        }
        if e > s {
            out.push(&b[s..e]);
        }
    }
    out
}
