//! Point geometry for the New Project sheet, independent of AppKit.
pub const TILES: [(&str, u32, u32); 4] = [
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
    pub fn fit(width: &str, height: &str) -> Option<Self> {
        let w = width.trim().parse::<u32>().ok()?;
        let h = height.trim().parse::<u32>().ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let (mut a, mut b) = (w, h);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let scale = (272. / f64::from(w)).min(208. / f64::from(h));
        Some(Self {
            width: (f64::from(w) * scale).max(1.),
            height: (f64::from(h) * scale).max(1.),
            ratio: (w / a, h / a),
        })
    }
}

// Row tops in the fixed-height sheet. HDR borrows space from the three
// section gaps rather than moving the footer or resizing the sheet.
pub fn row_top(index: usize, hdr: bool) -> f64 {
    64. + 46. * index as f64 + index.div_ceil(2).min(3) as f64 * if hdr { 4. } else { 18. }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_fits_presets_and_custom_dimensions() {
        for ((_, w, h), ratio, width, height) in [
            (TILES[0], (16, 9), 272., 153.),
            (TILES[1], (9, 16), 117., 208.),
            (TILES[2], (4, 5), 166.4, 208.),
            (TILES[3], (1, 1), 208., 208.),
        ] {
            let c = Canvas::fit(&w.to_string(), &h.to_string()).unwrap();
            assert_eq!(c.ratio, ratio);
            assert!((c.width - width).abs() < 0.01 && (c.height - height).abs() < 0.01);
        }
        assert_eq!(Canvas::fit(" 3840", "2160").unwrap().ratio, (16, 9));
        assert_eq!(Canvas::fit("3440", "1440").unwrap().ratio, (43, 18));
        assert_eq!(Canvas::fit("16", "8192").unwrap().width, 1.);
        for bad in ["", "0", "1x", "-8"] {
            assert!(Canvas::fit(bad, "1080").is_none());
            assert!(Canvas::fit("1920", bad).is_none());
        }
    }

    #[test]
    fn rows_clear_footer_in_both_modes() {
        for (hdr, last) in [(false, 6), (true, 7)] {
            assert_eq!(row_top(0, hdr), 64.);
            for i in 1..=last {
                assert!(row_top(i, hdr) - row_top(i - 1, hdr) >= 46.);
            }
            assert!(row_top(last, hdr) + 34. <= 436.);
        }
    }
}
