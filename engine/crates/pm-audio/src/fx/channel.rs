//! Channel tools: stereo, mono, swap, one side to both, and balance. (The
//! `source` pick of one channel of a multi-channel file happens where the
//! clip's channels fold into the mix, before any effect.)

use super::Values;

#[derive(Clone, Debug, Default)]
pub struct Channel {
    mode: u8,
    left: f32,
    right: f32,
}

impl Channel {
    pub fn configure(&mut self, v: &Values) {
        self.mode = v.get("mode").round().clamp(0.0, 4.0) as u8;
        let pan = (v.get("pan").clamp(-100.0, 100.0) / 100.0) as f32;
        // Balance: the far side comes down, the centre stays at unity.
        self.left = if pan > 0.0 { 1.0 - pan } else { 1.0 };
        self.right = if pan < 0.0 { 1.0 + pan } else { 1.0 };
    }

    pub fn run(&mut self, buf: &mut [Vec<f32>], i0: usize, i1: usize) {
        if buf.len() < 2 {
            return;
        }
        let (l, rest) = buf.split_at_mut(1);
        let (l, r) = (&mut l[0], &mut rest[0]);
        for i in i0..i1 {
            let (a, b) = (l[i], r[i]);
            let (x, y) = match self.mode {
                1 => {
                    let m = (a + b) * 0.5;
                    (m, m)
                }
                2 => (b, a),
                3 => (a, a),
                4 => (b, b),
                _ => (a, b),
            };
            l[i] = x * self.left;
            r[i] = y * self.right;
        }
    }
}
