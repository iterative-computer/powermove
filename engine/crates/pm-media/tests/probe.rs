//! Probe (section 13): priming, color interpretation (section 9), field
//! order, nominal rate, variable rate, timecode, UMID, decode cost, poster,
//! filmstrip seed, peaks, and the content hash.

mod common;

use common::*;
use pm_media::probe::timing::PrimingSource;
use pm_media::probe::{AlphaSource, CostClass, FieldOrder, probe};
use pm_media::time::RateMethod;
use pm_protocol::color::{AlphaMode, MatrixCoefficients, Primaries, Range};
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn audio_priming(path: &Path) -> Option<(i64, PrimingSource)> {
    let p = probe(path).unwrap().probe;
    let a = p
        .streams
        .iter()
        .find_map(|s| s.audio.as_ref())
        .expect("an audio stream");
    a.priming.map(|p| (p.samples, p.source))
}

fn tmp_dir() -> TempDir {
    tempfile::Builder::new()
        .prefix("pm-media-probe-")
        .tempdir()
        .unwrap()
}

#[test]
fn priming_from_fixtures() {
    let f = fixtures_dir();
    // FFmpeg's MP3 writer stores LAME's 576-sample delay; +529 decoder delay.
    assert_eq!(
        audio_priming(&f.join("tone.mp3")),
        Some((576 + 529, PrimingSource::LameHeader))
    );
    // FFmpeg's AAC encoder: 1024 in the edit list.
    assert_eq!(
        audio_priming(&f.join("tone.m4a")),
        Some((1024, PrimingSource::EditList))
    );
    assert_eq!(
        audio_priming(&f.join("h264-aac.mov")),
        Some((1024, PrimingSource::EditList))
    );
    // Opus pre-skip.
    assert_eq!(
        audio_priming(&f.join("tone.opus")).map(|p| p.1),
        Some(PrimingSource::Codec)
    );
    assert_eq!(audio_priming(&f.join("tone.flac")), None);
}

/// Apple's encoder: 2112 in an edit list (AudioToolbox through FFmpeg) or
/// in iTunSMPB (`afconvert`, which writes no edit list).
#[test]
fn apple_aac_priming() {
    let dir = tmp_dir();
    let wav = dir.path().join("sine.wav");
    let ok = Command::new(ffmpeg_bin())
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1000:sample_rate=44100",
            "-t",
            "1",
        ])
        .arg(&wav)
        .status()
        .unwrap()
        .success();
    assert!(ok, "ffmpeg could not write a WAV");
    let m4a = dir.path().join("afconvert.m4a");
    let apple = cfg!(target_os = "macos");
    let mut encode = Command::new(if apple { "afconvert".into() } else { ffmpeg_bin() });
    if apple {
        encode.args(["-f", "m4af", "-d", "aac"]).arg(&wav);
    } else {
        encode.args(["-v", "error", "-i"]).arg(&wav);
        encode.args(["-c:a", "aac", "-bitexact", "-use_editlist", "0"]);
    }
    let ok = encode.arg(&m4a).status().unwrap().success();
    assert!(ok, "{encode:?} failed");
    if !apple {
        name_priming_as_apple(&m4a);
    }
    let p = probe(&m4a).unwrap().probe;
    let pr = p
        .streams
        .iter()
        .find_map(|s| s.audio.as_ref())
        .unwrap()
        .priming
        .unwrap();
    assert_eq!((pr.samples, pr.source), (2112, PrimingSource::ITunSmpb));
    assert!(pr.padding.is_some());
}

