//! Where a file's sound sits on its clip's timeline.
//!
//! An asset with `timing: 2` reads the file by its presentation: clip time
//! 0 is the earliest presented sample of any stream, and each stream keeps
//! its offset from it (a late soundtrack is silent until it starts; a late
//! picture shows nothing until its first frame). One exception: a picture
//! starting within one frame after that is the origin, so a clip never
//! opens on a blank frame because the sound leads by milliseconds, and the
//! sound before it is not part of the clip. A click authored at a known
//! time must come out of the mix at that time.
//!
//! An asset without the member is an older project's: its source time is
//! the program sample, as the earlier app's decoded buffer was addressed,
//! wherever the container starts the stream.

mod common;

use common::*;
use pm_audio::MixFormat;

const SR: u32 = 48_000;
/// The click, in samples from the start of the authored soundtrack.
const CLICK: usize = 12_000;

/// One second of 25 fps picture with a one-second soundtrack holding one
/// click, muxed with the picture or the sound shifted by `-itsoffset`.
fn clip(
    path: &std::path::Path,
    wav: &std::path::Path,
    picture_at: f64,
    sound_at: f64,
    codecs: &[&str],
) {
    let status = std::process::Command::new(common::media::ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-itsoffset", &picture_at.to_string()])
        .args([
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=64x64:rate=25:duration=1",
        ])
        .args(["-itsoffset", &sound_at.to_string()])
        .arg("-i")
        .arg(wav)
        .args(["-map", "0:v", "-map", "1:a", "-pix_fmt", "yuv420p"])
        .args(codecs)
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success(), "ffmpeg failed for {}", path.display());
}

