//! An SVG that needs fonts belongs on the desktop. A worker must get outlines.
#![cfg(target_os = "linux")]

use pm_media::image::svg::SvgDocument;
use pm_render::vector::svg::document;
use pm_text::font::FontBytes;
use pm_text::project_fonts::{Descriptors, FileFace, FontSet, FontsLock, LockedFace, sha256_hex};
use std::sync::Arc;

fn project_font(family: &str) -> Arc<FontSet> {
    let bytes = pm_text::registry::BUNDLED_FONTS[2];
    let mut lock = FontsLock::default();
    let file = FileFace {
        sha256: sha256_hex(bytes),
        face_index: 0,
        descriptors: Descriptors {
            weight: 400.,
            ..Default::default()
        },
    };
    lock.insert(family, "Regular", LockedFace::File(file));
    let (set, _) = FontSet::load(&lock, |_| Some(FontBytes::new(bytes.to_vec())));
    Arc::new(set.unwrap())
}

fn pixels(path: &std::path::Path) -> Vec<u8> {
    let pixels = document(path).unwrap().0.raster(200, 40).rgba;
    assert!(pixels.chunks_exact(4).any(|p| p[3] > 0));
    pixels
}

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
    let error = SvgDocument::open(&path).err().unwrap().to_string();
    assert!(error.contains("outlines"), "{error}");
    let error = document(&path).unwrap_err();
    assert!(error.contains("outlines"), "{error}");

    let mut live = pm_render::text::host::RenderFonts::new(pm_text::host::FontBroker::new());
    let still = SvgDocument::open(&path).unwrap();
    assert!(!still.tree().root().children().is_empty());
    assert!(
        still
            .tree()
            .fontdb()
            .faces()
            .any(|face| { face.families.iter().any(|(name, _)| name == "Inter") })
    );
    assert!(!document(&path).unwrap().0.raw_text_fill_paths().is_empty());

    let bundled = pixels(&path);
    let absent = dir.path().join("absent.svg");
    std::fs::write(&absent, svg("'Uninstalled Family 7429'")).unwrap();
    assert!(SvgDocument::open(&absent).is_err());
    assert!(document(&absent).is_err());

    // The same bytes under a project's family name must work in both SVG
    // readers, even though the still reader parses on another thread.
    live.broker
        .set_project_fonts(1, Some(project_font("Uninstalled Family 7429")));
    live.use_project(1);
    let project = live.with_svg_fonts(|| {
        assert!(
            !SvgDocument::open(&absent)
                .unwrap()
                .tree()
                .root()
                .children()
                .is_empty()
        );
        pixels(&absent)
    });
    assert!(project != bundled);
    live.use_project(2);
    live.with_svg_fonts(|| {
        assert!(SvgDocument::open(&absent).is_err());
        assert!(document(&absent).is_err());
    });

    // A project face also wins over a namesake in the bundle. Do not
    // reuse a cached drawing or its raster when the project changes.
    live.broker
        .set_project_fonts(1, Some(project_font("Inter")));
    live.use_project(1);
    live.with_svg_fonts(|| assert!(pixels(&path) == project));
    assert!(pixels(&path) == bundled);
}
