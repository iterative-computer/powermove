//! An SVG that needs fonts belongs on the desktop. A worker must get outlines.
#![cfg(target_os = "linux")]

use pm_media::image::svg::SvgDocument;
use pm_render::vector::svg::document;

#[test]
fn only_a_live_host_resolves_svg_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("title.svg");
    let svg = |family: &str| {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="40">
            <text x="2" y="25" font-family="{family}">Media Offline</text></svg>"#
        )
    };
    std::fs::write(&path, svg("sans-serif")).unwrap();
    assert!(SvgDocument::open(&path).is_err());
    assert!(document(&path).is_err());

    let _live = pm_render::text::host::RenderFonts::new(pm_text::host::FontBroker::new());
    let still = SvgDocument::open(&path).unwrap();
    assert!(!still.tree().root().children().is_empty());
    assert!(still.tree().fontdb().faces().any(|face| {
        face.families.iter().any(|(name, _)| name == "Inter")
    }));
    assert!(!document(&path).unwrap().0.raw_text_fill_paths().is_empty());

    let absent = dir.path().join("absent.svg");
    std::fs::write(&absent, svg("'Uninstalled Family 7429'")).unwrap();
    assert!(SvgDocument::open(&absent).is_err());
    assert!(document(&absent).is_err());
}
