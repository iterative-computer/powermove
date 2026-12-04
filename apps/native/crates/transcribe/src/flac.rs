//! A small FLAC encoder for speech uploads: 16 kHz mono 16-bit, fixed
//! 4096-sample blocks, each subframe CONSTANT, FIXED (orders 0–4, the
//! residual Rice-coded in partitions) or VERBATIM, whichever is smallest.
//! Lossless, and about half the size of the raw samples for speech. The
//! stream carries its length in STREAMINFO (the cloud bills from it).
use crate::runtime::SAMPLE_RATE;

const BLOCK: usize = 4096;
/// The largest Rice partition order tried (blocks of 4096 split in 2^8).
const MAX_PARTITION_ORDER: u32 = 8;
/// Rice parameters past this use more bits than they save on 16-bit audio.
const MAX_RICE: u32 = 14;

struct Bits {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}
impl Bits {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            acc: 0,
            n: 0,
        }
    }
    /// The low `count` bits of `value`, most significant first (`count` ≤ 32).
    fn put(&mut self, value: u64, count: u32) {
        if count == 0 {
            return;
        }
        self.acc = (self.acc << count) | (value & ((1u64 << count) - 1));
        self.n += count;
        while self.n >= 8 {
            self.n -= 8;
            self.out.push((self.acc >> self.n) as u8);
        }
        self.acc &= (1u64 << self.n) - 1;
    }
    fn signed(&mut self, value: i64, count: u32) {
        self.put(value as u64, count);
    }
    fn unary_zeros(&mut self, mut zeros: u64) {
        while zeros >= 32 {
            self.put(0, 32);
            zeros -= 32;
        }
        self.put(1, zeros as u32 + 1);
    }
    fn align(&mut self) {
        if self.n > 0 {
            let pad = 8 - self.n;
            self.put(0, pad);
        }
    }
}

fn crc8(bytes: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &b in bytes {
        crc ^= b;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 { (crc << 1) ^ 0x07 } else { crc << 1 };
        }
    }
    crc
}
fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &b in bytes {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x8005 } else { crc << 1 };
        }
    }
    crc
}
fn utf8_number(n: u64, out: &mut Vec<u8>) {
    if n < 0x80 {
        out.push(n as u8);
        return;
    }
    let mut tail = vec![];
    let mut rest = n;
    // Payload bits the lead byte holds: 5 with one continuation, one fewer
    // for each more.
    let mut room = 6u32;
    while tail.is_empty() || rest >= (1 << room) {
        tail.push(0x80 | (rest & 0x3f) as u8);
        rest >>= 6;
        room -= 1;
    }
    let lead = (0xffu16 << (8 - tail.len() - 1)) as u8 | rest as u8;
    out.push(lead);
    out.extend(tail.iter().rev());
}

/// Fixed-predictor residuals of `x` at `order` (0–4), from sample `order` on.
fn residual(x: &[i32], order: usize, out: &mut Vec<i32>) {
    out.clear();
    for i in order..x.len() {
        let r = match order {
            0 => x[i],
            1 => x[i] - x[i - 1],
            2 => x[i] - 2 * x[i - 1] + x[i - 2],
            3 => x[i] - 3 * x[i - 1] + 3 * x[i - 2] - x[i - 3],
            _ => x[i] - 4 * x[i - 1] + 6 * x[i - 2] - 4 * x[i - 3] + x[i - 4],
        };
        out.push(r);
    }
}
fn zigzag(r: i32) -> u64 {
    ((r << 1) ^ (r >> 31)) as u32 as u64
}
/// The best Rice parameter for `values` and its cost in bits.
fn rice(values: &[i32]) -> (u32, u64) {
    let n = values.len() as u64;
    if n == 0 {
        return (0, 0);
    }
    let sum: u64 = values.iter().map(|&r| zigzag(r)).sum();
    let mean = sum / n;
    let guess = if mean == 0 { 0 } else { 63 - mean.leading_zeros() };
    let cost = |k: u32| n * (k as u64 + 1) + values.iter().map(|&r| zigzag(r) >> k).sum::<u64>();
    // Around the mean's size, within what the format's 4-bit field holds
    // (loud residuals past it stay at the largest; VERBATIM wins those).
    let mut best = (guess.min(MAX_RICE), u64::MAX);
    for k in guess.saturating_sub(1).min(MAX_RICE)..=(guess + 1).min(MAX_RICE) {
        let c = cost(k);
        if c < best.1 {
            best = (k, c);
        }
    }
    best
}
/// The residual's coding: partition order, each partition's parameter, and
/// the total bits (with its 2-bit method and 4-bit order fields).
fn partitions(residual: &[i32], block: usize, order: usize) -> (u32, Vec<u32>, u64) {
    let mut best: Option<(u32, Vec<u32>, u64)> = None;
    for p in 0..=MAX_PARTITION_ORDER {
        let parts = 1usize << p;
        if block % parts != 0 || block / parts <= order {
            break;
        }
        let size = block / parts;
        let mut params = Vec::with_capacity(parts);
        let mut bits = 6u64;
        let mut at = 0;
        for i in 0..parts {
            let len = if i == 0 { size - order } else { size };
            let (k, c) = rice(&residual[at..at + len]);
            params.push(k);
            bits += 4 + c;
            at += len;
        }
        if best.as_ref().is_none_or(|b| bits < b.2) {
            best = Some((p, params, bits));
        }
    }
    best.expect("partition order 0 always fits")
}

