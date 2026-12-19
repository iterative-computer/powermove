/// A counter-based generator: the dither of a sample depends only on its
/// index and channel, so chunked and whole renders write the same bytes.
#[inline]
pub fn dither_bits(frame: u64, channel: usize) -> u64 {
    let mut z = frame.wrapping_mul(64).wrapping_add(channel as u64) ^ 0x5EED_D17E;
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Quantized little-endian bytes and the offline clipping indication.
pub fn pcm24(sample: f32) -> ([u8; 3], bool) {
    let x = (f64::from(sample) * 8_388_608.0).round();
    let clipped = !(-8_388_608.0..=8_388_607.0).contains(&x);
    let [a, b, c, _] = (x.clamp(-8_388_608.0, 8_388_607.0) as i32).to_le_bytes();
    ([a, b, c], clipped)
}
