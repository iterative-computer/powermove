use pm_promedia::media::*;

fn info() -> MediaInfo {
    MediaInfo {
        width: 1920,
        height: 1080,
        frame_rate: Rational {
            numerator: 30000,
            denominator: 1001,
        },
        time_base: Rational {
            numerator: 1,
            denominator: 30000,
        },
        start_tick: -10,
        duration_ticks: 30030,
        alpha: true,
        audio_channels: 2,
        audio_sample_rate: 48000,
        colour: "bt709/srgb/full".into(),
    }
}
fn profile(kind: RenditionKind) -> Profile {
    Profile {
        width: if kind == RenditionKind::Proxy {
            960
        } else {
            1920
        },
        height: if kind == RenditionKind::Proxy {
            540
        } else {
            1080
        },
        codec: "intra-alpha".into(),
        container: "mov".into(),
    }
}
fn original() -> Artifact {
    Artifact {
        path: "/synthetic/original.mov".into(),
        fingerprint: [1; 32],
        info: info(),
    }
}
fn output(kind: RenditionKind) -> Artifact {
    let p = profile(kind);
    let mut i = info();
    i.width = p.width;
    i.height = p.height;
    Artifact {
        path: "/synthetic/derived.mov".into(),
        fingerprint: [2; 32],
        info: i,
    }
}
fn catalog(online: bool) -> MediaCatalog {
    let mut c = MediaCatalog::new("project".into()).unwrap();
    c.register("m".into(), [1; 32], info()).unwrap();
    if online {
        c.relink_original("m", original()).unwrap();
    }
    c
}
fn rendition(kind: RenditionKind) -> Rendition {
    Rendition {
        source: [1; 32],
        profile: profile(kind),
        artifact: output(kind),
        online: true,
    }
}
#[test]
fn offline_proxy_only_never_becomes_original() {
    let mut c = catalog(false);
    c.attach("m", RenditionKind::Proxy, rendition(RenditionKind::Proxy))
        .unwrap();
    let s = c.status("m").unwrap();
    assert_eq!(s.availability, Availability::ProxyOnly);
    assert!(s.export_warning);
    assert!(c.resolve("m", None).is_err());
    assert!(c.resolve("m", Some(RenditionKind::Proxy)).is_ok());
}
#[test]
fn relink_original_requires_identity_and_exact_interpretation() {
    let mut c = catalog(false);
    let mut wrong = original();
    wrong.fingerprint = [9; 32];
    assert!(c.relink_original("m", wrong).is_err());
    let mut wrong = original();
    wrong.info.colour = "changed".into();
    assert!(c.relink_original("m", wrong).is_err());
    assert_eq!(c.status("m").unwrap().availability, Availability::Offline);
    c.relink_original("m", original()).unwrap();
    assert!(!c.status("m").unwrap().export_warning);
}
#[test]
fn every_authored_property_is_validated_before_attachment() {
    for n in 0..9 {
        let mut i = output(RenditionKind::Proxy).info;
        match n {
            0 => i.alpha = false,
            1 => i.start_tick += 1,
            2 => i.duration_ticks += 1,
            3 => i.frame_rate.numerator += 1,
            4 => i.time_base.denominator += 1,
            5 => i.audio_channels = 1,
            6 => i.audio_sample_rate = 44100,
            7 => i.colour = "wrong".into(),
            _ => i.width += 1,
        };
        let mut c = catalog(true);
        let mut r = rendition(RenditionKind::Proxy);
        r.artifact.info = i;
        assert!(c.attach("m", RenditionKind::Proxy, r).is_err());
    }
}
#[test]
fn rational_equivalence_and_wrong_source_rejected() {
    assert!(
        Rational {
            numerator: 30,
            denominator: 1
        }
        .equivalent(Rational {
            numerator: 60,
            denominator: 2
        })
    );
    let mut c = catalog(true);
    let mut r = rendition(RenditionKind::Proxy);
    r.source = [4; 32];
    assert!(c.attach("m", RenditionKind::Proxy, r).is_err());
}