fn subframe(x: &[i32], bits: &mut Bits) {
    if x.iter().all(|&v| v == x[0]) {
        bits.put(0, 1);
        bits.put(0b000000, 6);
        bits.put(0, 1);
        bits.signed(x[0] as i64, 16);
        return;
    }
    let verbatim = 16 * x.len() as u64;
    let mut best: Option<(usize, Vec<i32>, u32, Vec<u32>, u64)> = None;
    let mut r = Vec::with_capacity(x.len());
    for order in 0..=4usize.min(x.len().saturating_sub(1)) {
        residual(x, order, &mut r);
        let (p, params, cost) = partitions(&r, x.len(), order);
        let total = cost + 16 * order as u64;
        if best.as_ref().is_none_or(|b| total < b.4) {
            best = Some((order, r.clone(), p, params, total));
        }
    }
    match best {
        Some((order, r, p, params, total)) if total < verbatim => {
            bits.put(0, 1);
            bits.put(0b001000 | order as u64, 6);
            bits.put(0, 1);
            for &v in &x[..order] {
                bits.signed(v as i64, 16);
            }
            bits.put(0b00, 2);
            bits.put(p as u64, 4);
            let size = x.len() >> p;
            let mut at = 0;
            for (i, &k) in params.iter().enumerate() {
                let len = if i == 0 { size - order } else { size };
                bits.put(k as u64, 4);
                for &v in &r[at..at + len] {
                    let u = zigzag(v);
                    bits.unary_zeros(u >> k);
                    bits.put(u, k);
                }
                at += len;
            }
        }
        _ => {
            bits.put(0, 1);
            bits.put(0b000001, 6);
            bits.put(0, 1);
            for &v in x {
                bits.signed(v as i64, 16);
            }
        }
    }
}

