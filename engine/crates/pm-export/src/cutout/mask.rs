//! The mask of a subject: how much of the picture it takes, and how it lies over a frame.

/// A mask value at or above this counts as the subject.
pub(crate) const INSIDE: u8 = 128;

/// An 8-bit mask, rows tightly packed, the way the frame's samples lie.
#[derive(Clone)]
pub(crate) struct Mask {
    pub data: Vec<u8>,
    pub w: usize,
    pub h: usize,
}

impl Mask {
    pub(crate) fn coverage(&self) -> f64 {
        self.data.iter().filter(|&&v| v >= INSIDE).count() as f64 / self.data.len().max(1) as f64
    }

    /// Halfway between this one and `next`, unless they are of different
    /// shots or something moves too fast to say.
    pub(crate) fn between(&self, next: &Self) -> Option<Self> {
        if (self.w, self.h) != (next.w, next.h) {
            return None;
        }
        let pairs = || self.data.iter().zip(&next.data);
        let apart = pairs().filter(|&(&a, &b)| a.abs_diff(b) > 100).count();
        if apart * 200 > self.data.len() {
            return None;
        }
        Some(Self { data: pairs().map(|(&a, &b)| a.midpoint(b)).collect(), ..*self })
    }

    /// The mask at `w` × `h`, bilinear.
    pub(crate) fn scaled(&self, w: usize, h: usize) -> Vec<u8> {
        if (self.w, self.h) == (w, h) {
            return self.data.clone();
        }
        let taps = |out: usize, len: usize| -> Vec<(usize, usize, u32)> {
            (0..out)
                .map(|i| {
                    let at = ((i as f64 + 0.5) * len as f64 / out as f64 - 0.5)
                        .clamp(0.0, (len - 1) as f64);
                    let low = at as usize;
                    (low, (low + 1).min(len - 1), ((at - low as f64) * 256.0) as u32)
                })
                .collect()
        };
        let (across, down) = (taps(w, self.w), taps(h, self.h));
        let mut out = vec![0u8; w * h];
        for (row, &(y0, y1, fy)) in out.chunks_exact_mut(w).zip(&down) {
            let (a, b) = (&self.data[y0 * self.w..][..self.w], &self.data[y1 * self.w..][..self.w]);
            for (d, &(x0, x1, fx)) in row.iter_mut().zip(&across) {
                let mix = |r: &[u8]| u32::from(r[x0]) * (256 - fx) + u32::from(r[x1]) * fx;
                *d = ((mix(a) * (256 - fy) + mix(b) * fy + (1 << 15)) >> 16) as u8;
            }
        }
        out
    }

    /// An upright mask turned to lie like a buffer that is shown with `orientation`.
    pub(crate) fn as_stored(self, orientation: u32) -> Self {
        if orientation == 1 {
            return self;
        }
        let (w, h) = if matches!(orientation, 6 | 8) { (self.h, self.w) } else { (self.w, self.h) };
        let mut data = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let (ux, uy) = upright(orientation, (self.w, self.h), (x, y));
                data.push(self.data[uy * self.w + ux]);
            }
        }
        Self { data, w, h }
    }
}

/// Where the sample stored at `x`, `y` shows in an upright picture of `w` × `h`.
pub(crate) fn upright(orientation: u32, (w, h): (usize, usize), (x, y): (usize, usize)) -> (usize, usize) {
    match orientation {
        6 => (w - 1 - y, x),
        8 => (y, h - 1 - x),
        3 => (w - 1 - x, h - 1 - y),
        _ => (x, y),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mask_scales_and_turns_with_its_frame() {
        let (a, b) = (Mask { data: vec![0, 255], w: 2, h: 1 }, Mask { data: vec![100, 255], w: 2, h: 1 });
        assert_eq!(a.between(&b).unwrap().data, [50, 255]);
        assert!(a.between(&Mask { data: vec![255, 0], w: 2, h: 1 }).is_none());
        let m = Mask { data: vec![0, 255], w: 2, h: 1 };
        assert_eq!(m.scaled(4, 2), [0, 64, 191, 255, 0, 64, 191, 255]);
        // Shown a quarter turn clockwise, the picture's top right is stored top left.
        let upright = |o| Mask { data: vec![1, 2, 3, 4, 5, 6], w: 2, h: 3 }.as_stored(o);
        let right = upright(6);
        assert_eq!((right.w, right.h, right.data), (3, 2, vec![2, 4, 6, 1, 3, 5]));
        let left = upright(8);
        assert_eq!((left.w, left.h, left.data), (3, 2, vec![5, 3, 1, 6, 4, 2]));
        assert_eq!(upright(3).data, [6, 5, 4, 3, 2, 1]);
    }
}
