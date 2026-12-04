//! Audio effect chains through the mixer: on a clip's strip, on a nested
//! clip, on the master bus; keyframed parameters, sidechain ducking, the
//! channel pick, latency that keeps clips on their frames, and renders that
//! are the same samples whatever their block size.

mod common;

use common::*;

use pm_audio::MixFormat;

const SR: u32 = 48_000;

/// An `audioFx` entry with static parameters (`v` is JSON).
fn fx(id: &str, ty: &str, params: &[(&str, &str)]) -> String {
    fx_with(id, ty, "true", params.iter().map(|(k, v)| (*k, ch(v))).collect())
}

fn fx_with(id: &str, ty: &str, on: &str, params: Vec<(&str, String)>) -> String {
    let p: Vec<String> = params.iter().map(|(k, v)| format!(r#""{k}":{v}"#)).collect();
    format!(r#"{{"id":"{id}","type":"{ty}","on":{on},"p":{{{}}}}}"#, p.join(","))
}

fn chain(entries: &[String]) -> String {
    format!(r#","audioFx":[{}]"#, entries.join(","))
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-12).log10()
}

/// The level of one frequency (Goertzel), as a sine's amplitude.
fn level_at(x: &[f32], hz: f64) -> f64 {
    let w = std::f64::consts::TAU * hz / SR as f64;
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for &v in x {
        let s = v as f64 + 2.0 * w.cos() * s1 - s2;
        s2 = s1;
        s1 = s;
    }
    let power = s1 * s1 + s2 * s2 - 2.0 * w.cos() * s1 * s2;
    2.0 * power.sqrt() / x.len() as f64
}

#[test]
fn a_clips_effects_play_the_same_samples_whatever_the_render_size() {
    let dir = temp_dir("fx-blocks");
    let voice = dir.join("voice.wav");
    let x: Vec<f32> = (0..SR as usize * 2)
        .map(|i| (0.7 * (i as f64 * 0.05).sin() * (i as f64 * 0.0011).sin()) as f32)
        .collect();
    write_wav(&voice, SR, &[x.clone(), x]);
    let rig = Rig::new(&[("voice", &voice)]);
    let effects = chain(&[
        fx("e1", "audio.eq", &[("hpOn", "true"), ("hpFreq", "120"), ("b2On", "true"), ("b2Gain", "4")]),
        fx("e2", "audio.compressor", &[("threshold", "-24"), ("ratio", "4")]),
        fx("e3", "audio.deesser", &[]),
        fx("e4", "audio.reverb", &[("mix", "25")]),
        fx("e5", "audio.limiter", &[("ceiling", "-3")]),
    ]);
    let doc = || project(30.0, 2.0, &[audio("A", "voice", 0.0, 2.0, "", &effects)], &[], "");
    let mut big = rig.mixer(doc(), "C", MixFormat::stereo(SR));
    let a = rig.render(&mut big, 0, SR as i64 * 2, 4096);
    let mut small = rig.mixer(doc(), "C", MixFormat::stereo(SR));
    let b = rig.render(&mut small, 0, SR as i64 * 2, 333);
    assert!(a[0].iter().zip(&b[0]).all(|(x, y)| x.to_bits() == y.to_bits()));
    assert!(a[1].iter().zip(&b[1]).all(|(x, y)| x.to_bits() == y.to_bits()));
    let peak = a[0].iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!(db(peak as f64) <= -3.0 + 1e-3, "the limiter's ceiling holds: {peak}");
    let plain = project(30.0, 2.0, &[audio("A", "voice", 0.0, 2.0, "", "")], &[], "");
    let mut dry = rig.mixer(plain, "C", MixFormat::stereo(SR));
    let d = rig.render(&mut dry, 0, SR as i64 * 2, 4096);
    assert_ne!(a[0], d[0], "the chain changes the sound");
}

#[test]
fn lookahead_latency_keeps_a_clip_on_its_frames() {
    let dir = temp_dir("fx-latency");
    let path = dir.join("clicks.wav");
    let at = [4_800usize, 30_000, 70_001];
    write_wav(&path, SR, &[clicks(SR as usize * 2, &at, 0.5)]);
    let rig = Rig::new(&[("c", &path)]);
    // Two lookahead stages (de-click would take these impulses for clicks).
    let effects = chain(&[
        fx("l1", "audio.limiter", &[("ceiling", "-0.1")]),
        fx("l2", "audio.limiter", &[("ceiling", "-0.1")]),
    ]);
    for extra in ["", effects.as_str()] {
        let doc = project(30.0, 2.0, &[audio("A", "c", 0.1, 1.9, "", extra)], &[], "");
        let mut m = rig.mixer(doc, "C", MixFormat::stereo(SR));
        let out = rig.render(&mut m, 0, SR as i64 * 2, 1000);
        let found = peaks(&out[0], 0.25);
        let want: Vec<usize> = at.iter().map(|&i| i + 4_800).collect();
        assert_eq!(found, want, "chain {extra:?}");
    }
    // On the master bus too.
    let doc = project(
        30.0,
        2.0,
        &[audio("A", "c", 0.1, 1.9, "", "")],
        &[],
        &chain(&[fx("l", "audio.limiter", &[("ceiling", "-0.1")])]),
    );
    let mut m = rig.mixer(doc, "C", MixFormat::stereo(SR));
    let out = rig.render(&mut m, 0, SR as i64 * 2, 1000);
    assert_eq!(peaks(&out[0], 0.25), at.iter().map(|&i| i + 4_800).collect::<Vec<_>>());
}

#[test]
fn a_sidechained_compressor_ducks_music_under_the_voice() {
    let dir = temp_dir("fx-duck");
    let music = dir.join("music.wav");
    let voice = dir.join("voice.wav");
    write_wav(&music, SR, &[tone(SR, 3.0, 200.0, 0.3)]);
    write_wav(&voice, SR, &[tone(SR, 1.0, 3000.0, 0.5)]);
    let rig = Rig::new(&[("m", &music), ("v", &voice)]);
    // The key layer as the kernel stores a layer parameter.
    let compressor = fx_with(
        "k",
        "audio.compressor",
        "true",
        vec![
            ("threshold", ch("-30")),
            ("ratio", ch("10")),
            ("attack", ch("5")),
            ("release", ch("100")),
        ],
    );
    let keyed = format!(r#"{},"inputs":{{"sidechain":{{"layerId":"V"}}}}}}"#, &compressor[..compressor.len() - 1]);
    let duck = chain(&[keyed]);
    let doc = project(
        30.0,
        3.0,
        &[audio("M", "m", 0.0, 3.0, "", &duck), audio("V", "v", 1.0, 1.0, "", "")],
        &[],
        "",
    );
    let mut m = rig.mixer(doc, "C", MixFormat::stereo(SR));
    let out = rig.render(&mut m, 0, SR as i64 * 3, 2048);
    let s = SR as usize;
    let before = level_at(&out[0][s / 4..s * 3 / 4], 200.0);
    let under = level_at(&out[0][s + s / 4..s * 2 - s / 8], 200.0);
    let after = level_at(&out[0][s * 2 + s * 3 / 4..s * 3], 200.0);
    assert!((db(before / 0.3)).abs() < 0.3, "untouched alone: {before}");
    assert!(db(under / 0.3) < -12.0, "ducked under the voice: {}", db(under / 0.3));
    assert!((db(after / 0.3)).abs() < 0.5, "back after: {after}");
}

#[test]
fn keyframed_parameters_follow_their_keys() {
    let dir = temp_dir("fx-keys");
    let path = dir.join("tone.wav");
    write_wav(&path, SR, &[tone(SR, 2.0, 1000.0, 0.25)]);
    let rig = Rig::new(&[("t", &path)]);
    let eq = fx_with(
        "e",
        "audio.eq",
        "true",
        vec![
            ("b2On", ch("true")),
            ("b2Freq", ch("1000")),
            ("b2Gain", keys(&[(0.0, 0.0), (1.0, -18.0)])),
        ],
    );
    let doc = project(30.0, 2.0, &[audio("A", "t", 0.0, 2.0, "", &chain(&[eq]))], &[], "");
    let mut m = rig.mixer(doc, "C", MixFormat::stereo(SR));
    let out = rig.render(&mut m, 0, SR as i64 * 2, 4096);
    let s = SR as usize;
    let start = db(rms(&out[0][2400..3600]) * 2f64.sqrt() / 0.25);
    let mid = db(rms(&out[0][s / 2 - 1000..s / 2 + 1000]) * 2f64.sqrt() / 0.25);
    let end = db(rms(&out[0][s + s / 2..s * 2 - 1000]) * 2f64.sqrt() / 0.25);
    assert!((start + 18.0 * 0.0625).abs() < 0.3, "{start}");
    assert!((mid + 9.0).abs() < 1.0, "{mid}");
    assert!((end + 18.0).abs() < 0.5, "{end}");
    // A switch keyed off half way bypasses from there.
    let off = fx_with(
        "e",
        "audio.eq",
        &bool_keys(&[(0.0, true), (1.0, false)]),
        vec![("b2On", ch("true")), ("b2Freq", ch("1000")), ("b2Gain", ch("-18"))],
    );
    let doc = project(30.0, 2.0, &[audio("A", "t", 0.0, 2.0, "", &chain(&[off]))], &[], "");
    let mut m = rig.mixer(doc, "C", MixFormat::stereo(SR));
    let out = rig.render(&mut m, 0, SR as i64 * 2, 4096);
    let late = db(rms(&out[0][s + s / 2..s * 2 - 1000]) * 2f64.sqrt() / 0.25);
    assert!(late.abs() < 0.1, "{late}");
}

#[test]
fn the_master_bus_and_a_nested_clip_have_their_own_chains() {
    let dir = temp_dir("fx-master");
    let path = dir.join("tone.wav");
    write_wav(&path, SR, &[tone(SR, 1.0, 500.0, 0.5)]);
    let rig = Rig::new(&[("t", &path)]);
    let down = |id: &str, gain: &str| fx(id, "audio.eq", &[("output", gain)]);
    let level = |doc| {
        let mut m = rig.mixer(doc, "C", MixFormat::stereo(SR));
        let out = rig.render(&mut m, 0, SR as i64, 4096);
        db(rms(&out[0][SR as usize / 4..]) * 2f64.sqrt() / 0.5)
    };
    let master = project(30.0, 1.0, &[audio("A", "t", 0.0, 1.0, "", "")], &[], &chain(&[down("m", "-6")]));
    assert!((level(master) + 6.0).abs() < 0.05);
    let inner = audio("A", "t", 0.0, 1.0, "", &chain(&[down("n", "-12")]));
    let nested = project(
        30.0,
        1.0,
        &[layer("P", "precomp", 0.0, 1.0, r#"{"comp":"N","trim":0}"#, "")],
        &[("N".into(), comp(30.0, 1.0, &[inner], ""))],
        "",
    );
    assert!((level(nested) + 12.0).abs() < 0.05);
    // The precomposition layer's own chain runs on its strip (a submix).
    let inner = audio("A", "t", 0.0, 1.0, "", &chain(&[down("n", "-12")]));
    let both = project(
        30.0,
        1.0,
        &[layer("P", "precomp", 0.0, 1.0, r#"{"comp":"N","trim":0}"#, &chain(&[down("s", "-3")]))],
        &[("N".into(), comp(30.0, 1.0, &[inner], ""))],
        "",
    );
    assert!((level(both) + 15.0).abs() < 0.05);
}

#[test]
fn a_channels_effect_picks_one_channel_of_the_media() {
    let dir = temp_dir("fx-pick");
    let path = dir.join("two.wav");
    // A lav on channel 1, a boom on channel 2.
    write_wav(&path, SR, &[tone(SR, 1.0, 300.0, 0.4), tone(SR, 1.0, 2000.0, 0.2)]);
    let rig = Rig::new(&[("two", &path)]);
    let render = |source: &str| {
        let doc = project(
            30.0,
            1.0,
            &[audio("A", "two", 0.0, 1.0, "", &chain(&[fx("c", "audio.channel", &[("source", source)])]))],
            &[],
            "",
        );
        let mut m = rig.mixer(doc, "C", MixFormat::stereo(SR));
        rig.render(&mut m, 0, SR as i64, 4096)
    };
    let boom = render("2");
    for c in &boom {
        assert!(level_at(c, 300.0) < 1e-4 && (level_at(c, 2000.0) - 0.2).abs() < 0.01);
    }
    let lav = render("1");
    for c in &lav {
        assert!((level_at(c, 300.0) - 0.4).abs() < 0.01 && level_at(c, 2000.0) < 1e-4);
    }
}
