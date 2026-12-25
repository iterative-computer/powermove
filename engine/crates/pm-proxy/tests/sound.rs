//! The small copy of a file that is only sound (`generate_sound`), read back
//! as the engine plays it.
use pm_media::audio::AudioDecoder;
use pm_protocol::priority::{ProxyFormat, ProxySize};
use pm_proxy::{GeneratedProxy, GenerationControl, GenerationRequest, ProxyStore, generate_sound};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

fn tool(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("PM_FFMPEG_DIR").expect("source engine/env.sh")).join("bin").join(name)
}
fn made(folder: &Path, name: &str, source: &str, args: &[&str]) -> PathBuf {
    let to = folder.join(name);
    let mut ffmpeg = Command::new(tool("ffmpeg"));
    ffmpeg.args(["-loglevel", "error", "-y", "-f", "lavfi", "-i", source]).args(args).arg(&to);
    assert!(ffmpeg.status().unwrap().success(), "{name}");
    to
}
fn small(folder: &Path, source: &Path) -> pm_proxy::Result<Option<GeneratedProxy>> {
    let store = ProxyStore::open(folder.join("store")).unwrap();
    let hash = blake3::hash(&std::fs::read(source).unwrap()).to_hex().to_string();
    generate_sound(GenerationRequest {
        source,
        source_hash: &hash,
        format: ProxyFormat::Small,
        size: ProxySize::Small,
        ffmpeg: &tool("ffmpeg"),
        ffprobe: &tool("ffprobe"),
        store: &store,
        control: GenerationControl {
            cancel: &AtomicBool::new(false),
            pause: &|| false,
            on_pause: &|_| {},
            on_progress: &|_| {},
        },
    })
}
fn heard(path: &Path) -> (u32, Vec<Vec<f32>>) {
    let mut decoder = AudioDecoder::open(path, None).unwrap();
    let mut out = vec![vec![]; decoder.info().channels()];
    while decoder.read(&mut out, 4096).unwrap() > 0 {}
    (decoder.info().sample_rate, out)
}
/// How far apart they are on average, with `b` played `by` samples later.
fn apart(a: &[f32], b: &[f32], by: usize) -> f64 {
    let sum: f64 = a[by..].iter().zip(b).map(|(a, b)| f64::from(a - b).powi(2)).sum();
    (sum / (a.len() - by) as f64).sqrt()
}

#[test]
fn a_small_copy_of_a_sound_is_the_same_samples_to_play() {
    let temp = tempfile::tempdir().unwrap();
    // Each at full level from its first sample to its last, an odd number.
    let two = "aevalsrc='0.5*cos(2*PI*(200+900*t)*t)|0.3*cos(2*PI*(3000-500*t)*t)':d=3.00713:s=";
    let one = "aevalsrc='0.5*cos(2*PI*(150+400*t)*t)':d=2.0021:s=";
    // The fourth channel is for bass alone, which can't begin so suddenly.
    let six = [300, 350, 400, 60, 450, 500].map(|hertz| format!("0.4*cos(2*PI*{hertz}*t)")).join("|");
    for (name, source, args) in [
        ("music.wav", format!("{two}44100"), &["-c:a", "pcm_s16le"][..]),
        ("music.flac", format!("{two}96000"), &["-sample_fmt", "s32"]),
        ("voice.wav", format!("{one}48000"), &["-c:a", "pcm_s24le"]),
        ("voice.aiff", format!("{one}22050"), &["-c:a", "pcm_s16be"]),
        ("room.wav", format!("aevalsrc='{six}':d=1.503:s=48000"), &["-ch_layout", "5.1"]),
    ] {
        let source = made(temp.path(), name, &source, args);
        let copy = small(temp.path(), &source).unwrap().expect(name);
        assert!(!copy.reused && copy.stored.byte_size < source.metadata().unwrap().len(), "{name}");
        assert!(small(temp.path(), &source).unwrap().unwrap().reused);
        let ((rate, whole), (small_rate, small)) = (heard(&source), heard(&copy.stored.path));
        assert_eq!((rate, whole.len(), whole[0].len()), (small_rate, small.len(), small[0].len()), "{name}");
        for (n, (whole, small)) in whole.iter().zip(&small).enumerate() {
            let (off, shifted) = (apart(whole, small, 0), apart(whole, small, 1).min(apart(small, whole, 1)));
            assert!(off < 0.01 && (n == 3 || off * 3. < shifted), "{name}, {n}: {off}, {shifted}");
            // No click where a cut puts its first or last moment next to another's.
            let end = whole.len() - 256;
            for at in [0, end] {
                let off = apart(&whole[at..at + 256], &small[at..at + 256], 0);
                assert!(off < 0.03 || n == 3, "{name}, {n} at {at}: {off}");
            }
        }
    }
}

#[test]
fn a_sound_goes_as_it_is_where_a_copy_gains_nothing_or_changes_it() {
    let temp = tempfile::tempdir().unwrap();
    let tone = |channels: usize, rate: u32| {
        let each = vec!["0.3*sin(2*PI*330*t)"; channels].join("|");
        format!("aevalsrc='{each}':d=2:s={rate}")
    };
    for (name, source, args) in [
        ("small.m4a", tone(2, 48000), &["-b:a", "128k"][..]),
        ("four.wav", tone(4, 48000), &[]),
        ("fast.wav", tone(2, 192000), &[]),
    ] {
        let source = made(temp.path(), name, &source, args);
        assert!(small(temp.path(), &source).unwrap().is_none(), "{name}");
    }
    let text = temp.path().join("text.wav");
    std::fs::write(&text, "no sound").unwrap();
    assert!(small(temp.path(), &text).is_err());
}