/// Gives FFmpeg's file (whose `moov` is its last box) the tag Apple's encoder
/// writes, where there is no Apple encoder: `moov/udta/meta/ilst/----`.
fn name_priming_as_apple(m4a: &Path) {
    let bx = |kind: &[u8], body: &[u8]| {
        [&(body.len() as u32 + 8).to_be_bytes()[..], kind, body].concat()
    };
    let text = |kind: &[u8], head: &[u8], value: &[u8]| bx(kind, &[head, value].concat());
    let tag = [
        text(b"mean", &[0; 4], b"com.apple.iTunes"),
        text(b"name", &[0; 4], b"iTunSMPB"),
        text(
            b"data",
            &[0, 0, 0, 1, 0, 0, 0, 0],
            b" 00000000 00000840 0000037C 000000000000AC44 00000000 00000000",
        ),
    ]
    .concat();
    let hdlr = bx(b"hdlr", b"\0\0\0\0\0\0\0\0mdirappl\0\0\0\0\0\0\0\0\0");
    let meta = [vec![0; 4], hdlr, bx(b"ilst", &bx(b"----", &tag))].concat();
    let udta = bx(b"udta", &bx(b"meta", &meta));
    let mut file = std::fs::read(m4a).unwrap();
    let moov = file.windows(4).rposition(|w| w == b"moov").unwrap() - 4;
    let size = u32::from_be_bytes(file[moov..moov + 4].try_into().unwrap());
    // FFmpeg's own, without tags, gives way.
    if let Some(at) = file[moov..].windows(4).position(|w| w == b"udta") {
        file[moov + at..][..4].copy_from_slice(b"free");
    }
    assert_eq!(moov + size as usize, file.len(), "moov comes last");
    file[moov..moov + 4].copy_from_slice(&(size + udta.len() as u32).to_be_bytes());
    file.extend(udta);
    std::fs::write(m4a, file).unwrap();
}

#[test]
fn color_interpretation_follows_section_9() {
    let f = fixtures_dir();
    // Untagged SD video: the shared table's BT.601 coefficients, SMPTE 170M
    // primaries (VIDEO-SD-1), limited range.
    let p = probe(&f.join("hevc.mp4")).unwrap().probe;
    let c = &p.video.unwrap().color;
    assert_eq!(
        (
            c.interpreted.primaries,
            c.interpreted.matrix,
            c.interpreted.range
        ),
        (
            Primaries::Bt601_525,
            MatrixCoefficients::Bt601,
            Range::Limited
        )
    );
    assert!(
        c.defaults_applied
            .iter()
            .any(|d| d.contains("untagged matrix"))
    );
    // ProRes 4444 with alpha.
    let p = probe(&f.join("prores4444-alpha.mov")).unwrap().probe;
    assert_eq!(p.video.unwrap().alpha, Some(AlphaSource::PixelFormat));
    // HEVC with an alpha layer.
    let p = probe(&f.join("hevc-alpha.mov")).unwrap().probe;
    let v = p.video.unwrap();
    assert_eq!(v.alpha, Some(AlphaSource::HevcAlphaLayer));
    // What the stream's own message says is what VideoToolbox makes of it.
    let bytes = std::fs::read(f.join("hevc-alpha.mov")).unwrap();
    let at = bytes.windows(4).position(|w| w == b"hvcC").unwrap();
    let size = u32::from_be_bytes(bytes[at - 4..at].try_into().unwrap()) as usize;
    let hvcc = &bytes[at + 4..at - 4 + size];
    assert_eq!(
        pm_media::bitstream::hevc_alpha_premultiplied(hvcc),
        Some(v.color.interpreted.alpha == AlphaMode::Premultiplied)
    );
}

/// Movies AVFoundation writes in Apple Log and Apple Log 2 (an iPhone's log
/// video): the `logs` atom names the curve and the gamut, which for Apple
/// Log 2 the H.273 tags leave unspecified.
#[test]
fn apple_log_and_apple_log_2_read_from_the_logs_atom() {
    use pm_media::interpret::Origin;
    use pm_protocol::color::Transfer;
    let f = fixtures_dir().join("apple-log");
    for (file, primaries) in [
        ("apple-log-prores.mov", Primaries::Bt2020),
        ("apple-log-2-hevc.mov", Primaries::AppleWideGamut),
    ] {
        let p = probe(&f.join(file)).unwrap().probe;
        let c = &p.video.unwrap().color;
        assert_eq!(c.interpreted.transfer, Transfer::AppleLog, "{file}");
        assert_eq!(c.interpreted.primaries, primaries, "{file}");
        assert_eq!(
            c.interpreted.matrix,
            MatrixCoefficients::Bt2020Ncl,
            "{file}"
        );
        assert!(c.tagged.source.iter().any(|s| s == "logs"), "{file}");
        let logs = Origin::File {
            source: "logs".into(),
        };
        assert_eq!(c.origins.transfer, logs, "{file}");
        assert!(
            !c.defaults_applied
                .iter()
                .any(|d| d.contains("untagged transfer")),
            "{file}"
        );
        if primaries == Primaries::AppleWideGamut {
            assert_eq!(c.origins.primaries, logs, "{file}");
            assert!(
                !c.defaults_applied
                    .iter()
                    .any(|d| d.contains("untagged primaries")),
                "{file}"
            );
        }
    }
}

