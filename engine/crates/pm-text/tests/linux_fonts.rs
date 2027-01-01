//! The native Linux service must work on a worker thread without a desktop.
#![cfg(all(target_os = "linux", feature = "system"))]

use pm_text::answers::{Query, ReplayResolver};
use pm_text::compat::{TextContent, canvas::canvas_font};
use pm_text::font::{FontBytes, FontDesc, FontResolver, WGHT, has_glyph};
use pm_text::host::{FontService, FontSource};
use pm_text::project_fonts::{
    Descriptors, FileFace, FontSet, FontsLock, LockedFace, is_apples, sha256_hex,
};
use pm_text::registry::{BUNDLED_FONTS, LinuxRegistry, installed_family_axes, interface_fonts};
use std::sync::Arc;

const DESC: FontDesc = FontDesc {
    weight: 650.,
    italic: false,
    size: 48.,
};

#[test]
fn the_bundle_has_licences_and_no_apple_faces() {
    let ui: Vec<_> = interface_fonts().collect();
    assert_eq!(&ui[2..], &BUNDLED_FONTS[2..]);
    // The same bytes, not a second copy of 39 MB.
    assert!(std::iter::zip(&ui[2..], &BUNDLED_FONTS[2..]).all(|(a, b)| a.as_ptr() == b.as_ptr()));
    for face in &ui[..2] {
        assert!(!BUNDLED_FONTS.contains(face));
    }
    for face in &BUNDLED_FONTS[..2] {
        assert!(!ui.contains(face));
    }
    let mut files = 0;
    for dir in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/fonts"))
        .unwrap()
        .flatten()
    {
        if !dir.path().is_dir() {
            continue;
        }
        let name = if dir.file_name() == "inter" { "LICENSE.txt" } else { "OFL.txt" };
        let license = std::fs::read_to_string(dir.path().join(name)).unwrap();
        assert!(license.contains("SIL OPEN FONT LICENSE Version 1.1"));
        for file in std::fs::read_dir(dir.path()).unwrap().flatten() {
            if file.file_name() == name {
                continue;
            }
            let data = std::fs::read(file.path()).unwrap();
            assert!(BUNDLED_FONTS.contains(&data.as_slice()) || ui.contains(&data.as_slice()));
            for (index, face) in read_fonts::FileRef::new(&data).unwrap().fonts().enumerate() {
                face.unwrap();
                assert!(!is_apples(&data, index as u32));
            }
            files += 1;
        }
    }
    assert_eq!(files, BUNDLED_FONTS.len() + 2);
}

#[test]
fn the_seven_queries_replay_over_the_same_bytes() {
    let mut service = FontService::new().unwrap();
    assert_eq!(pm_text::new_text::family(), "Inter");
    let first = service.answer(&[Query::family("Inter", &DESC)]).unwrap();
    let primary = first.faces[0].id;
    let answers = service
        .answer(&[
            Query::family("Inter-Regular", &DESC),
            Query::family("SF Pro Display", &DESC),
            Query::family("Absent Family 474", &DESC),
            Query::standard(&DESC),
            Query::fallback(&DESC, '🌍' as u32, primary, true),
            Query::last_resort(&DESC),
            Query::variable("Inter"),
            Query::em_advance(primary, 48.),
            Query::sbix_metric(primary, 1, 48.),
        ])
        .unwrap();
    let mut r = ReplayResolver::new(&answers);
    for (blob, index) in answers.sources() {
        assert!(!service.origin(&blob).system);
        r.add_font(&blob, index, service.blob(&blob).unwrap(), index);
    }
    assert_eq!(r.family("Inter-Regular", &DESC), Some(primary));
    assert_eq!(r.family("SF Pro Display", &DESC), None);
    assert_eq!(r.family("Absent Family 474", &DESC), None);
    assert_eq!(r.standard(&DESC), Some(primary));
    assert_eq!(r.last_resort(&DESC), Some(primary));
    assert!(r.face(primary).coords.contains(&(WGHT, 650.)));
    let emoji = r
        .fallback_for_char(&DESC, '🌍' as u32, primary, true)
        .unwrap();
    assert!(r.face(emoji).facts.has_color_table);
    assert!(r.variable_face("Inter").is_some());
    assert_eq!(r.em_advance(primary, 48.), None);
    assert_eq!(r.sbix_metric_rect(primary, 1, 48.), None);
    assert!(r.misses.is_empty() && r.pending_blobs.is_empty());
    assert!(service.answer(&[Query::em_advance(u32::MAX, 48.)]).is_err());
}

