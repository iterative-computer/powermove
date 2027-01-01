//! The New Project sheet's shapes and its preview's geometry, free of AppKit.
pub const SHAPES: [(&str, u32, u32); 4] = [
    ("Wide", 1920, 1080),
    ("Vertical", 1080, 1920),
    ("Portrait", 1080, 1350),
    ("Square", 1080, 1080),
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Canvas {
    pub width: f64,
    pub height: f64,
    pub ratio: (u32, u32),
}

impl Canvas {
    /// The canvas a size makes, as large as fits a square of `side`.
    pub fn fit(width: &str, height: &str, side: f64) -> Option<Self> {
        let w = width.trim().parse::<u32>().ok()?;
        let h = height.trim().parse::<u32>().ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let (mut a, mut b) = (w, h);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let scale = side / f64::from(w.max(h));
        Some(Self {
            width: (f64::from(w) * scale).round().max(1.),
            height: (f64::from(h) * scale).round().max(1.),
            ratio: (w / a, h / a),
        })
    }
    /// The [`SHAPES`] entry with these proportions.
    pub fn shape(self) -> Option<usize> {
        let (a, b) = (u64::from(self.ratio.0), u64::from(self.ratio.1));
        SHAPES
            .iter()
            .position(|(_, w, h)| a * u64::from(*h) == b * u64::from(*w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_preview_fits_every_shape_and_custom_sizes() {
        for (index, ratio, width, height) in [
            (0, (16, 9), 160., 90.),
            (1, (9, 16), 90., 160.),
            (2, (4, 5), 128., 160.),
            (3, (1, 1), 160., 160.),
        ] {
            let (_, w, h) = SHAPES[index];
            let c = Canvas::fit(&w.to_string(), &h.to_string(), 160.).unwrap();
            assert_eq!((c.ratio, c.width, c.height), (ratio, width, height));
            assert_eq!(c.shape(), Some(index));
        }
        let uhd = Canvas::fit(" 3840", "2160", 160.).unwrap();
        assert_eq!((uhd.ratio, uhd.shape()), ((16, 9), Some(0)));
        let film = Canvas::fit("3440", "1440", 160.).unwrap();
        assert_eq!((film.ratio, film.shape()), ((43, 18), None));
        assert_eq!(Canvas::fit("16", "8192", 160.).unwrap().width, 1.);
        for bad in ["", "0", "1x", "-8"] {
            assert!(Canvas::fit(bad, "1080", 160.).is_none());
            assert!(Canvas::fit("1920", bad, 160.).is_none());
        }
    }

    #[test]
    fn every_shape_is_a_resolution_the_menu_lists() {
        for (_, w, h) in SHAPES {
            assert!(pm_builtins::RESOLUTIONS.iter().any(|(_, a, b)| (*a, *b) == (w, h)));
        }
    }
}