/// A 10-bit HEVC MOV written by VideoToolbox with these H.273 tags (None:
/// untagged), then `bsf` (an `hevc_metadata` rewrite of the bitstream's VUI)
/// over a stream copy that keeps the tags in the `colr` atom. Without
/// VideoToolbox the pictures are those of a 10-bit clip of pm-render's, and
/// the same rewrite gives its bitstream the tags.
fn hevc10(
    dir: &Path,
    name: &str,
    tags: Option<(&str, &str)>,
    bsf: Option<&str>,
) -> std::path::PathBuf {
    let encoded = dir.join(format!("encoded-{name}"));
    if !cfg!(target_os = "macos") {
        let (primaries, transfer, matrix) = tags.map_or((2, 2, 2), |(primaries, transfer)| {
            assert_eq!(primaries, "bt2020");
            (9, if transfer == "smpte2084" { 16 } else { 18 }, 9)
        });
        let vui = format!(
            "hevc_metadata=colour_primaries={primaries}:transfer_characteristics={transfer}:matrix_coefficients={matrix}:video_full_range_flag=0"
        );
        let vui = bsf.map_or(vui.clone(), |bsf| format!("{vui},{bsf}"));
        let path = dir.join(name);
        let mut copy = Command::new(ffmpeg_bin());
        copy.args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(fixtures_dir().join("../crates/pm-render/tests/fixtures/video/hevc10-2020-limited.mp4"))
            .args(["-c", "copy", "-tag:v", "hvc1", "-bsf:v", &vui]);
        let (primaries, transfer) = tags.unwrap_or(("unknown", "unknown"));
        let matrix = if tags.is_some() { "bt2020nc" } else { "unknown" };
        copy.args(["-color_primaries", primaries, "-color_trc", transfer])
            .args(["-colorspace", matrix, "-color_range", "tv"]);
        let out = copy.arg(&path).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        return path;
    }
    let mut cmd = Command::new(ffmpeg_bin());
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi"])
        .args(["-i", "testsrc2=size=160x90:rate=30:duration=0.5"]);
    let filter = match tags {
        Some((primaries, transfer)) => format!(
            "setparams=color_primaries={primaries}:color_trc={transfer}:colorspace=bt2020nc:range=tv,format=p010le"
        ),
        None => "format=p010le".into(),
    };
    let out = cmd
        .args(["-vf", &filter])
        .args([
            "-c:v",
            "hevc_videotoolbox",
            "-profile:v",
            "main10",
            "-tag:v",
            "hvc1",
        ])
        .arg(&encoded)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let Some(bsf) = bsf else {
        return encoded;
    };
    let path = dir.join(name);
    let (primaries, transfer) = tags.expect("tags to keep in colr");
    let out = Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&encoded)
        .args(["-c", "copy", "-tag:v", "hvc1", "-bsf:v", bsf])
        .args(["-color_primaries", primaries, "-color_trc", transfer])
        .args(["-colorspace", "bt2020nc", "-color_range", "tv"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    path
}

/// An HDR clip is read as HDR from its own tags at import, with no Interpret
/// Footage choice: HLG (also as an iPhone signals it for older decoders,
/// BT.2020 10-bit in the bitstream and HLG in the `colr` atom) and PQ get
/// their tone map for a Standard project; an untagged clip keeps the
/// section 9 defaults; an explicit interpretation saved with a project wins.
#[test]
fn hdr_clips_read_as_hdr_from_their_tags() {
    use pm_media::interpret::{Interpretation, Origin, resolve_video};
    use pm_protocol::color::Transfer;
    let dir = tmp_dir();
    let read = |path: &Path, interp: &Interpretation| {
        let video = probe(path).unwrap().probe.video.unwrap();
        (video.color.tagged.clone(), resolve_video(&video, interp))
    };
    let none = Interpretation::default();
    let hlg = hevc10(
        dir.path(),
        "hlg.mov",
        Some(("bt2020", "arib-std-b67")),
        None,
    );
    let iphone = hevc10(
        dir.path(),
        "iphone.mov",
        Some(("bt2020", "arib-std-b67")),
        Some("hevc_metadata=transfer_characteristics=14"),
    );
    let pq = hevc10(dir.path(), "pq.mov", Some(("bt2020", "smpte2084")), None);
    for (path, transfer) in [
        (&hlg, Transfer::Hlg),
        (&iphone, Transfer::Hlg),
        (&pq, Transfer::Pq),
    ] {
        let (_, r) = read(path, &none);
        let name = path.file_name().unwrap().to_string_lossy();
        assert_eq!(r.transfer.value, transfer, "{name}");
        assert!(
            matches!(r.transfer.origin, Origin::File { .. }),
            "{name}: {:?}",
            r.transfer.origin
        );
        assert_eq!(r.primaries.value, Primaries::Bt2020, "{name}");
        assert_eq!(r.matrix.value, MatrixCoefficients::Bt2020Ncl, "{name}");
        let tone = r.tone_map.unwrap_or_else(|| panic!("{name}: no tone map"));
        assert_eq!(
            (tone.transfer, tone.peak_nits, tone.method),
            (
                transfer,
                1000.0,
                pm_media::interpret::REFERENCE_TONE_MAPPING
            ),
            "{name}"
        );
    }
    // The split signalling really is split: the bitstream says BT.2020 10-bit.
    let out = Command::new(ffmpeg_bin().with_file_name("ffprobe"))
        .args([
            "-v",
            "error",
            "-select_streams",
            "v",
            "-read_intervals",
            "%+#1",
        ])
        .args(["-show_entries", "frame=color_transfer", "-of", "csv=p=0"])
        .arg(&iphone)
        .output()
        .unwrap();
    let frame = String::from_utf8_lossy(&out.stdout);
    assert!(frame.starts_with("bt2020-10"), "{frame}");

    // Untagged 10-bit HEVC: the shared table's SDR defaults (160×90 and 256×144 are SD:
    // SMPTE 170M primaries), no tone map.
    let untagged = hevc10(dir.path(), "untagged.mov", None, None);
    let (tagged, r) = read(&untagged, &none);
    assert_eq!(tagged.transfer, None, "{tagged:?}");
    assert_eq!(
        (r.transfer.value, r.primaries.value),
        (Transfer::DisplayE, Primaries::Bt601_525)
    );
    assert!(matches!(r.transfer.origin, Origin::Default { .. }));
    assert!(r.tone_map.is_none());

    // An interpretation saved with the project keeps its choice.
    let (saved, issues) = Interpretation::from_json(&serde_json::json!({
        "transfer": "displayE", "primaries": "bt709", "toneMapping": "bt2446a"
    }));
    assert!(issues.is_empty(), "{issues:?}");
    let (_, r) = read(&hlg, &saved);
    assert_eq!(
        (r.transfer.value, r.primaries.value),
        (Transfer::DisplayE, Primaries::Bt709)
    );
    assert!(r.transfer.origin.is_override() && r.primaries.origin.is_override());
    assert!(r.tone_map.is_none());
    let (chosen, _) = Interpretation::from_json(&serde_json::json!({"toneMapping": "bt2446a"}));
    let (_, r) = read(&iphone, &chosen);
    assert_eq!(r.transfer.value, Transfer::Hlg);
    assert_eq!(r.tone_map.unwrap().method, 4);
}

/// Packed RGB with alpha first (QuickTime Animation's `argb`), `abgr` and
/// paletted video are R′G′B′: no matrix, full range, like `rgb24` and `gbrp`.
#[test]
fn packed_and_paletted_rgb_video_reads_as_rgb() {
    let dir = tmp_dir();
    for (name, codec, pix) in [
        ("argb.mov", "qtrle", "argb"),
        ("rgb24.mov", "qtrle", "rgb24"),
        ("abgr.nut", "rawvideo", "abgr"),
        ("pal8.mov", "png", "pal8"),
    ] {
        let path = dir.path().join(name);
        let out = Command::new(ffmpeg_bin())
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi"])
            .args(["-i", "testsrc2=size=320x240:rate=24:duration=0.25"])
            .args(["-c:v", codec, "-pix_fmt", pix])
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let video = probe(&path).unwrap().probe.video.unwrap();
        assert!(video.codec.is_rgb(), "{name}");
        assert_eq!(
            (
                video.color.interpreted.matrix,
                video.color.interpreted.range
            ),
            (MatrixCoefficients::Identity, Range::Full),
            "{name}"
        );
    }
}

#[test]
#[ignore]
fn corpus_probe_facts() {
    let c = corpus_dir();
    let v = |name: &str| {
        probe(&c.join(name))
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .probe
    };
    assert_eq!(
        audio_priming(&c.join("sine-aac-at.m4a")),
        Some((2112, PrimingSource::EditList))
    );
    assert_eq!(
        audio_priming(&c.join("sine-lame.mp3")),
        Some((1105, PrimingSource::LameHeader))
    );
    // HD untagged: BT.709; MJPEG reads as full range.
    let x = v("mxf-xdcam422-1080i-tff.mxf");
    let xv = x.video.as_ref().unwrap();
    assert_eq!(xv.color.interpreted.matrix, MatrixCoefficients::Bt709);
    assert_eq!(xv.fields.order, FieldOrder::TopFirst);
    assert!(x.umid.is_some(), "MXF material package UMID");
    assert_eq!(x.timecode.as_ref().map(|t| t.frame), Some(Some(0)));
    assert_eq!(
        v("mjpeg.avi").video.unwrap().color.interpreted.range,
        Range::Full
    );
    // NTSC DV: SD coefficients and 525-line SMPTE 170M primaries (the shared
    // table), bottom field first from the bitstream; PAL DV's 576 lines
    // read BT.470BG.
    let dv = v("dv-ntsc.dv");
    let dvv = dv.video.as_ref().unwrap();
    if dvv.color.tagged.primaries.is_none() {
        assert_eq!(dvv.color.interpreted.primaries, Primaries::Bt601_525);
    }
    assert_eq!(dvv.color.interpreted.matrix, MatrixCoefficients::Bt601);
    assert_eq!(dvv.fields.order, FieldOrder::BottomFirst);
    let pal = v("dv-pal.avi").video.unwrap().color;
    if pal.tagged.primaries.is_none() {
        assert_eq!(pal.interpreted.primaries, Primaries::Bt601_625);
    }
    // Nominal rates (S6 table) and how they were decided.
    for (name, rate, method) in [
        ("h264-422-10.mov", (25, 1), RateMethod::Median),
        ("hevc-main10.mov", (24000, 1001), RateMethod::MedianThenMean),
        (
            "webm-1ms-23976.webm",
            (24000, 1001),
            RateMethod::MedianThenMean,
        ),
        ("ts-90k-2997.ts", (30000, 1001), RateMethod::Median),
        (
            "mov-600-prores-2997.mov",
            (30000, 1001),
            RateMethod::MedianThenMean,
        ),
    ] {
        let n = v(name).video.unwrap().nominal_rate.unwrap();
        assert_eq!(
            ((n.rate.num(), n.rate.den()), n.method),
            (rate, method),
            "{name}"
        );
    }
    // Variable frame rate (every fifth frame dropped) is detected.
    let vfr = v("vfr-h264.mp4").video.unwrap();
    assert!(vfr.variable_rate);
    assert!(vfr.max_frame_duration > vfr.min_frame_duration);
    assert!(!v("h264-bpyramid.mp4").video.unwrap().variable_rate);
    // Decode cost, poster, filmstrip.
    let u = v("uhd-hevc-main10.mov").video.unwrap();
    assert!(u.decode.hardware);
    assert_eq!(
        v("prores422hq-vt.mov").video.unwrap().decode.class,
        CostClass::Light
    );
    let b = v("h264-bpyramid.mp4").video.unwrap();
    assert!(b.decode.max_gop >= 48 && !b.decode.intra_only);
    assert!(b.poster_frame >= b.frames / 10);
    assert!(!b.filmstrip_seed.is_empty() && b.filmstrip_seed.iter().all(|&n| n < b.frames));
}

#[test]
fn timecode_with_drop_frame() {
    let dir = tmp_dir();
    let out = dir.path().join("tc.mov");
    let ok = Command::new(ffmpeg_bin())
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x90:rate=30000/1001",
            "-frames:v",
            "10",
        ])
        .args(["-c:v", "mjpeg", "-timecode", "01:00:00;00"])
        .arg(&out)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let p = probe(&out).unwrap().probe;
    let tc = p.timecode.expect("timecode");
    assert!(tc.drop_frame);
    // 01:00:00;00 at 29.97 drop-frame is frame 107,892.
    assert_eq!(tc.frame, Some(107_892));
}

