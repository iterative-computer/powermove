//! Uses a repository font on every OS. No platform font registry or renderer.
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
            cut: None,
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