/// Where the click lands in the mix of a video layer starting at 0 whose
/// content is `d` (trim, speed or remap keys), in samples. `timing` is the
/// asset record's member.
fn click_with(path: &std::path::Path, d: &str, timing: Option<u64>) -> (usize, f32) {
    let v = layer(
        "V",
        "video",
        0.0,
        2.0,
        &format!(r#"{{"asset":"v",{d},"embeddedAudio":true}}"#),
        "",
    );
    let timing = timing.map_or(String::new(), |t| format!(r#","timing":{t}"#));
    let text = format!(
        r#"{{"id":"P","compId":"C","name":"T","w":320,"h":180,"fps":25,"dur":2,"layers":[{v}],"comps":{{}},"assets":{{"v":{{"id":"v","kind":"video"{timing}}}}},"params":{{}}}}"#
    );
    let doc = pm_model::Document::new(Some(pm_model::json::parse(&text).unwrap()), 1);
    let rig = Rig::new(&[("v", path)]);
    let mut mixer = rig.mixer(doc, "C", MixFormat::stereo(SR));
    let out = rig.render(&mut mixer, 0, 2 * SR as i64, 4096);
    out[0]
        .iter()
        .copied()
        .enumerate()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .unwrap()
}

#[test]
fn sound_is_placed_against_the_start_of_the_presentation() {
    let dir = temp_dir("clip-origin");
    let wav = dir.join("click.wav");
    let click = clicks(SR as usize, &[CLICK], 0.9);
    write_wav(&wav, SR, &[click.clone(), click]);
    let pcm_mov: &[&str] = &["-c:v", "mpeg4", "-q:v", "4", "-c:a", "pcm_s16le"];
    let ts: &[&str] = &[
        "-c:v",
        "mpeg2video",
        "-q:v",
        "4",
        "-c:a",
        "mp2",
        "-b:a",
        "384k",
        "-f",
        "mpegts",
    ];
    // (file, picture start, sound start, codecs, tolerance in samples)
    let cases: [(&str, f64, f64, &[&str], i64); 6] = [
        // Both streams start together, late: nothing moves, nothing is cut.
        ("together.ts", 0.0, 0.0, ts, 48),
        // The sound starts a quarter second after the picture.
        ("late-sound.ts", 0.0, 0.25, ts, 48),
        ("late-sound.mov", 0.0, 0.25, pcm_mov, 1),
        // The picture starts five frames after the sound: the sound before
        // it is part of the clip, as authored.
        ("late-picture.ts", 0.2, 0.0, ts, 48),
        ("late-picture.mov", 0.2, 0.0, pcm_mov, 1),
        // The picture starts no more than a frame after the sound: the clip
        // opens on its first frame and the sound before it is dropped.
        ("picture-one-frame-late.mov", 0.04, 0.0, pcm_mov, 1),
    ];
    for (name, picture_at, sound_at, codecs, tolerance) in cases {
        let path = dir.join(name);
        clip(&path, &wav, picture_at, sound_at, codecs);
        // A transport stream stamps MPEG audio from the start of its
        // encoder's 481 samples of padding, which are presented.
        let padding = if name.ends_with(".ts") { 481.0 } else { 0.0 };
        let sound_starts = sound_at - padding / SR as f64;
        let origin = if (0.0..=0.04).contains(&(picture_at - sound_starts)) {
            picture_at
        } else {
            f64::min(picture_at, sound_starts)
        };
        let lead = ((sound_at - origin) * SR as f64).round() as i64;
        for trim in [0.0, 0.04] {
            let expected = CLICK as i64 + lead - (trim * SR as f64).round() as i64;
            let (at, level) = click_with(
                &path,
                &format!(r#""trim":{trim},"speed":1"#),
                Some(pm_media::clip::ASSET_TIMING),
            );
            assert!(level.abs() > 0.2, "{name}: no click in the mix ({level})");
            assert!(
                (at as i64 - expected).abs() <= tolerance,
                "{name}, trim {trim}: the click is at sample {at}, {expected} expected",
            );
        }
    }
}

/// An older project's trim, speed change and remap keys keep the sound they
/// were made with: source time t is program sample t of the stream, with
/// no offset for where the container starts it (measured in the earlier
/// app's decoder: a soundtrack delayed 0.25 s still gives its click at the
/// click's own program position).
#[test]
fn an_older_project_hears_the_program_sample_its_edits_address() {
    let dir = temp_dir("clip-origin-legacy");
    let wav = dir.join("click.wav");
    let click = clicks(SR as usize, &[CLICK], 0.9);
    write_wav(&wav, SR, &[click.clone(), click]);
    let pcm_mov: &[&str] = &["-c:v", "mpeg4", "-q:v", "4", "-c:a", "pcm_s16le"];
    let ts: &[&str] = &[
        "-c:v",
        "mpeg2video",
        "-q:v",
        "4",
        "-c:a",
        "mp2",
        "-b:a",
        "384k",
        "-f",
        "mpegts",
    ];
    // MPEG audio's decoder delay (481 samples) is part of the decoded
    // program: no timestamp is consulted to remove it.
    // (file, picture start, sound start, codecs, the click's program
    // sample, tolerance in samples)
    type Case = (&'static str, f64, f64, &'static [&'static str], usize, i64);
    let cases: [Case; 5] = [
        ("zero.mov", 0.0, 0.0, pcm_mov, CLICK, 1),
        ("late-sound.mov", 0.0, 0.25, pcm_mov, CLICK, 1),
        ("late-picture.mov", 0.2, 0.0, pcm_mov, CLICK, 1),
        ("late-sound.ts", 0.0, 0.25, ts, CLICK + 481, 2),
        ("late-picture.ts", 0.2, 0.0, ts, CLICK + 481, 2),
    ];
    for (name, picture_at, sound_at, codecs, program_click, tolerance) in cases {
        let click = program_click as f64 / SR as f64;
        let path = dir.join(name);
        clip(&path, &wav, picture_at, sound_at, codecs);
        // (edit, the mix time at which source time reaches the click)
        let edits = [
            (r#""trim":0,"speed":1"#.to_owned(), click),
            (r#""trim":0.04,"speed":1"#.to_owned(), click - 0.04),
            (r#""trim":0.05,"speed":2"#.to_owned(), (click - 0.05) / 2.0),
            // Remap keys: source time 0.1 at 0 to 0.6 at 1 (half speed).
            (
                format!(
                    r#""timeRemap":true,"sourceTime":{}"#,
                    keys(&[(0.0, 0.1), (1.0, 0.6)])
                ),
                (click - 0.1) / 0.5,
            ),
        ];
        for (edit, at_seconds) in edits {
            let expected = (at_seconds * SR as f64).round() as i64;
            let (at, level) = click_with(&path, &edit, None);
            assert!(level.abs() > 0.1, "{name}, {edit}: no click ({level})");
            // A retimed click is a resampled pulse: its peak may sit a few
            // samples either side.
            let slack = if edit.contains("speed\":1") { 0 } else { 96 };
            assert!(
                (at as i64 - expected).abs() <= tolerance + slack,
                "{name}, {edit}: the click is at sample {at}, {expected} expected",
            );
        }
    }
}

/// A file without a picture: each stream keeps its offset from the
/// earliest one. A single stream is its own origin.
#[test]
fn streams_of_a_file_without_a_picture_keep_their_offsets() {
    let dir = temp_dir("clip-origin-audio-only");
    let (first, second) = (dir.join("first.wav"), dir.join("second.wav"));
    write_wav(&first, SR, &[clicks(SR as usize, &[CLICK], 0.9)]);
    write_wav(&second, SR, &[clicks(SR as usize, &[30_000], 0.9)]);
    let file = dir.join("two.mka");
    let status = std::process::Command::new(common::media::ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&first)
        .args(["-itsoffset", "0.25", "-i"])
        .arg(&second)
        .args(["-map", "0:a", "-map", "1:a", "-c:a", "pcm_s16le"])
        .arg(&file)
        .status()
        .unwrap();
    assert!(status.success());
    let mix = |assets: &str, path: &std::path::Path| {
        let a = audio("A", "v", 0.0, 2.0, "", "");
        let text = format!(
            r#"{{"id":"P","compId":"C","name":"T","w":320,"h":180,"fps":25,"dur":2,"layers":[{a}],"comps":{{}},"assets":{{"v":{assets}}},"params":{{}}}}"#
        );
        let doc = pm_model::Document::new(Some(pm_model::json::parse(&text).unwrap()), 1);
        let rig = Rig::new(&[("v", path)]);
        let mut mixer = rig.mixer(doc, "C", MixFormat::stereo(SR));
        rig.render(&mut mixer, 0, 2 * SR as i64, 4096).remove(0)
    };
    let heard = |out: &[f32]| -> Vec<usize> {
        (1..out.len())
            .filter(|&i| out[i].abs() > 0.3 && out[i - 1].abs() <= 0.3)
            .collect()
    };
    let streams = r#""audioStreams":[{"index":0,"channels":1,"sampleRate":48000,"on":true},{"index":1,"channels":1,"sampleRate":48000,"on":true}]"#;
    let out = mix(
        &format!(r#"{{"id":"v","kind":"audio","timing":2,{streams}}}"#),
        &file,
    );
    assert_eq!(
        heard(&out),
        [CLICK, 30_000 + 12_000],
        "two streams, the second 0.25 s late"
    );
    // One stream alone is at zero, with the member or without.
    for timing in ["", r#","timing":2"#] {
        let out = mix(&format!(r#"{{"id":"v","kind":"audio"{timing}}}"#), &second);
        assert_eq!(heard(&out), [30_000], "one stream{timing}");
    }
}

/// A fade out on a retimed clip ends where the clip's sound ends on the
/// clip's own timeline, wherever the container starts the soundtrack: a
/// late soundtrack is not silenced early, and one that leads the picture
/// is not cut off at full fade.
#[test]
fn a_retimed_fade_out_ends_where_the_sound_ends() {
    let dir = temp_dir("clip-origin-fade");
    let wav = dir.join("tone.wav");
    write_wav(&wav, SR, &[tone(SR, 1.0, 1000.0, 0.5)]);
    let pcm_mov: &[&str] = &["-c:v", "mpeg4", "-q:v", "4", "-c:a", "pcm_s16le"];
    // (file, picture start, sound start, where the sound starts on the clip)
    for (name, picture_at, sound_at, lead) in [
        ("late-sound.mov", 0.0, 0.25, 0.25),
        // The picture a frame late is the origin: the sound leads it.
        ("early-sound.mov", 0.04, 0.0, -0.04),
    ] {
        let path = dir.join(name);
        clip(&path, &wav, picture_at, sound_at, pcm_mov);
        let a = layer(
            "A",
            "audio",
            0.0,
            2.0,
            r#"{"asset":"v","gain":1,"trim":0,"speed":2,"pitch":"follow","fadeIn":0,"fadeOut":0.2}"#,
            "",
        );
        let text = format!(
            r#"{{"id":"P","compId":"C","name":"T","w":320,"h":180,"fps":25,"dur":2,"layers":[{a}],"comps":{{}},"assets":{{"v":{{"id":"v","kind":"video","timing":2}}}},"params":{{}}}}"#
        );
        let doc = pm_model::Document::new(Some(pm_model::json::parse(&text).unwrap()), 1);
        let rig = Rig::new(&[("v", &path)]);
        // The clip's second of sound at double speed ends here.
        let end = (lead + 1.0) / 2.0;
        // An export's blocks and a device callback's.
        for block in [4096, 128] {
            let mut mixer = rig.mixer(doc.clone(), "C", MixFormat::stereo(SR));
            let out = rig.render(&mut mixer, 0, SR as i64, block);
            let level = |at: f64| {
                let from = (at * SR as f64) as usize;
                out[0][from..from + 96]
                    .iter()
                    .fold(0f32, |peak, x| peak.max(x.abs()))
            };
            for before in [0.15, 0.1, 0.05, 0.02] {
                let expected = 0.5 * (before / 0.2f32).min(1.0);
                let heard = level(end - f64::from(before));
                assert!(
                    (heard - expected).abs() < 0.03,
                    "{name}, block {block}: {heard} at {before} s before the end, {expected} expected"
                );
            }
            assert!(
                level(end + 0.01) < 0.01,
                "{name}, block {block}: sound after the end"
            );
        }
    }
}

/// A clip without a picture is as long as its sound, as each reading
/// places it: the length an import records ends at the last sample the mix
/// plays, for two streams starting 1 and 1.25 s into the file.
#[test]
fn a_clip_without_a_picture_is_as_long_as_its_sound() {
    let dir = temp_dir("clip-origin-audio-length");
    let wav = dir.join("tone.wav");
    write_wav(&wav, SR, &[tone(SR, 1.0, 1000.0, 0.5)]);
    let file = dir.join("two.mov");
    let status = std::process::Command::new(common::media::ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-itsoffset", "1", "-i"])
        .arg(&wav)
        .args(["-itsoffset", "1.25", "-i"])
        .arg(&wav)
        .args(["-map", "0:a", "-map", "1:a", "-c:a", "pcm_s16le"])
        .arg(&file)
        .status()
        .unwrap();
    assert!(status.success());
    let streams = r#""audioStreams":[{"index":0,"channels":1,"sampleRate":48000,"on":true},{"index":1,"channels":1,"sampleRate":48000,"on":true}]"#;
    for (timing, member) in [
        (pm_media::clip::ClipTiming::Presentation, r#","timing":2"#),
        (pm_media::clip::ClipTiming::Legacy, ""),
    ] {
        let a = audio("A", "v", 0.0, 3.0, "", "");
        let text = format!(
            r#"{{"id":"P","compId":"C","name":"T","w":320,"h":180,"fps":25,"dur":3,"layers":[{a}],"comps":{{}},"assets":{{"v":{{"id":"v","kind":"audio"{member},{streams}}}}},"params":{{}}}}"#
        );
        let doc = pm_model::Document::new(Some(pm_model::json::parse(&text).unwrap()), 1);
        let rig = Rig::new(&[("v", &file)]);
        let mut mixer = rig.mixer(doc, "C", MixFormat::stereo(SR));
        let out = rig.render(&mut mixer, 0, 3 * SR as i64, 4096).remove(0);
        let last = out.iter().rposition(|v| v.abs() > 1e-3).unwrap() + 1;
        let facts = pm_media::facts::media_facts_as(&file, None, timing).unwrap();
        let length = facts.duration.unwrap() * f64::from(SR);
        assert!(
            (length - last as f64).abs() <= 48.0,
            "{timing:?}: imported as {length} samples, the mix plays {last}"
        );
    }
}

/// A waveform shows the sound where the mix plays it: the loudest bucket of
/// an asset's clip envelope holds the click the mix plays, for a late
/// soundtrack and a late picture, read either way, and for a file with two
/// streams of which only the second is heard.
#[test]
fn a_waveform_shows_the_sound_where_the_mix_plays_it() {
    let dir = temp_dir("clip-origin-waveform");
    let wav = dir.join("click.wav");
    write_wav(&wav, SR, &[clicks(SR as usize, &[CLICK], 0.9)]);
    let pcm_mov: &[&str] = &["-c:v", "mpeg4", "-q:v", "4", "-c:a", "pcm_s16le"];
    let loudest = |envelope: &[f32]| {
        envelope
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap()
            .0
    };
    for (name, picture_at, sound_at) in [
        ("late-sound.mov", 0.0, 0.25),
        ("late-picture.mov", 0.4, 0.0),
    ] {
        let path = dir.join(name);
        clip(&path, &wav, picture_at, sound_at, pcm_mov);
        for timing in [None, Some(pm_media::clip::ASSET_TIMING)] {
            let (heard, _) = click_with(&path, r#""trim":0,"speed":1"#, timing);
            let reading = pm_media::clip::ClipTiming::of_asset(timing.map(|t| t as f64));
            let (envelope, rate) =
                pm_audio::waveform::clip_envelope(&path, &[None], reading, 100.0).unwrap();
            assert_eq!(
                loudest(&envelope),
                (heard as f64 * rate / f64::from(SR)) as usize,
                "{name}, timing {timing:?}: the mix plays the click at {heard}"
            );
        }
    }
    // Two mono streams; the first clicks early, the second late. Only the
    // second is on.
    let early = dir.join("early.wav");
    write_wav(&early, SR, &[clicks(SR as usize, &[4_800], 0.9)]);
    let two = dir.join("two.mov");
    let status = std::process::Command::new(common::media::ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&early)
        .arg("-i")
        .arg(&wav)
        .args(["-map", "0:a", "-map", "1:a", "-c:a", "pcm_s16le"])
        .arg(&two)
        .status()
        .unwrap();
    assert!(status.success());
    let record = pm_model::json::parse(
        r#"{"kind":"audio","timing":2,"audioStreams":[{"index":0,"channels":1,"sampleRate":48000,"on":false},{"index":1,"channels":1,"sampleRate":48000,"on":true}]}"#,
    )
    .unwrap();
    let doc = pm_model::Document::new(Some(record), 1);
    let record = doc.root();
    let streams = pm_audio::graph::selected_streams(record);
    let reading = pm_audio::graph::clip_timing(record);
    assert_eq!(streams, [Some(1)]);
    let (envelope, rate) =
        pm_audio::waveform::clip_envelope(&two, &streams, reading, 100.0).unwrap();
    assert_eq!(
        loudest(&envelope),
        (CLICK as f64 * rate / f64::from(SR)) as usize
    );
    assert!(envelope[(4_800.0 * rate / f64::from(SR)) as usize] < 0.01);
}

/// Matroska keeps no length per stream: a ten-second picture with half a
/// second of sound must not report ten seconds of sound. The imported
/// sound length is where the mix stops playing it, read either way, for
/// PCM, FLAC, AAC and Opus (AAC to Matroska's millisecond, its last block
/// ending the sound; Opus within one codec frame).
#[test]
fn a_short_soundtrack_in_matroska_reports_its_own_length() {
    let dir = temp_dir("clip-origin-mkv-short-sound");
    let wav = dir.join("tone.wav");
    write_wav(&wav, SR, &[tone(SR, 0.5, 1000.0, 0.5)]);
    for (codec, slack) in [
        ("pcm_s16le", 48.0),
        ("flac", 48.0),
        ("aac", 48.0),
        ("libopus", 960.0),
    ] {
        let file = dir.join(format!("short-{codec}.mkv"));
        let status = std::process::Command::new(common::media::ffmpeg())
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args([
                "-f",
                "lavfi",
                "-i",
                "color=gray:size=64x64:rate=25:duration=10",
            ])
            .arg("-i")
            .arg(&wav)
            .args(["-c:v", "mpeg4", "-q:v", "8", "-c:a", codec])
            .arg(&file)
            .status()
            .unwrap();
        assert!(status.success());
        for (timing, member) in [
            (pm_media::clip::ClipTiming::Presentation, r#","timing":2"#),
            (pm_media::clip::ClipTiming::Legacy, ""),
        ] {
            let a = audio("A", "v", 0.0, 2.0, "", "");
            let text = format!(
                r#"{{"id":"P","compId":"C","name":"T","w":320,"h":180,"fps":25,"dur":2,"layers":[{a}],"comps":{{}},"assets":{{"v":{{"id":"v","kind":"video"{member}}}}},"params":{{}}}}"#
            );
            let doc = pm_model::Document::new(Some(pm_model::json::parse(&text).unwrap()), 1);
            let rig = Rig::new(&[("v", &file)]);
            let mut mixer = rig.mixer(doc, "C", MixFormat::stereo(SR));
            let out = rig.render(&mut mixer, 0, 2 * SR as i64, 4096).remove(0);
            let last = out.iter().rposition(|v| v.abs() > 1e-3).unwrap() + 1;
            let facts = pm_media::facts::media_facts_as(&file, None, timing).unwrap();
            assert!(
                (facts.duration.unwrap() - 10.0).abs() < 0.05,
                "{codec}: picture {:?}",
                facts.duration
            );
            let length = facts.audio_duration.map(|d| d * f64::from(SR));
            assert!(
                length.is_some_and(|l| (l - last as f64).abs() <= slack),
                "{codec}, {timing:?}: imported sound {length:?} samples, the mix plays {last}"
            );
        }
    }
}

/// The sound classes of the measured table the tests above leave out, read
/// both ways. An older project hears program sample t at source time t
/// (codec priming and a head-trimming audio edit removed, a stream's start
/// not applied); a new one hears the sound placed against the start of the
/// presentation (the first decoded picture and sound timestamps).
#[test]
fn the_remaining_sound_classes_are_heard_as_measured() {
    let dir = temp_dir("clip-origin-classes");
    let wav = dir.join("click.wav");
    let click = clicks(SR as usize, &[CLICK], 0.9);
    write_wav(&wav, SR, &[click.clone(), click]);
    let aac: &[&str] = &[
        "-c:v", "mpeg4", "-q:v", "4", "-g", "1", "-c:a", "aac", "-b:a", "256k",
    ];
    let opus: &[&str] = &[
        "-c:v",
        "libvpx-vp9",
        "-crf",
        "30",
        "-b:v",
        "0",
        "-c:a",
        "libopus",
        "-b:a",
        "256k",
    ];
    let start = |path: &std::path::Path, stream: &str| -> f64 {
        let out = std::process::Command::new(common::media::ffmpeg().with_file_name("ffprobe"))
            .args(["-v", "error", "-select_streams", stream, "-show_entries"])
            // Older ffprobe reports the Opus packet start, including the
            // pre-skip, as stream.start_time. Measure the audible frame.
            .args(["frame=pts_time", "-of", "csv=p=0"])
            .arg(path)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .parse()
            .unwrap()
    };
    // AAC priming: both streams from zero.
    let zero = dir.join("aac.mp4");
    clip(&zero, &wav, 0.0, 0.0, aac);
    // A head-trimming edit on both tracks: the first 0.1 s cut by an edit
    // list, the sound's media still holding it.
    let trimmed = dir.join("aac-head-trim.mp4");
    let status = std::process::Command::new(common::media::ffmpeg())
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-ss",
            "0.1",
            "-i",
        ])
        .arg(&zero)
        .args(["-c", "copy"])
        .arg(&trimmed)
        .status()
        .unwrap();
    assert!(status.success());
    // A converted file: the picture 12 ms after its Opus sound (moved by a
    // stream copy: an encoder quantises the offset to its frame grid).
    let encoded = dir.join("together.webm");
    clip(&encoded, &wav, 0.0, 0.0, opus);
    let webm = dir.join("picture-12ms-late.webm");
    let status = std::process::Command::new(common::media::ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(["-itsoffset", "0.012", "-i"])
        .arg(&encoded)
        .arg("-i")
        .arg(&encoded)
        .args(["-map", "0:v", "-map", "1:a", "-c", "copy"])
        .arg(&webm)
        .status()
        .unwrap();
    assert!(status.success());
    let cut = (0.1 * SR as f64) as i64;
    // (file, legacy click, picture start - sound start for the versioned
    // reading when the picture opens the clip, else 0, tolerance)
    for (path, legacy, lead, tolerance) in [
        (&zero, CLICK as i64, 0.0, 2),
        (&trimmed, CLICK as i64 - cut, 0.0, 2),
        (
            &webm,
            CLICK as i64,
            start(&webm, "v:0") - start(&webm, "a:0"),
            2,
        ),
    ] {
        let name = path.file_name().unwrap().to_string_lossy();
        assert!(
            lead < 0.04,
            "{name}: the picture must be within a frame ({lead})"
        );
        if name.ends_with("webm") {
            assert!(lead > 0.01, "{name}: the picture must start late ({lead})");
        }
        let versioned = legacy - (lead * SR as f64).round() as i64;
        for (timing, expected) in [
            (None, legacy),
            (Some(pm_media::clip::ASSET_TIMING), versioned),
        ] {
            let (at, level) = click_with(path, r#""trim":0,"speed":1"#, timing);
            assert!(level.abs() > 0.2, "{name}: no click ({level})");
            assert!(
                (at as i64 - expected).abs() <= tolerance,
                "{name}, timing {timing:?}: the click is at sample {at}, {expected} expected",
            );
        }
    }
}

/// Matroska and WebM present a soundtrack from before zero as authored
/// (MP4 and QuickTime turn it into a head-trimming edit, tested above).
/// Read with `timing: 2`, a soundtrack starting a tenth of a second before
/// the picture is the clip's origin and keeps its offset; one starting
/// within a frame before it gives way to the picture, and its sound before
/// the picture is not part of the clip. An older project hears the program
/// sample its edits address, wherever the stream starts.
#[test]
fn a_soundtrack_presented_before_zero_is_placed_against_the_presentation() {
    let dir = temp_dir("clip-origin-negative");
    let wav = dir.join("click.wav");
    let click = clicks(SR as usize, &[CLICK], 0.9);
    write_wav(&wav, SR, &[click.clone(), click]);
    let pcm_mkv: &[&str] = &[
        "-c:v",
        "mpeg4",
        "-q:v",
        "4",
        "-c:a",
        "pcm_s16le",
        "-avoid_negative_ts",
        "disabled",
    ];
    let opus_webm: &[&str] = &[
        "-c:v",
        "libvpx-vp9",
        "-crf",
        "30",
        "-b:v",
        "0",
        "-c:a",
        "libopus",
        "-b:a",
        "256k",
        "-avoid_negative_ts",
        "disabled",
    ];
    let start = |path: &std::path::Path| -> f64 {
        let out = std::process::Command::new(common::media::ffmpeg().with_file_name("ffprobe"))
            .args(["-v", "error", "-select_streams", "a:0", "-show_entries"])
            .args(["stream=start_time", "-of", "csv=p=0"])
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8(out.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    };
    // (file, sound start, codecs, tolerance in samples)
    let cases: [(&str, f64, &[&str], i64); 3] = [
        ("early-sound.mkv", -0.1, pcm_mkv, 1),
        ("sound-a-frame-early.mkv", -0.02, pcm_mkv, 1),
        ("early-sound.webm", -0.1, opus_webm, 2),
    ];
    for (name, sound_at, codecs, tolerance) in cases {
        let path = dir.join(name);
        clip(&path, &wav, 0.0, sound_at, codecs);
        let sound_starts = start(&path);
        assert!(
            sound_starts < 0.0,
            "{name}: the container must present the sound before zero ({sound_starts})"
        );
        // The click sits CLICK samples after the authored soundtrack's
        // start, its first program sample (the stream's start counts
        // Opus's pre-skip, which is not presented).
        let origin = if -sound_at <= 0.04 { 0.0 } else { sound_at };
        let versioned = CLICK as i64 + ((sound_at - origin) * SR as f64).round() as i64;
        for (timing, expected) in [
            (None, CLICK as i64),
            (Some(pm_media::clip::ASSET_TIMING), versioned),
        ] {
            let (at, level) = click_with(&path, r#""trim":0,"speed":1"#, timing);
            assert!(level.abs() > 0.2, "{name}: no click ({level})");
            assert!(
                (at as i64 - expected).abs() <= tolerance,
                "{name}, timing {timing:?}: the click is at sample {at}, {expected} expected",
            );
        }
    }
}

/// Older muxers write the final short AAC frame as a full SimpleBlock.
/// Give it the authored end explicitly. The live, CRC-free fixtures below
/// have one cluster and no segment length or cue offsets to update.
fn end_last_aac_block(path: &std::path::Path, end_ms: usize) {
    let probe = std::process::Command::new(common::media::ffmpeg().with_file_name("ffprobe"))
        .args(["-v", "error", "-select_streams", "a:0", "-show_entries"])
        .args(["packet=pts,duration,size,pos", "-of", "csv=p=0"])
        .arg(path)
        .output()
        .unwrap();
    assert!(probe.status.success());
    let packets = String::from_utf8(probe.stdout).unwrap();
    let mut last = packets
        .lines()
        .last()
        .unwrap()
        .split(',')
        .map(|s| s.parse::<usize>().unwrap());
    let [pts, duration, size, pos] = std::array::from_fn(|_| last.next().unwrap());
    let tail = end_ms - pts;
    if duration < 21 {
        assert!(duration.abs_diff(tail) <= 1);
        return;
    }
    assert!(tail > 0 && tail < duration && duration <= 22);
    let mut data = std::fs::read(path).unwrap();
    // This fixture's Cluster and final SimpleBlock have two-byte EBML
    // sizes. Check their bounds before changing either.
    let cluster = data
        .windows(4)
        .position(|w| w == [0x1f, 0x43, 0xb6, 0x75])
        .unwrap()
        + 4;
    let vint = |n: usize| {
        assert!(n < 0x3fff);
        (0x4000 | n as u16).to_be_bytes()
    };
    let len = data.len() - cluster - 2;
    assert_eq!(data[cluster..cluster + 2], vint(len));
    let block = size + 4; // track number, relative timestamp, flags
    assert_eq!(data[pos - 3], 0xa3);
    assert_eq!(data[pos - 2..pos], vint(block));
    data[cluster..cluster + 2].copy_from_slice(&vint(len + 6));
    data[pos - 3] = 0xa1; // Block
    data[pos + 3] = 0;
    data.splice(pos + block..pos + block, [0x9b, 0x81, tail as u8]); // BlockDuration
    let [hi, lo] = vint(block + 6);
    data.splice(pos - 3..pos - 3, [0xa0, hi, lo]); // BlockGroup
    std::fs::write(path, data).unwrap();
}

/// AAC in Matroska has no edit list: the stream's end is where its last
/// block ends (that block's duration), and what the decoder returns past it
/// is the encoder's padding. The mix ends the sound there, and the length
/// an import records is the same, to Matroska's millisecond, read either
/// way, with a picture and without.
#[test]
fn aac_in_matroska_ends_where_its_last_block_ends() {
    let dir = temp_dir("clip-origin-mkv-aac-end");
    let wav = dir.join("tone.wav");
    write_wav(&wav, SR, &[tone(SR, 0.5, 1000.0, 0.5)]);
    let with_picture = dir.join("aac.mkv");
    let status = std::process::Command::new(common::media::ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args([
            "-f",
            "lavfi",
            "-i",
            "color=gray:size=64x64:rate=25:duration=2",
        ])
        .arg("-i")
        .arg(&wav)
        .args(["-c:v", "mpeg4", "-q:v", "8", "-c:a", "aac"])
        .args([
            "-g",
            "100",
            "-cluster_time_limit",
            "5000",
            "-live",
            "1",
            "-write_crc32",
            "0",
        ])
        .arg(&with_picture)
        .status()
        .unwrap();
    assert!(status.success());
    let alone = dir.join("aac.mka");
    let status = std::process::Command::new(common::media::ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&wav)
        .args(["-c:a", "aac"])
        .args(["-live", "1", "-write_crc32", "0"])
        .arg(&alone)
        .status()
        .unwrap();
    assert!(status.success());
    let end = SR as f64 * 0.5;
    for (path, kind) in [(&with_picture, "video"), (&alone, "audio")] {
        end_last_aac_block(path, 500);
        let name = path.file_name().unwrap().to_string_lossy();
        for (timing, member) in [
            (pm_media::clip::ClipTiming::Presentation, r#","timing":2"#),
            (pm_media::clip::ClipTiming::Legacy, ""),
        ] {
            let a = audio("A", "v", 0.0, 1.0, "", "");
            let text = format!(
                r#"{{"id":"P","compId":"C","name":"T","w":320,"h":180,"fps":25,"dur":1,"layers":[{a}],"comps":{{}},"assets":{{"v":{{"id":"v","kind":"{kind}"{member}}}}},"params":{{}}}}"#
            );
            let doc = pm_model::Document::new(Some(pm_model::json::parse(&text).unwrap()), 1);
            let rig = Rig::new(&[("v", path)]);
            let mut mixer = rig.mixer(doc, "C", MixFormat::stereo(SR));
            let out = rig.render(&mut mixer, 0, SR as i64, 4096).remove(0);
            let last = out.iter().rposition(|v| v.abs() > 1e-3).unwrap() + 1;
            assert!(
                (last as f64 - end).abs() <= 48.0,
                "{name}, {timing:?}: the mix plays to sample {last}, the sound ends at {end}"
            );
            let facts = pm_media::facts::media_facts_as(path, None, timing).unwrap();
            let length = facts
                .audio_duration
                .or(facts.duration.filter(|_| kind == "audio"))
                .map(|d| d * f64::from(SR));
            assert!(
                length.is_some_and(|l| (l - end).abs() <= 48.0),
                "{name}, {timing:?}: imported sound {length:?} samples, the sound ends at {end}"
            );
        }
    }
}