#[test]
fn sampled_fingerprint_has_v2_prefix() {
    let f = fixtures_dir().join("h264-aac.mp4");
    let fp = pm_media::hash::sampled_fingerprint(&f).unwrap();
    assert!(fp.starts_with("v2:"));
}

/// Import metadata comes from each stream's own timestamps: the clip runs
/// from its first frame's start to its last frame's end wherever the
/// container starts counting, and the soundtrack's length is its own, not
/// the container's.
#[test]
fn durations_are_the_streams_own() {
    let dir = tmp_dir();
    let make = |name: &str, video: &str, audio: &str, mux: &[&str]| {
        let path = dir.path().join(name);
        let status = Command::new(ffmpeg_bin())
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg(format!("testsrc2=size=64x64:rate=25:duration={video}"))
            .args(["-f", "lavfi", "-i"])
            .arg(format!(
                "sine=frequency=440:sample_rate=48000:duration={audio}"
            ))
            .args(["-pix_fmt", "yuv420p", "-c:v", "mpeg4", "-q:v", "4"])
            .args(mux)
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        pm_media::facts::media_facts_as(
            &path,
            None,
            pm_media::clip::ClipTiming::Presentation,
        )
        .unwrap()
    };
    // A two-second picture with half a second of sound.
    let short = make("short-sound.mov", "2", "0.5", &["-c:a", "pcm_s16le"]);
    assert_eq!(short.duration, Some(2.0));
    assert_eq!(short.audio_duration, Some(0.5));
    // A transport stream starts both streams near 1.4 s: the clip is still
    // two seconds long and the sound still ends where it ends.
    let ts = make(
        "camera.ts",
        "2",
        "1",
        &["-c:v", "mpeg2video", "-c:a", "mp2", "-b:a", "192k"],
    );
    assert_eq!(ts.duration, Some(2.0));
    let sound = ts.audio_duration.unwrap();
    assert!((sound - 1.0).abs() < 0.05, "{sound}");
}

