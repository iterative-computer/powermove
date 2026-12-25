//! A workspace that takes only small copies: whoever opens the project there
//! misses nothing of it, and hears every sound where it was put.
use super::*;
use pm_media::audio::AudioDecoder;
use pm_model::shared_tree::Sequence;
use pm_protocol::priority::{ProxyFormat, ProxySize};
use pm_proxy::{GenerationControl, GenerationRequest, ProxyStore};
use std::sync::atomic::AtomicBool;

/// As the app makes it.
pub(super) fn small_sound(profile: &Path, source: &Path) -> Result<Option<PathBuf>, String> {
    let tools = PathBuf::from(std::env::var_os("PM_FFMPEG_DIR").expect("source engine/env.sh")).join("bin");
    let store = ProxyStore::open(profile.join("proxies")).map_err(|e| e.to_string())?;
    let bytes = fs::read(source).map_err(|e| e.to_string())?;
    let made = pm_proxy::generate_sound(GenerationRequest {
        source,
        source_hash: blake3::hash(&bytes).to_hex().as_str(),
        format: ProxyFormat::Small,
        size: ProxySize::Small,
        ffmpeg: &tools.join("ffmpeg"),
        ffprobe: &tools.join("ffprobe"),
        store: &store,
        control: GenerationControl {
            cancel: &AtomicBool::new(false),
            pause: &|| false,
            on_pause: &|_| {},
            on_progress: &|_| {},
        },
    });
    Ok(made.map_err(|e| e.to_string())?.map(|made| made.stored.path))
}
/// A 16-bit WAV of `seconds` of a tone that climbs, at full level from its
/// first sample.
fn wav(rate: u32, channels: u16, seconds: f64) -> Vec<u8> {
    let frames = (f64::from(rate) * seconds) as u32;
    let block = channels * 2;
    let length = frames * u32::from(block);
    let mut out = b"RIFF".to_vec();
    out.extend((36 + length).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x01\0");
    out.extend(channels.to_le_bytes());
    out.extend(rate.to_le_bytes());
    out.extend((rate * u32::from(block)).to_le_bytes());
    out.extend([block.to_le_bytes(), 16u16.to_le_bytes()].concat());
    out.extend(b"data");
    out.extend(length.to_le_bytes());
    for n in 0..frames {
        let t = f64::from(n) / f64::from(rate);
        for channel in 0..channels {
            let tone = (std::f64::consts::TAU * (220. * f64::from(channel + 1) + 300. * t) * t).cos();
            out.extend(((tone * 16_000.) as i16).to_le_bytes());
        }
    }
    out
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
fn a_project_there_has_all_its_sound_and_its_stills() {
    let p = pair("scored", &[layer("a", None)], |_| {});
    p.sam.cloud().set_proxies_only(&p.sam.1.workspace, true).unwrap();
    let retained = p.sam.profile().join("media/retained");
    fs::create_dir_all(&retained).unwrap();
    let add = |id: &str, kind: &str, bytes: &[u8]| {
        let path = p.sam.0.path().join(id);
        fs::write(&path, bytes).unwrap();
        p.one.brings(&[&path], &[]);
        let asset = json!({ "id": id, "name": id, "kind": kind, "sourcePath": path, "size": bytes.len() });
        p.one.edit(|project| project["assets"][id] = asset);
        path
    };
    let music = add("music.wav", "audio", &wav(44_100, 2, 4.0071));
    let voice = add("voice.wav", "audio", &wav(48_000, 1, 2.503));
    add("click.wav", "audio", &wav(48_000, 2, 0.001));
    add("still.png", "image", b"a still");
    add("ship.obj", "model", b"a ship");
    // As small as its copy, which is six long.
    add("tiny.mov", "video", b"film s");
    // One the app keeps itself, as its importer does, and frames in a folder.
    let kept = b"a still kept by the app";
    fs::write(retained.join(hash(kept)), kept).unwrap();
    let frames = p.sam.0.path().join("frames");
    fs::create_dir_all(&frames).unwrap();
    (1..=2).for_each(|n| fs::write(frames.join(format!("shot_{n}.png")), format!("frame {n}")).unwrap());
    let (prefix, suffix) = ("shot_".into(), ".png".into());
    let shot = Sequence { prefix, suffix, padding: 1, first: 1, last: 2, rate: [24, 1], frames: vec![] };
    let local = shot.to_local(frames.to_str().unwrap());
    let sequence = p.sam.0.path().join("sequence.json");
    fs::write(&sequence, &local).unwrap();
    p.one.brings(&[&sequence], &[kept, &local]);
    p.one.edit(|project| {
        project["assets"]["kept"] = json!({ "id": "kept", "name": "kept.png", "kind": "image", "originalVersion": "v1" });
        project["nativeMediaVersions"] = json!({
            "version": 1, "baselines": {}, "owners": {},
            "originals": { "v1": { "sha256": hash(kept), "length": kept.len(), "mime": "image/png" } },
        });
        project["assets"]["shot"] = json!({
            "id": "shot", "name": "shot_[1-2].png", "kind": "video", "sourcePath": sequence,
            "imageSequence": { "fps": 24, "frames": 2, "first": 1, "last": 2 },
        });
    });
    // Nothing to ask: every file has its way there.
    p.one.push_as(None, |question| match question {
        Question::NoSmallCopy(files) => panic!("{files:?}"),
        _ => None,
    });
    assert_eq!(p.two.pull().files, []);
    let rest = p.two.here.shared(By::Person, |shared| shared.fetch_rest(&BTreeSet::new())).unwrap();
    let mut on_drive: Vec<_> = rest.iter().map(|file| (&*file.name, matches!(file.why, Fetched::Drive(_)))).collect();
    on_drive.sort();
    assert_eq!(on_drive, [("music.wav", true), ("voice.wav", true)]);

    let theirs = p.two.project();
    let at = |id: &str| PathBuf::from(theirs["assets"][id]["sourcePath"].as_str().unwrap());
    for (id, bytes) in [("still.png", &b"a still"[..]), ("ship.obj", b"a ship"), ("tiny.mov", b"film s")] {
        assert_eq!(fs::read(at(id)).unwrap(), bytes, "{id}");
    }
    assert_eq!(heard(&at("click.wav")), heard(&p.sam.0.path().join("click.wav")));
    assert_eq!(fs::read(p.ada.profile().join("media/retained").join(hash(kept))).unwrap(), kept);
    let small = p.two.small.lock().unwrap().clone();
    assert_eq!(small.keys().collect::<Vec<_>>(), ["music.wav", "shot", "voice.wav"]);
    assert_eq!(fs::read(&small["shot"]).unwrap(), b"frames");
    for (id, original) in [("music.wav", music), ("voice.wav", voice)] {
        let ((rate, whole), (small_rate, small)) = (heard(&original), heard(&small[id]));
        assert_eq!((rate, whole.len(), whole[0].len()), (small_rate, small.len(), small[0].len()), "{id}");
        for (whole, small) in whole.iter().zip(&small) {
            let off = apart(whole, small, 0);
            assert!(off < 0.01 && off * 3. < apart(whole, small, 1).min(apart(small, whole, 1)), "{id}: {off}");
        }
    }

    // A later version says nothing new of what is there.
    p.one.edit(|project| project["name"] = json!("Mixed"));
    p.one.push();
    add("late.png", "image", b"a late still");
    fs::write(retained.join(hash(b"kept too")), "kept too").unwrap();
    p.one.brings(&[], &[b"kept too"]);
    p.one.edit(|project| {
        project["assets"]["again"] = json!({ "id": "again", "name": "again.png", "kind": "image", "originalVersion": "v2" });
        project["nativeMediaVersions"]["originals"]["v2"] =
            json!({ "sha256": hash(b"kept too"), "length": 8, "mime": "image/png" });
    });
    p.one.push();
    assert_eq!(p.two.pull().files, []);
}