#[test]
fn exact_names_scripts_and_preflight() {
    let mut r = LinuxRegistry::new();
    let inter = r.family("iNtEr", &DESC).unwrap();
    assert!(
        installed_family_axes("Inter")
            .unwrap()
            .iter()
            .any(|a| a.tag == WGHT)
    );
    assert!(r.family_names().iter().any(|n| n == "JetBrains Mono"));
    assert_eq!(r.family("sans-serif", &DESC), None);
    for ch in "日한नבعথதไ🌍".chars() {
        let id = r.fallback_for_char(&DESC, ch as u32, inter, false).unwrap();
        assert!(has_glyph(r.face(id), ch as u32));
        assert_eq!(
            r.fallback_for_char(&DESC, ch as u32, inter, false),
            Some(id)
        );
    }
    for (font, expected) in [
        (Some("Inter"), None),
        (Some("Gone"), Some(("Gone", "Inter"))),
        (None, Some(("SF Pro Display", "Inter"))),
    ] {
        let d = TextContent {
            font: font.map(Into::into),
            size: Some(50.),
            ..Default::default()
        };
        let canvas = canvas_font(&d, None);
        assert_eq!(canvas.substitution(&d, &mut r).unwrap(), expected);
        assert!(
            canvas
                .substitution(&d, &mut ReplayResolver::new(&Default::default()))
                .is_err()
        );
    }
}

fn project(bytes: &[u8]) -> Option<FontSet> {
    let mut lock = FontsLock::default();
    let file = FileFace {
        sha256: sha256_hex(bytes),
        face_index: 0,
        descriptors: Descriptors {
            postscript_name: "Geist-Regular".into(),
            weight: 400.,
            ..Default::default()
        },
    };
    lock.insert("Inter", "Regular", LockedFace::File(file));
    FontSet::load(&lock, |_| Some(FontBytes::new(bytes.to_vec()))).0
}

#[test]
fn project_beats_installed_and_an_apple_file_is_refused() {
    let mut r = LinuxRegistry::new();
    let bytes = include_bytes!("fixtures/Geist-Variable.ttf");
    let own = Arc::new(project(bytes).unwrap());
    r.use_fonts(Some(&own));
    for id in [
        r.family("Inter", &DESC).unwrap(),
        r.variable_face("Inter").unwrap(),
    ] {
        assert_eq!(r.face(id).data.as_slice(), bytes);
    }
    drop(own);
    r.use_fonts(None);
    let regular = r.family("Inter", &DESC).unwrap();
    assert_eq!(r.face(regular).data.as_slice(), BUNDLED_FONTS[0]);

    // A synthetic vendor tag exercises the refusal without using an Apple file.
    use read_fonts::TableProvider;
    let mut tagged = bytes.to_vec();
    let os = read_fonts::FontRef::new(&tagged).unwrap().os2().unwrap();
    let vendor = os.ach_vend_id().to_be_bytes();
    let start = tagged.windows(4).position(|w| w == vendor).unwrap();
    tagged[start..start + 4].copy_from_slice(b"APPL");
    assert!(is_apples(&tagged, 0));
    assert!(project(&tagged).is_none());
}

#[test]
fn a_process_font_is_visible_until_unregistered() {
    use pm_text::system_fonts::{available_files, register_for_process, unregister_for_process};
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/Geist-Variable.ttf")
        .canonicalize()
        .unwrap();
    let mut registry = LinuxRegistry::new();
    let before = registry.family("Geist", &DESC);
    register_for_process(&path).unwrap();
    assert!(available_files().contains(&path));
    assert!(registry.family("Geist", &DESC).is_some());
    assert!(registry.variable_face("Geist").is_some());
    unregister_for_process(&path).unwrap();
    assert!(!available_files().contains(&path));
    assert_eq!(registry.family("Geist", &DESC), before);
}