/// A recorder file's separate tracks are all listed for its asset, each
/// with the stream index a clip plays it by; a file with one soundtrack
/// lists none (its asset plays that one stream).
#[test]
fn every_audio_stream_is_listed_for_the_asset() {
    let dir = tmp_dir();
    let path = dir.path().join("recorder.mov");
    let status = Command::new(ffmpeg_bin())
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc2=size=64x64:rate=25:duration=0.4")
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=0.4",
        ])
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=660:sample_rate=44100:duration=0.4",
        ])
        .args([
            "-map", "0:v", "-map", "1:a", "-map", "2:a", "-pix_fmt", "yuv420p",
        ])
        .args(["-c:v", "mpeg4", "-c:a", "pcm_s16le"])
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());
    let facts = pm_media::facts::media_facts_as(
        &path,
        None,
        pm_media::clip::ClipTiming::Presentation,
    )
    .unwrap();
    assert_eq!(
        pm_media::facts::asset_audio_streams(&facts.audio_streams),
        Some(serde_json::json!([
            {"index": 1, "channels": 1, "sampleRate": 48000, "on": true},
            {"index": 2, "channels": 1, "sampleRate": 44100, "on": true},
        ]))
    );
    let one = pm_media::facts::media_facts_as(
        &fixtures_dir().join("h264-aac.mp4"),
        None,
        pm_media::clip::ClipTiming::Presentation,
    )
    .unwrap();
    assert_eq!(one.audio_streams.len(), 1);
    assert_eq!(
        pm_media::facts::asset_audio_streams(&one.audio_streams),
        None
    );
}