/// `samples` (16 kHz mono, −1…1) as a FLAC file.
pub fn encode(samples: &[f32]) -> Vec<u8> {
    let pcm: Vec<i32> = samples
        .iter()
        .map(|s| (s.clamp(-1., 1.) * 32767.).round() as i32)
        .collect();
    let total = pcm.len() as u64;
    let mut out = Vec::with_capacity(pcm.len());
    out.extend_from_slice(b"fLaC");
    // The last (and only) metadata block: STREAMINFO, 34 bytes.
    out.extend_from_slice(&[0x80, 0, 0, 34]);
    let mut info = Bits::new();
    info.put(BLOCK as u64, 16);
    info.put(BLOCK as u64, 16);
    info.put(0, 24); // frame sizes unknown
    info.put(0, 24);
    info.put(SAMPLE_RATE as u64, 20);
    info.put(0, 3); // one channel
    info.put(15, 5); // 16 bits
    info.put(total, 36);
    info.put(0, 32); // MD5 unknown (zeros)
    info.put(0, 32);
    info.put(0, 32);
    info.put(0, 32);
    out.extend_from_slice(&info.out);
    for (frame, block) in pcm.chunks(BLOCK).enumerate() {
        let mut header = vec![0xff, 0xf8];
        // Block size: 4096 (code 12), else a 16-bit size after the number;
        // 16 kHz (code 5); mono, 16-bit.
        let code = if block.len() == BLOCK { 12u8 } else { 7 };
        header.push((code << 4) | 0x05);
        header.push(0x08);
        utf8_number(frame as u64, &mut header);
        if code == 7 {
            header.extend_from_slice(&((block.len() - 1) as u16).to_be_bytes());
        }
        header.push(crc8(&header));
        let mut bits = Bits::new();
        subframe(block, &mut bits);
        bits.align();
        let start = out.len();
        out.extend_from_slice(&header);
        out.extend_from_slice(&bits.out);
        let crc = crc16(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn speechy(seconds: f64) -> Vec<f32> {
        let n = (seconds * SAMPLE_RATE as f64) as usize;
        let mut seed = 7u32;
        (0..n)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 16) as f32 / 65536. - 0.5;
                let t = i as f32 / SAMPLE_RATE as f32;
                let voice = (t * 2. * std::f32::consts::PI * 180.).sin() * 0.3
                    + (t * 2. * std::f32::consts::PI * 360.).sin() * 0.1;
                // Speech with pauses: a syllable envelope and quiet gaps.
                let env = ((t * 3.).sin().max(0.)).powf(0.5);
                voice * env + noise * 0.01
            })
            .collect()
    }
    /// Full-scale noise (and clipping) leaves residuals too loud for any Rice
    /// parameter: the block goes VERBATIM, a little larger than the samples.
    #[test]
    fn loud_noise_never_overflows_and_goes_verbatim() {
        let mut seed = 1u32;
        let noise: Vec<f32> = (0..20_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if seed % 7 == 0 { 1.5 } else { (seed >> 8) as f32 / (1u32 << 23) as f32 * 2. - 1. }
            })
            .collect();
        let flac = encode(&noise);
        assert!(flac.len() > noise.len() * 2, "noise doesn't shrink");
        assert!(flac.len() < noise.len() * 2 + 4000, "but only a header and frame overhead more");
    }
    #[test]
    fn numbers_are_utf8_coded() {
        let mut v = vec![];
        utf8_number(0x7f, &mut v);
        assert_eq!(v, [0x7f]);
        v.clear();
        utf8_number(0x80, &mut v);
        assert_eq!(v, [0xc2, 0x80]);
        v.clear();
        utf8_number(0x800, &mut v);
        assert_eq!(v, [0xe0, 0xa0, 0x80]);
        v.clear();
        utf8_number(0x7ff, &mut v);
        assert_eq!(v, [0xdf, 0xbf]);
        v.clear();
        utf8_number(0x400, &mut v);
        assert_eq!(v, [0xd0, 0x80]);
    }
    #[test]
    fn streaminfo_carries_the_length_and_speech_shrinks() {
        let samples = speechy(10.25);
        let flac = encode(&samples);
        assert_eq!(&flac[..4], b"fLaC");
        let b = &flac[8..42];
        let rate = ((b[10] as u32) << 12) | ((b[11] as u32) << 4) | (b[12] as u32 >> 4);
        let channels = ((b[12] >> 1) & 7) + 1;
        let total = ((b[13] as u64 & 0x0f) << 32)
            | ((b[14] as u64) << 24)
            | ((b[15] as u64) << 16)
            | ((b[16] as u64) << 8)
            | b[17] as u64;
        assert_eq!((rate, channels, total), (16_000, 1, samples.len() as u64));
        assert!(flac.len() < samples.len() * 2 * 7 / 10, "{} of {}", flac.len(), samples.len() * 2);
        // Silence is a handful of bytes a block.
        assert!(encode(&vec![0.; 16_000 * 60]).len() < 4000);
    }
    /// The system decoder reads it back sample for sample.
    #[test]
    fn the_system_decoder_reads_it_back_exactly() {
        let converter = std::path::Path::new("/usr/bin/afconvert");
        if !converter.exists() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("pm-flac-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let samples = speechy(3.3);
        std::fs::write(dir.join("a.flac"), encode(&samples)).unwrap();
        let ok = std::process::Command::new(converter)
            .args(["-f", "WAVE", "-d", "LEI16"])
            .arg(dir.join("a.flac"))
            .arg(dir.join("a.wav"))
            .status()
            .unwrap()
            .success();
        assert!(ok, "afconvert refused the FLAC");
        let wav = std::fs::read(dir.join("a.wav")).unwrap();
        let data = wav.windows(4).position(|w| w == b"data").unwrap() + 8;
        let decoded: Vec<i16> = wav[data..]
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        let expected: Vec<i16> = samples
            .iter()
            .map(|s| (s.clamp(-1., 1.) * 32767.).round() as i16)
            .collect();
        assert_eq!(decoded.len(), expected.len());
        assert!(decoded == expected, "lossless round trip");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
