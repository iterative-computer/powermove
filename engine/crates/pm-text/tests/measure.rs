//! Uses a repository font on every OS. No platform font registry or renderer.
#[cfg(feature = "level2")]
use pm_text::level2::{Level2, StyleSpan};
use pm_text::{
    compat::{Compat, TextContent},
    font::*,
    measure::*,
};

fn font() -> FontBytes {
    FontBytes::new(include_bytes!("fixtures/Geist-Variable.ttf").to_vec())
}
fn content(text: &str) -> TextContent {
    TextContent {
        text: text.into(),
        font: Some("Geist".into()),
        size: Some(40.0),
        weight: Some(400.0),
        ..Default::default()
    }
}
#[cfg(feature = "level2")]
fn engine() -> Level2 {
    let mut e = Level2::new();
    assert!(e.add_font("geist", font(), "Geist") > 0);
    e.set_fallback_families(&["Geist".into()]);
    e
}
struct ReadyFont(FaceInfo);
impl ReadyFont {
    fn new() -> Self {
        let data = font();
        Self(FaceInfo {
            facts: FaceFacts::of(data.as_slice(), 0),
            data,
            index: 0,
            blob: "geist".into(),
            coords: vec![],
            synthetic_bold: false,
            synthetic_italic: false,
            custom: true,
            web: None,
            synthesized_hyphens: [None; 2],
            postscript_name: "Geist".into(),
            typeface_key: "geist".into(),
            fallback_key: None,
        })
    }
}
impl FontResolver for ReadyFont {
    fn face(&self, _: FaceId) -> &FaceInfo {
        &self.0
    }
    fn family(&mut self, _: &str, _: &FontDesc) -> Option<FaceId> {
        Some(0)
    }
    fn standard(&mut self, _: &FontDesc) -> Option<FaceId> {
        Some(0)
    }
    fn fallback_for_char(&mut self, _: &FontDesc, _: u32, _: FaceId, _: bool) -> Option<FaceId> {
        None
    }
    fn last_resort(&mut self, _: &FontDesc) -> Option<FaceId> {
        Some(0)
    }
    fn variable_face(&mut self, _: &str) -> Option<FaceId> {
        Some(0)
    }
}
#[test]
fn compatibility_measurement_uses_the_existing_authored_layout() {
    let mut e = Compat::new(ReadyFont::new());
    let d = content("Hello motion\nWorld");
    let caret = e.caret_layout(&d);
    let units = e.glyph_layout(&d);
    let actual = measure_compat(&mut e, &d).unwrap();
    assert_eq!(actual.level, LayoutLevel::Compat1);
    assert_eq!(actual.lines.len(), caret.lines.len());
    assert_eq!(actual.units, units);
    for (a, b) in actual.lines.iter().zip(&caret.lines) {
        assert_eq!(a.bounds.x0, b.x);
        assert_eq!(a.bounds.width(), b.width);
        assert_eq!(a.baseline, b.baseline);
        assert_eq!(a.caret, b.boundaries);
    }
    assert_eq!(actual.ink, InkBounds::NotMeasured);
}
#[test]
fn invalid_numbers_are_reported_before_shaping() {
    let mut e = Compat::new(ReadyFont::new());
    let mut d = content("hi");
    d.size = Some(f64::NAN);
    assert_eq!(measure_compat(&mut e, &d), Err(MeasureError::InvalidValue("size")));
    d.size = Some(40.0);
    d.axes = vec![("wdth".into(), f64::INFINITY)];
    assert_eq!(
        measure_compat(&mut e, &d),
        Err(MeasureError::InvalidValue("fontAxis"))
    );
}
#[cfg(feature = "level2")]
mod native {
    use super::*;
    #[test]
    fn font_backed_widths_and_per_line_metrics_equal_the_shaper() {
        let mut e = engine();
        let d = content("Hello\nMotion");
        let shaped = e.layout(&d);
        let m = measure_level2(&mut e, &d, &[]).unwrap();
        assert_eq!(m.lines.len(), 2);
        assert_eq!(m.level, LayoutLevel::Native2);
        for (a, b) in m.lines.iter().zip(shaped.lines) {
            assert_eq!(a.bounds.width(), b.width);
            assert_eq!(a.baseline, b.baseline);
            assert_eq!(a.font_ascent, Some(b.ascent));
            assert_eq!(a.font_descent, Some(b.descent));
            assert_eq!(a.bounds.height(), b.height);
        }
        assert_eq!(m.units, shaped.units);
        assert!(m.layout_bounds.width() > 40.0);
    }
    #[test]
    fn paragraph_boxes_and_alignment_are_separate_from_content_bounds() {
        for (align, x) in [("left", 0.0), ("center", -100.0), ("right", -200.0)] {
            let mut d = content("Hi");
            d.paragraph = Some(true);
            d.box_width = Some(200.0);
            d.box_height = Some(120.0);
            d.align = Some(align.into());
            let m = measure_level2(&mut engine(), &d, &[]).unwrap();
            let b = m.paragraph_box.unwrap();
            assert_eq!(b.x0, x);
            assert_eq!(b.width(), 200.0);
            assert_eq!(b.height(), 120.0);
            assert!(m.layout_bounds.width() < b.width());
            assert_eq!(
                (m.layout_bounds.x0 + m.layout_bounds.x1) / 2.0,
                match align {
                    "left" => m.layout_bounds.width() / 2.0,
                    "right" => -m.layout_bounds.width() / 2.0,
                    _ => 0.0,
                }
            );
        }
    }
    #[test]
    fn blank_text_keeps_real_line_metrics_and_one_caret() {
        let m = measure_level2(&mut engine(), &content(""), &[]).unwrap();
        assert_eq!(m.lines.len(), 1);
        assert_eq!(m.source_length, 0);
        assert_eq!(m.lines[0].caret.len(), 1);
        assert!(m.lines[0].font_ascent.unwrap() > 0.0);
        assert!(m.layout_bounds.height() > 0.0);
        assert!(m.units.characters.is_empty());
        let m = measure_level2(&mut engine(), &content("\n\n"), &[]).unwrap();
        assert_eq!(m.lines.len(), 3);
    }
    #[test]
    fn styles_and_variable_axes_participate_in_font_measurement() {
        let mut e = engine();
        let d = content("Motion design");
        let base = measure_level2(&mut e, &d, &[]).unwrap();
        let mut larger = d.clone();
        larger.size = Some(80.0);
        let m = measure_level2(
            &mut e,
            &d,
            &[StyleSpan {
                start: 0,
                end: 6,
                content: larger,
            }],
        )
        .unwrap();
        assert!(m.layout_bounds.width() > base.layout_bounds.width());
        let mut bold = d.clone();
        bold.axes = vec![("wght".into(), 900.0)];
        let b = measure_level2(&mut e, &bold, &[]).unwrap();
        assert_ne!(base.layout_bounds.width(), b.layout_bounds.width());
    }
    #[test]
    fn missing_fonts_and_uncovered_glyphs_are_explicit_failures() {
        assert_eq!(
            measure_level2(&mut Level2::new(), &content("hello"), &[]),
            Err(MeasureError::NoFonts)
        );
        assert!(matches!(
            measure_level2(&mut engine(), &content("\u{10ffff}"), &[]),
            Err(MeasureError::MissingGlyphs(_))
        ));
    }
    #[test]
    fn measurement_json_round_trip_is_lossless() {
        let m = measure_level2(&mut engine(), &content("Motion\nDesign"), &[]).unwrap();
        assert_eq!(
            serde_json::from_str::<TextMeasurement>(&serde_json::to_string(&m).unwrap()).unwrap(),
            m
        );
    }
}

#[cfg(feature = "level2")]
#[test]
fn native_carets_follow_visual_rtl_order_while_source_offsets_stay_logical() {
    let m = measure_level2(&mut engine(), &content("\u{202e}abc\u{202c}"), &[]).unwrap();
    assert!(m.lines[0].caret.windows(2).any(|p| p[1].x < p[0].x));
    assert!(
        m.lines[0]
            .caret
            .windows(2)
            .all(|p| p[0].index <= p[1].index)
    );
}
