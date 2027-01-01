//! The Linux decoder serves both playback and export.
#![cfg(target_os = "linux")]

mod common;

use pm_media::decode::service::{DecodeService, MediaSource, ServiceConfig};
use pm_media::decode::{Backend, DecodePurpose};

#[test]
fn prores_playback_and_export_keep_the_same_samples() {
    let service = DecodeService::new(ServiceConfig::default());
    for (name, bits, alpha) in [
        ("prores422.mov", 10, false),
        ("prores4444-alpha.mov", 12, true),
    ] {
        let source = MediaSource::open(&common::fixtures_dir().join(name)).unwrap();
        let mut play = service.session(&source, 1, DecodePurpose::Display).unwrap();
        let mut export = service.session(&source, 2, DecodePurpose::Export).unwrap();
        assert_eq!(play.info().backend, Backend::Ffmpeg);
        for n in [0, 1, 2, source.pts.len() - 1, 1] {
            let picture = play.frame(n).unwrap();
            assert_eq!(
                (picture.format.bits, picture.format.has_alpha()),
                (bits, alpha)
            );
            assert_eq!(
                picture.md5_hex().unwrap(),
                export.frame(n).unwrap().md5_hex().unwrap()
            );
        }
    }
}

#[test]
fn prores_raw_is_refused_before_indexing() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = std::fs::read(common::fixtures_dir().join("prores422.mov")).unwrap();
    let entry = bytes.windows(4).position(|w| w == b"apch").unwrap();
    for tag in [b"aprn", b"aprh"] {
        let mut raw = bytes.clone();
        raw[entry..entry + 4].copy_from_slice(tag);
        let path = dir.path().join("camera.mov");
        std::fs::write(&path, raw).unwrap();
        let err = MediaSource::open(&path).err().expect("ProRes RAW");
        assert!(
            err.is_unsupported() && err.to_string().contains("ProRes RAW"),
            "{err}"
        );
    }
}
