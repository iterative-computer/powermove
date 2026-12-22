//! pm.watch through run_script: a span's frames in time order with the
//! script's result, and its sound: the sound itself (one WAV) for a model
//! that hears, what was said and where it sounds for one that doesn't;
//! within a watch's, a script's and a conversation's caps, and never
//! failing on transcription. pm.review goes on when transcription fails.
//! Synthetic fixtures only: no provider, window or user's profile.
use base64::Engine as _;
use pm_kernel::{MediaCommand, Origin};
use pm_mcp::media_tools::{FrameRequest, MediaSource, Probe, SheetRequest, Sound, SoundRequest, Stop, Voice};
use pm_mcp::services::{FrozenProject, Image, MediaRequest, Speech};
use pm_mcp::{Automation, CaptureRequest, EngineHook, Error, McpSession, Result};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const CODEX: (&str, &str) = ("codex-mcp-client", "0.169.0");
const OLD_CODEX: (&str, &str) = ("codex-mcp-client", "0.168.0");
const CLAUDE: (&str, &str) = ("claude-code", "2.1.0");

/// The engine's eyes and ears on the footage: IMG_6476.MOV (9.03 s of
/// upright phone video with sound) and a 300 s talk (landscape, with
/// sound). It draws every frame asked and hears every span asked, a tone
/// with speech 0.5–1.9 s in (none in a span shorter than the voice check's
/// 1.6 s window), and says what plays: the clip 2–11.03 s, or the media.
/// The mix is silent where nothing plays, unless an unnamed one's sounds
/// where it names nothing.
/// A slow one hears nothing until its watch is stopped, a stalled one draws
/// nothing until then; a broken one fails unexpectedly (panics) when asked
/// for sound.
#[derive(Default)]
struct Footage {
    heard: Mutex<Vec<SoundRequest>>,
    rendered: Mutex<Vec<CaptureRequest>>,
    /// Each sheet's cells, and whether it was the composition's.
    sheets: Mutex<Vec<(usize, bool)>>,
    slow: AtomicBool,
    /// How long a slow sound took to be stopped.
    stopped_after: Mutex<Option<Duration>>,
    stalled: AtomicBool,
    /// Draws a stalled one finishes before it stalls.
    stall_after: std::sync::atomic::AtomicUsize,
    /// How long each stalled draw took to be stopped.
    stalls: Mutex<Vec<Duration>>,
    unnamed: AtomicBool,
    /// Its clip muted in the cut: the mix plays nothing of it.
    muted: AtomicBool,
    broken: AtomicBool,
    /// Called as it draws a media file's frames or sheet.
    drawing: Mutex<Option<Box<dyn Fn() + Send>>>,
}
fn png(width: u32, height: u32) -> String {
    let picture = image::RgbImage::from_fn(width, height, |x, y| image::Rgb([(x % 251) as u8, (y % 241) as u8, 96]));
    let mut out = std::io::Cursor::new(vec![]);
    picture.write_to(&mut out, image::ImageFormat::Png).unwrap();
    base64::engine::general_purpose::STANDARD.encode(out.into_inner())
}
impl Footage {
    /// Whether a draw stalled: it waited for its stop (12 s at most).
    fn stall(&self, stop: &Stop) -> bool {
        if !self.stalled.load(Ordering::Relaxed) || self.stall_after.fetch_sub(1, Ordering::Relaxed) > 0 {
            return false;
        }
        self.stall_after.store(0, Ordering::Relaxed);
        let began = Instant::now();
        while !stop.now() && began.elapsed() < Duration::from_secs(12) {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.stalls.lock().unwrap().push(began.elapsed());
        true
    }
}
fn media(id: &str) -> (f64, u32, u32, f64) {
    match id {
        "a" => (9.03, 1080, 1920, 30.),
        "slow" => (10., 1920, 1080, 60.),
        _ => (300., 1920, 1080, 25.),
    }
}
impl EngineHook for Footage {
    fn capture(&self, r: &CaptureRequest) -> Result<Value> {
        self.rendered.lock().unwrap().push(r.clone());
        let data = png(r.width, r.width * 9 / 16);
        Ok(json!({"images": r.times.iter().map(|_| format!("data:image/png;base64,{data}")).collect::<Vec<_>>()}))
    }
    /// Stalled, the frames of the first half of its times are finished.
    fn capture_snapshot_until(&self, r: &CaptureRequest, p: &FrozenProject, stop: &Stop) -> Result<Value> {
        let mut r = r.clone();
        if self.stall(stop) {
            r.times.truncate(r.times.len() / 2);
        }
        self.capture_snapshot(&r, p)
    }
    fn resolve_media(&self, r: &MediaRequest) -> Result<MediaSource> {
        let asset = r.asset.clone().unwrap();
        let (duration, ..) = media(asset["id"].as_str().unwrap());
        Ok(MediaSource { asset, duration: Some(duration), proxy: false, layer: None })
    }
    fn probe(&self, _: &MediaRequest, s: &MediaSource) -> Result<Probe> {
        let (duration, width, height, fps) = media(s.asset["id"].as_str().unwrap());
        Ok(Probe {
            format: Some("mov/mp4".into()),
            duration: Some(duration),
            start: 0.,
            bitrate_kbps: None,
            video: vec![json!({"index":0,"codec":"hevc","width":width,"height":height,"fps":fps})],
            audio: vec![json!({"index":1,"codec":"aac","sampleRate":48000,"channels":2})],
            other_streams: 0,
        })
    }
    fn sample(&self, r: &FrameRequest) -> Result<Vec<Image>> {
        if self.stall(&r.stop) {
            return Err(Error::invalid("The frames were stopped."));
        }
        if let Some(drawing) = &*self.drawing.lock().unwrap() {
            drawing();
        }
        Ok(r.frames.iter().map(|_| Image { data: png(r.width, r.height), mime_type: "image/png".into() }).collect())
    }
    fn sheet(&self, r: &SheetRequest) -> Result<Image> {
        if self.stall(&r.stop) {
            return Err(Error::invalid("The frames were stopped."));
        }
        if let Some(drawing) = &*self.drawing.lock().unwrap() {
            drawing();
        }
        let composition = r.request.arguments["target"] == "composition";
        self.sheets.lock().unwrap().push((r.cells.len(), composition));
        let p = &r.plan;
        Ok(Image {
            data: png(p.columns as u32 * p.cell_width, p.rows as u32 * p.cell_height),
            mime_type: "image/png".into(),
        })
    }
    fn sound(&self, r: &SoundRequest) -> Result<Sound> {
        self.heard.lock().unwrap().push(r.clone());
        assert!(!self.broken.load(Ordering::Relaxed), "the mixer broke");
        if self.slow.load(Ordering::Relaxed) {
            let began = Instant::now();
            while !r.stop.now() && began.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(10));
            }
            *self.stopped_after.lock().unwrap() = Some(began.elapsed());
            return Err(Error::invalid("The mix was stopped."));
        }
        let n = ((r.end - r.start) * f64::from(r.rate)).round() as usize;
        let media = r.request.layer.is_none() && r.request.arguments["target"] != "composition";
        let voices = if media {
            let asset = r.request.asset.as_ref().unwrap();
            let name = asset["name"].as_str().unwrap_or_default().to_owned();
            vec![Voice { clip: None, name, asset: asset["id"].as_str().unwrap().into(), runs: vec![vec![[r.start, r.start], [r.end, r.end]]] }]
        } else {
            let (a, b) = (r.start.max(2.), r.end.min(11.03));
            let clip = Voice { clip: Some("clip".into()), name: "IMG_6476.MOV".into(), asset: "a".into(), runs: vec![vec![[a, a - 2.], [b, b - 2.]]] };
            (b > a).then_some(clip).into_iter().collect()
        };
        let (voices, sounds) = if self.unnamed.load(Ordering::Relaxed) && !media {
            (vec![], true)
        } else if self.muted.load(Ordering::Relaxed) && !media {
            (vec![], false)
        } else {
            (voices.clone(), !voices.is_empty())
        };
        Ok(Sound {
            samples: (0..n).map(|i| if sounds { (i as f32 * 0.07).sin() * 0.25 } else { 0. }).collect(),
            rate: r.rate,
            speech: if r.end - r.start < 1.6 || !sounds { vec![] } else { vec![[r.start + 0.5, r.start + 1.9]] },
            music: vec![],
            silence: if sounds { vec![] } else { vec![[r.start, r.end]] },
            integrated_lufs: sounds.then_some(-18.24),
            peak_db: sounds.then_some(-12.04),
            notes: vec![],
            voices,
        })
    }
}

/// The app's speech service: a transcript of every file (source seconds),
/// or the refusal it answers with (to every call, or to those that
/// perceive one thing).
struct Said {
    refusal: Option<Error>,
    refuse_perceive: Mutex<Option<(&'static str, Error)>>,
    asked: Mutex<Vec<Value>>,
}
impl Speech for Said {
    fn transcribe(&self, _: &FrozenProject, args: &Value) -> Result<Value> {
        self.asked.lock().unwrap().push(args.clone());
        if let Some(refusal) = &self.refusal {
            return Err(refusal.clone());
        }
        if let Some((perceive, refusal)) = &*self.refuse_perceive.lock().unwrap()
            && args["perceive"] == *perceive
        {
            return Err(refusal.clone());
        }
        Ok(json!({"asset":{"id":args["assetId"]},"timeBase":"source","wordFormat":"[text, start, end]","segments":[
            {"start":0.5,"end":1.4,"text":"Can I borrow it?","words":[["Can",0.5,0.7],["I",0.7,0.8],["borrow",0.8,1.1],["it?",1.1,1.4]]},
            {"start":1.6,"end":1.9,"text":"Sure.","words":[["Sure.",1.6,1.9]]}]}))
    }
    fn captions(&self, _: &FrozenProject, _: &Value, _: u32) -> Result<Value> {
        unreachable!()
    }
}

struct Fixture {
    root: PathBuf,
    project: String,
    host: Arc<Mutex<Automation>>,
    engine: Arc<Footage>,
    speech: Arc<Said>,
}
impl Fixture {
    /// A 1920×1080 composition 20 s long ("Main") where IMG_6476.MOV plays
    /// 2–11.03 s with its own sound; the talk is in the project, unused.
    fn new(refusal: Option<Error>) -> Self {
        let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-watch"));
        let mut host = Automation::new(root.clone(), root.join("exports")).unwrap();
        let id: String = host
            .create_project(&json!({"name":"Synthetic watch","width":1920,"height":1080,"duration":20}))
            .unwrap()["projectId"]
            .as_str()
            .unwrap()
            .into();
        // Kept transcripts are keyed on the file's fingerprint: each fixture its own.
        let print = pm_kernel::new_id("print");
        let asset = |id: &str, name: &str| {
            let (dur, w, h, _) = media(id);
            let record = json!({"id":id,"name":name,"kind":"video","dur":dur,"w":w,"h":h,"persisted":true,
                "sourcePath":format!("/synthetic/{name}"),"fingerprint":format!("{print}-{id}")});
            MediaCommand::AddAsset { asset_id: id.into(), asset: pm_model::json::parse(&record.to_string()).unwrap() }.into()
        };
        let r = host.revision(&id).unwrap();
        host.apply_commands(&id, vec![asset("a", "IMG_6476.MOV"), asset("talk", "talk.mov")], "Synthetic fixture", Origin::Mcp, r, 1)
            .unwrap();
        let engine = Arc::new(Footage::default());
        let speech = Arc::new(Said { refusal, refuse_perceive: Mutex::default(), asked: Mutex::default() });
        host.engine = Some(engine.clone());
        host.speech = Some(speech.clone());
        let f = Self { root, project: id, host: Arc::new(Mutex::new(host)), engine, speech };
        let mut s = f.session(None);
        ok(s.call("apply_commands", json!({"commands":[
            {"type":"add_layer","id":"clip","layerType":"video","name":"IMG_6476.MOV","from":2,"duration":9.03,
             "content":{"asset":"a","trim":0,"speed":1,"embeddedAudio":true}}]})));
        ok(s.call("finish_session", json!({"commit":true})));
        f
    }
    fn session(&self, client: Option<(&str, &str)>) -> McpSession {
        let mut s = McpSession::new(self.host.clone());
        if let Some((name, version)) = client {
            s.set_client(name, version);
        }
        ok(s.call("start_session", json!({"prompt":"Synthetic watch"})));
        s
    }
    /// Runs `script` for `client`: the result's content blocks and its reply.
    fn run(&self, client: (&str, &str), script: &str) -> (Vec<Value>, Value) {
        let mut s = self.session(Some(client));
        let out = s.call("run_script", json!({ "script": script }));
        assert_eq!(out["isError"], false, "{out}");
        let content = out["content"].as_array().unwrap().clone();
        let reply: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
        ok(s.call("finish_session", json!({"commit":true})));
        (content, reply)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn ok(v: Value) -> Value {
    assert_eq!(v["isError"], false, "{v}");
    serde_json::from_str(v["content"][0]["text"].as_str().unwrap()).unwrap()
}
fn of_type<'a>(content: &'a [Value], kind: &str) -> Vec<&'a Value> {
    content.iter().filter(|c| c["type"] == kind).collect()
}
fn bytes(block: &Value) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(block["data"].as_str().unwrap()).unwrap()
}
fn size(block: &Value) -> (u32, u32) {
    assert_eq!(block["mimeType"], "image/jpeg");
    let picture = image::load_from_memory(&bytes(block)).unwrap();
    (picture.width(), picture.height())
}
fn times(w: &Value) -> Vec<f64> {
    w["times"].as_array().unwrap().iter().map(|t| t.as_f64().unwrap()).collect()
}
fn span(w: &Value) -> (f64, f64, &str) {
    let s = &w["span"];
    (s["start"].as_f64().unwrap(), s["end"].as_f64().unwrap(), s["timeBase"].as_str().unwrap())
}
/// A provider run of `access` whose thread works in `thread`, and a
/// session of it (Codex 0.169, which hears).
fn grant(f: &Fixture, thread: &std::path::Path, access: &'static str) {
    let mut host = f.host.lock().unwrap();
    let (project, dir) = (f.project.clone(), thread.to_path_buf());
    host.agent_grants = Some(Arc::new(move |token| (token == "synthetic-grant").then(|| ("synthetic-run".into(), access.into()))));
    host.agent_projects = Some(Arc::new(move |token| (token == "synthetic-grant").then(|| project.clone())));
    host.agent_workspace = Some(Arc::new(move |token| (token == "synthetic-grant").then(|| dir.clone())));
}
fn run_session(f: &Fixture) -> McpSession {
    let mut s = McpSession::new(f.host.clone());
    s.set_agent_run("synthetic-grant");
    s.set_client(CODEX.0, CODEX.1);
    ok(s.call("start_session", json!({"prompt":"Synthetic watch"})));
    s
}
/// Where the host keeps the count of sound a thread's conversation heard.
fn heard_count(f: &Fixture, thread: &std::path::Path) -> PathBuf {
    let name = &pm_model::hash::sha256_hex(thread.to_string_lossy().as_bytes())[..32];
    f.root.join("watch-heard").join(format!("{name}.json"))
}
fn traced(reply: &Value) -> Vec<String> {
    reply["trace"].as_array().unwrap().iter().map(|t| t["label"].as_str().unwrap_or_default().to_owned()).collect()
}

/// GPT through Codex (0.169 passes sound on): the clip's frames at 3 fps in
/// time order, each after a line with its time, then one 16 kHz mono WAV of
/// the whole span. Codex may run a model that doesn't hear, so what was said
/// comes too.
#[test]
fn a_model_that_hears_gets_the_frames_in_order_and_one_wav_of_the_span() {
    let f = Fixture::new(None);
    let (content, reply) = f.run(CODEX, "return await pm.watch(\"clip\" as LayerId);");
    let w = &reply["value"];
    assert_eq!(w["watched"], "IMG_6476.MOV 0:02–0:11 · 28 frames · with sound", "{w}");
    assert_eq!((&w["heard"], &w["layout"], w["fps"].as_f64()), (&json!("sound"), &json!("frames"), Some(3.)));
    assert_eq!(span(w), (2., 11.03, "composition"));
    assert_eq!(w["of"], json!({"kind":"clip","id":"clip","name":"IMG_6476.MOV"}));
    assert_eq!(w["size"], json!({"width":432,"height":768}), "upright, 768 on its long side");
    let t = times(w);
    assert_eq!(t.len(), 28);
    assert_eq!(&t[..3], &[2.0, 2.333, 2.667]);
    assert!(t.windows(2).all(|p| p[1] > p[0]) && *t.last().unwrap() <= 11.03 - 1. / 30., "{t:?}");

    // The digest, then each frame after the line with its time, then the sound.
    let digest = content[1]["text"].as_str().unwrap();
    assert!(digest.starts_with("Watched IMG_6476.MOV 0:02–0:11 · 28 frames · with sound\n"), "{digest}");
    assert!(digest.contains("Said:\n  0:02.50–0:03.40 “Can I borrow it?”"), "{digest}");
    let frames = &content[2..content.len() - 1];
    assert_eq!(frames.len(), 56);
    for (pair, at) in frames.chunks(2).zip(&t) {
        assert_eq!(pair[0]["text"], format!("Frame at {at} s"));
        assert_eq!(size(&pair[1]), (432, 768));
    }
    let audio = of_type(&content, "audio");
    assert_eq!(audio.len(), 1, "one sound for the span");
    assert_eq!(content.last().unwrap()["mimeType"], "audio/wav");
    let wav = bytes(audio[0]);
    assert_eq!((&wav[..4], &wav[8..16]), (&b"RIFF"[..], &b"WAVEfmt "[..]));
    assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 1, "mono");
    assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
    assert_eq!(u16::from_le_bytes([wav[34], wav[35]]), 16, "16-bit PCM");
    assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize, 144_480 * 2, "9.03 s at 16 kHz");
    assert_eq!(w["audio"], json!({"seconds":9.03,"rate":16000,"format":"wav"}));

    // The engine heard the clip as it plays there, in composition seconds.
    let heard = f.engine.heard.lock().unwrap();
    assert_eq!(heard.len(), 1);
    assert_eq!((heard[0].start, heard[0].end, heard[0].rate), (2., 11.03, 16_000));
    assert_eq!(heard[0].request.layer.as_ref().unwrap()["id"], "clip");
    assert_eq!(w["transcript"], json!([{"start":2.5,"end":3.4,"text":"Can I borrow it?"},{"start":3.6,"end":3.9,"text":"Sure."}]));
    assert_eq!(w["sound"]["speech"], json!([[2.5, 3.9]]));
    let loudness = &w["sound"]["loudness"];
    assert_eq!((loudness["integratedLufs"].as_f64(), loudness["peakDb"].as_f64()), (Some(-18.2), Some(-12.)));
    assert!(traced(&reply).contains(&"Watched IMG_6476.MOV 0:02–0:11 · 28 frames · with sound".to_owned()), "{:?}", traced(&reply));
}

/// Claude takes no sound and reads frames four to a contact sheet; Codex
/// before 0.169 drops sound: each gets what was said and the sound facts,
/// and no sound block.
#[test]
fn a_model_that_does_not_hear_gets_what_was_said_and_no_sound() {
    for (client, layout, images, why) in [
        (CLAUDE, "sheets", 7, "Claude models take text and images, not sound"),
        (OLD_CODEX, "frames", 28, "Codex 0.168.0 passes no sound on (0.169 and later do)"),
    ] {
        let f = Fixture::new(None);
        let (content, reply) = f.run(client, "return await pm.watch(\"clip\" as LayerId);");
        let w = &reply["value"];
        assert_eq!((&w["layout"], &w["heard"], &w["why"]), (&json!(layout), &json!("transcript"), &json!(why)), "{w}");
        assert_eq!(w["watched"], "IMG_6476.MOV 0:02–0:11 · 28 frames · with transcript");
        assert!(of_type(&content, "audio").is_empty(), "{client:?} hears no sound");
        assert_eq!(of_type(&content, "image").len(), images);
        assert!(w.get("audio").is_none());
        assert_eq!(w["transcript"][0], json!({"start":2.5,"end":3.4,"text":"Can I borrow it?"}));
        let digest = content[1]["text"].as_str().unwrap();
        assert!(digest.contains(&format!("Heard: what was said, below ({why}).")), "{digest}");
        assert!(digest.contains("Sound: speech 0:02.50–0:03.90 · music none · silence none · -18.2 LUFS, peak -12.0 dBFS."), "{digest}");
        if layout == "sheets" {
            // Upright frames four to a row, each cell stamped with its time.
            assert!(digest.contains("28 frames at 3 fps (composition time, seconds), four to a contact sheet"), "{digest}");
            assert_eq!(content[2]["text"], "Frames at 2, 2.333, 2.667, 3 s");
            assert_eq!(f.engine.sheets.lock().unwrap().iter().map(|s| s.0).sum::<usize>(), 28);
            let (width, height) = size(&content[3]);
            assert!(width > height && width <= 2000 && height <= 2000, "{width}×{height}");
        }
    }
}

/// Transcription failing (the cloud refusing, no speech model) never fails a
/// watch: the frames and sound facts come back, and why says what failed.
#[test]
fn a_watch_never_fails_on_transcription() {
    let refused = Error {
        code: "invalid_request".into(),
        message: "Powermove Cloud answered but couldn’t transcribe right now (transcription unavailable). The problem is on Powermove’s side, not your connection.".into(),
        backing: None,
    };
    let missing = Error {
        code: "transcription-model-missing".into(),
        message: json!({"status":"model-required","message":"No speech model that can transcribe speech is on this Mac yet."}).to_string(),
        backing: None,
    };
    for (refusal, why) in [
        (refused, "Claude models take text and images, not sound; transcription failed: Powermove Cloud answered but couldn’t transcribe right now (transcription unavailable). The problem is on Powermove’s side, not your connection"),
        (missing, "Claude models take text and images, not sound; no speech model can transcribe it here yet (Settings › Transcription downloads one)"),
    ] {
        let f = Fixture::new(Some(refusal));
        let (content, reply) = f.run(CLAUDE, "return await pm.watch(\"clip\" as LayerId);");
        let w = &reply["value"];
        assert_eq!((&w["heard"], &w["why"]), (&json!("nothing"), &json!(why)), "{w}");
        assert_eq!(w["watched"], "IMG_6476.MOV 0:02–0:11 · 28 frames · no sound");
        assert_eq!((w["frames"].as_u64(), of_type(&content, "image").len()), (Some(28), 7));
        assert_eq!(w["sound"]["speech"], json!([[2.5, 3.9]]), "what sounds where stands");
        assert!(!f.speech.asked.lock().unwrap().is_empty());
    }
}

/// A watch hands back at most 48 frames; one script's watches at most 96
/// frames and 240 s of sound. What is left out is said.
#[test]
fn caps_hold_across_a_scripts_watches() {
    let f = Fixture::new(None);
    let (content, reply) = f.run(
        CODEX,
        "const a = await pm.watch(\"talk\" as MediaId, { end: 100, fps: 2 });\n\
         const b = await pm.watch(\"talk\" as MediaId, { start: 100, end: 200, fps: 2 });\n\
         const c = await pm.watch(\"talk\" as MediaId, { start: 200, end: 300 });\n\
         const d = await pm.watch(\"talk\" as MediaId, { end: 10 });\n\
         return [a, b, c, d].map((w) => ({ watched: w.watched, frames: w.frames, sound: w.audio?.seconds ?? 0, heard: w.heard, left: w.left ?? [] }));",
    );
    let w = reply["value"].as_array().unwrap();
    assert_eq!(w[0]["watched"], "talk.mov 0:00–1:40 · 48 frames · with sound", "{w:?}");
    assert_eq!(w[0]["left"], json!(["2 fps would be 200 frames; a watch hands back at most 48, so it took 0.48 fps"]));
    let sound: Vec<f64> = w.iter().map(|w| w["sound"].as_f64().unwrap()).collect();
    assert_eq!(sound, [100., 100., 40., 0.]);
    assert_eq!((&w[1]["frames"], &w[2]["frames"], &w[3]["frames"]), (&json!(48), &json!(0), &json!(0)));
    assert_eq!(w[2]["watched"], "talk.mov 3:20–5:00 · 0 frames · with sound");
    assert_eq!(
        w[2]["left"],
        json!([
            "34 of 34 frames: one script's watches hand back at most 96 (watch more in the next script)",
            "sound past 240 s: one script's watches hand back at most 240 s of sound (its facts cover the whole span)"
        ])
    );
    // Out of sound: what was said instead.
    assert_eq!(w[3]["heard"], "transcript", "{w:?}");
    assert_eq!(of_type(&content, "image").len(), 96);
    let audio = of_type(&content, "audio");
    assert_eq!(audio.len(), 3);
    let seconds: usize = audio.iter().map(|a| (bytes(a).len() - 44) / 2).sum();
    assert_eq!(seconds, 240 * 16_000);
}

/// OpenAI refuses a request carrying more than 64 MiB of decoded sound,
/// history included: a conversation hears at most twelve minutes, counted
/// across its thread's runs, and later watches give what was said.
#[test]
fn a_conversation_hears_at_most_twelve_minutes_of_sound() {
    let f = Fixture::new(None);
    let thread = f.root.join("thread");
    grant(&f, &thread, "project");
    let run = || run_session(&f);
    let mut first = run();
    for _ in 0..3 {
        let reply = ok(first.call(
            "run_script",
            json!({"script": "const a = await pm.watch(\"talk\" as MediaId, { end: 120, fps: 0.1 });\n\
                const b = await pm.watch(\"talk\" as MediaId, { start: 120, end: 240, fps: 0.1 });\n\
                return [a.audio?.seconds, b.audio?.seconds];"}),
        ));
        assert_eq!(reply["value"], json!([120, 120]), "{reply}");
    }
    ok(first.call("finish_session", json!({"commit":true})));
    let kept: Value = serde_json::from_slice(&std::fs::read(heard_count(&f, &thread)).unwrap()).unwrap();
    assert_eq!(kept, json!({"seconds": 720.0}));
    assert!(!thread.join("artifacts").exists(), "nothing in the agent's workspace");
    // The thread's next run: what was said, and why.
    let mut next = run();
    let out = next.call("run_script", json!({"script": "return await pm.watch(\"talk\" as MediaId, { end: 10 });"}));
    let content = out["content"].as_array().unwrap().clone();
    assert!(of_type(&content, "audio").is_empty());
    let w = &ok(out)["value"];
    assert_eq!(w["heard"], "transcript", "{w}");
    assert_eq!(
        w["why"],
        "this conversation already heard 12 minutes of sound, the most one holds before its requests fail; a new thread hears again"
    );
    assert_eq!(w["transcript"][0], json!({"start":0.5,"end":1.4,"text":"Can I borrow it?"}), "{w}");
}

/// The composition as the person sees and hears it: its frames rendered,
/// its mix heard, what its clips say where they play.
#[test]
fn the_composition_is_watched_as_it_plays() {
    let f = Fixture::new(None);
    let (content, reply) = f.run(CODEX, "return await pm.watch(\"composition\", { start: 0, end: 12 });");
    let w = &reply["value"];
    assert_eq!(w["watched"], "Main 0:00–0:12 · 36 frames · with sound", "{w}");
    assert_eq!(w["of"]["kind"], "composition");
    assert_eq!(span(w), (0., 12., "composition"));
    // Rendered sixteen at a time (a stop lands between them).
    let rendered = f.engine.rendered.lock().unwrap();
    assert_eq!(rendered.iter().map(|r| (r.times.len(), r.width)).collect::<Vec<_>>(), [(16, 768), (16, 768), (4, 768)]);
    assert_eq!(size(of_type(&content, "image")[0]), (768, 432));
    let heard = f.engine.heard.lock().unwrap();
    assert_eq!(heard[0].request.arguments["target"], "composition", "the mix");
    assert_eq!((heard[0].start, heard[0].end), (0., 12.));
    assert_eq!(of_type(&content, "audio").len(), 1);
    assert_eq!(w["transcript"][1], json!({"start":3.6,"end":3.9,"text":"Sure."}));
    drop((rendered, heard));

    let (content, reply) = f.run(CLAUDE, "return await pm.watch(\"composition\", { start: 0, end: 12, sound: false });");
    let w = &reply["value"];
    assert_eq!(w["watched"], "Main 0:00–0:12 · 24 frames · no sound", "{w}");
    assert_eq!(w["why"], "sound: false was asked");
    assert_eq!(of_type(&content, "image").len(), 6, "24 frames at 2 fps, four to a sheet");
    assert!(f.engine.sheets.lock().unwrap().iter().all(|(_, composition)| *composition));
    assert!(w["sound"].is_null() && of_type(&content, "audio").is_empty());
}

/// Whether a watch hands back sound is its mix's to say: a mix that sounds
/// where the mixer names none of its clips is heard, and that what was
/// said there isn't known is said apart (a clip's own mix reads its media
/// where it plays); where the mix is silent and no clip plays, nothing is.
#[test]
fn a_mix_that_sounds_is_heard_though_the_mixer_names_no_clip() {
    let f = Fixture::new(None);
    f.engine.unnamed.store(true, Ordering::Relaxed);
    let (content, reply) = f.run(CODEX, "return await pm.watch(\"composition\", { start: 12, end: 16 });");
    let w = &reply["value"];
    assert_eq!(w["heard"], "sound", "{w}");
    assert_eq!(w["transcriptNote"], "what was said isn't known: which clips sound here couldn't be told", "{w}");
    assert_eq!(w["sound"]["loudness"]["peakDb"], -12., "{w}");
    assert_eq!(of_type(&content, "audio").len(), 1);
    let (content, reply) = f.run(CODEX, "return await pm.watch(\"clip\" as LayerId, { start: 2, end: 6 });");
    let w = &reply["value"];
    assert_eq!(w["heard"], "sound", "{w}");
    assert_eq!(w["transcript"][0], json!({"start":2.5,"end":3.4,"text":"Can I borrow it?"}), "{w}");
    assert_eq!(of_type(&content, "audio").len(), 1);

    f.engine.unnamed.store(false, Ordering::Relaxed);
    let (content, reply) = f.run(CODEX, "return await pm.watch(\"composition\", { start: 12, end: 16 });");
    let w = &reply["value"];
    assert_eq!(w["heard"], "nothing", "{w}");
    assert_eq!(w["why"], "nothing in the composition plays sound here", "{w}");
    assert!(w["sound"].is_null() && of_type(&content, "audio").is_empty(), "{w}");
}

/// What was said is read of the media the watch froze: media relinked
/// while the watch draws isn't transcribed for it, and its transcript says
/// why it isn't known.
#[test]
fn a_watch_reads_no_transcript_of_media_relinked_during_it() {
    let f = Fixture::new(None);
    let relinked = Arc::new(AtomicBool::new(false));
    *f.engine.drawing.lock().unwrap() = Some(Box::new({
        let (host, project, relinked) = (f.host.clone(), f.project.clone(), relinked.clone());
        move || {
            if relinked.swap(true, Ordering::AcqRel) {
                return;
            }
            let record = json!({"id":"talk","name":"other.mov","kind":"video","dur":300,"w":1920,"h":1080,"persisted":true,
                "sourcePath":"/synthetic/other.mov","fingerprint":pm_kernel::new_id("print")});
            let relink = MediaCommand::AddAsset { asset_id: "talk".into(), asset: pm_model::json::parse(&record.to_string()).unwrap() };
            let mut host = host.lock().unwrap();
            let r = host.revision(&project).unwrap();
            host.apply_commands(&project, vec![relink.into()], "Relink", Origin::Mcp, r, 1).unwrap();
        }
    }));
    let (_, reply) = f.run(CLAUDE, "return await pm.watch(\"talk\" as MediaId, { end: 10 });");
    let w = &reply["value"];
    assert!(relinked.load(Ordering::Acquire), "relinked mid-watch");
    assert_eq!(w["transcript"], json!([]), "{w}");
    assert!(w["why"].as_str().unwrap().contains("relinked"), "{w}");
    assert!(f.speech.asked.lock().unwrap().is_empty(), "the relinked file wasn't transcribed");
}

/// A clip muted in the cut whose file speaks where it plays says so, with
/// what its file says there (read where the clip plays, in composition
/// time), unheard in the cut.
#[test]
fn a_muted_clip_says_what_its_file_says_where_it_plays() {
    let f = Fixture::new(None);
    f.engine.muted.store(true, Ordering::Relaxed);
    let (content, reply) = f.run(CODEX, "return await pm.watch(\"clip\" as LayerId, { start: 2, end: 6 });");
    let w = &reply["value"];
    assert!(of_type(&content, "audio").is_empty(), "{w}");
    assert_eq!(w["heard"], "transcript", "{w}");
    assert_eq!(
        w["why"],
        "the clip plays no sound of its own (its sound is off, muted, or on a separate audio layer); its file has speech where the clip plays, unheard in the cut (what it says is the transcript)"
    );
    assert_eq!(w["transcript"][0], json!({"start":2.5,"end":3.4,"text":"Can I borrow it?"}), "{w}");
    let heard = f.engine.heard.lock().unwrap();
    let file = heard.last().unwrap();
    assert!(file.request.layer.is_none(), "its file");
    assert!(file.start.abs() < 1e-6 && (file.end - 4.).abs() < 1e-6, "where the clip plays: {:?}", (file.start, file.end));
}

/// Arguments say what they take, in their units.
#[test]
fn a_watch_names_what_it_takes() {
    let f = Fixture::new(None);
    let mut s = f.session(Some(CODEX));
    for (script, says) in [
        ("await pm.watch(\"clip\" as LayerId, { start: 0, end: 4 });", "“IMG_6476.MOV” plays 2–11.03 s (composition time)"),
        ("await pm.watch(\"clip\" as LayerId, { fps: 30 });", "fps is frames a second, above 0 and at most 8"),
        ("await pm.watch(\"clip\" as LayerId, { from: 1 } as any);", "no option \"from\"; options are start, end, fps, width, sound"),
        ("await pm.watch(\"nothing\" as LayerId);", "pm.watch(of): \"nothing\" is neither a media asset nor a layer"),
    ] {
        let out = s.call("run_script", json!({ "script": script }));
        let reply: Value = serde_json::from_str(out["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(reply["ok"], false, "{script}: {reply}");
        assert!(reply["error"].as_str().unwrap_or_default().contains(says), "{script}: {reply}");
    }
}

/// pm.review with transcription failing: the checks on words are left out
/// and said, and the rest of the review stands.
#[test]
fn review_goes_on_when_transcription_fails() {
    let refused = Error {
        code: "invalid_request".into(),
        message: "Powermove Cloud answered but couldn’t transcribe right now (transcription unavailable). The problem is on Powermove’s side, not your connection.".into(),
        backing: None,
    };
    let f = Fixture::new(Some(refused));
    let (_, reply) = f.run(CLAUDE, "return await pm.review({ frames: false, loudness: false });");
    let r = &reply["value"];
    assert!(r["verdict"].as_str().unwrap().ends_with("; cuts inside words not checked (transcription failed)"), "{r}");
    let unchecked = r["unchecked"][0].as_str().unwrap();
    assert!(
        unchecked.starts_with("Cuts inside words and the joins: transcription failed (Powermove Cloud answered but couldn’t transcribe right now"),
        "{unchecked}"
    );
    assert!(r["findings"].is_array());
}

/// Two connections of one conversation (its thread) share its twelve
/// minutes: each watch takes its sound from the host's count before it
/// reads it, so a session opened before the other heard still finds the
/// count spent.
#[test]
fn two_sessions_of_one_conversation_share_its_twelve_minutes() {
    let f = Fixture::new(None);
    let thread = f.root.join("thread");
    grant(&f, &thread, "project");
    let (mut first, mut second) = (run_session(&f), run_session(&f));
    let hear = |s: &mut McpSession| -> Vec<Value> {
        let reply = ok(s.call(
            "run_script",
            json!({"script": "const a = await pm.watch(\"talk\" as MediaId, { end: 120, fps: 0.1 });\n\
                const b = await pm.watch(\"talk\" as MediaId, { start: 120, end: 240, fps: 0.1 });\n\
                return [a.audio?.seconds ?? 0, b.audio?.seconds ?? 0];"}),
        ));
        reply["value"].as_array().unwrap().clone()
    };
    let mut heard = vec![];
    for _ in 0..2 {
        heard.extend(hear(&mut first));
        heard.extend(hear(&mut second));
    }
    let total: f64 = heard.iter().map(|s| s.as_f64().unwrap()).sum();
    assert_eq!(total, 720., "{heard:?}");
    assert_eq!(heard[6..], [json!(0), json!(0)], "the last script hears none: {heard:?}");
    let kept: Value = serde_json::from_slice(&std::fs::read(heard_count(&f, &thread)).unwrap()).unwrap();
    assert_eq!(kept, json!({"seconds": 720.0}));
}

/// Two connections of one conversation watching at once: each takes its
/// sound as it packs it, so a watch still drawing holds none of the count
/// (at 650 s heard, a 5 s watch drawing while a 60 s one finishes leaves
/// both their sound), and the count reads only what was handed over.
#[test]
fn two_sessions_watching_at_once_count_only_what_they_hand_over() {
    let f = Fixture::new(None);
    let thread = f.root.join("thread");
    grant(&f, &thread, "project");
    let path = heard_count(&f, &thread);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, json!({"seconds": 650.0}).to_string()).unwrap();
    let (drawing, other_done) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    *f.engine.drawing.lock().unwrap() = Some(Box::new({
        let (drawing, other_done) = (drawing.clone(), other_done.clone());
        move || {
            if !drawing.swap(true, Ordering::AcqRel) {
                let began = Instant::now();
                while !other_done.load(Ordering::Acquire) && began.elapsed() < Duration::from_secs(30) {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }));
    let (mut first, mut second) = (run_session(&f), run_session(&f));
    let short = std::thread::spawn(move || {
        let reply = ok(first.call("run_script", json!({"script": "return (await pm.watch(\"talk\" as MediaId, { end: 5 })).audio?.seconds ?? 0;"})));
        reply["value"].clone()
    });
    while !drawing.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let during = heard_seconds(&f, &thread);
    let reply = ok(second.call(
        "run_script",
        json!({"script": "return (await pm.watch(\"talk\" as MediaId, { start: 10, end: 70, fps: 0.1 })).audio?.seconds ?? 0;"}),
    ));
    other_done.store(true, Ordering::Release);
    let short = short.join().unwrap();
    assert_eq!((&reply["value"], &short), (&json!(60), &json!(5)), "{reply}");
    assert_eq!(during, 650., "a watch still drawing holds none of the count");
    assert_eq!(heard_seconds(&f, &thread), 715.);
}

/// The count is the host's own: the agent's workspace is never read or
/// written for it, a link where the host keeps it is neither followed nor
/// written through (the count replaces it), and a file too big to be a
/// count reads as none.
#[test]
fn the_sound_a_conversation_heard_is_the_hosts_count() {
    let f = Fixture::new(None);
    let thread = f.root.join("thread");
    grant(&f, &thread, "project");
    let outside = f.root.join("outside.json");
    std::fs::write(&outside, r#"{"seconds": 720}"#).unwrap();
    std::fs::create_dir_all(thread.join("artifacts")).unwrap();
    std::os::unix::fs::symlink(&outside, thread.join("artifacts/heard.json")).unwrap();
    let kept = heard_count(&f, &thread);
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&outside, &kept).unwrap();
    let mut s = run_session(&f);
    let reply = ok(s.call("run_script", json!({"script": "return (await pm.watch(\"talk\" as MediaId, { end: 30, fps: 0.1 })).audio?.seconds;"})));
    assert_eq!(reply["value"], 30, "the link isn't read: {reply}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), r#"{"seconds": 720}"#, "nor written through");
    assert!(std::fs::symlink_metadata(thread.join("artifacts/heard.json")).unwrap().file_type().is_symlink());
    assert!(std::fs::symlink_metadata(&kept).unwrap().file_type().is_file(), "the count replaced the link");
    assert_eq!(serde_json::from_slice::<Value>(&std::fs::read(&kept).unwrap()).unwrap(), json!({"seconds": 30.0}));

    // Another thread whose kept count is a 2 KB file: read as none.
    let other = f.root.join("other-thread");
    let big = heard_count(&f, &other);
    std::fs::write(&big, format!("{{\"seconds\": 720, \"pad\": \"{}\"}}", "x".repeat(2048))).unwrap();
    grant(&f, &other, "project");
    let mut s = run_session(&f);
    let reply = ok(s.call("run_script", json!({"script": "return (await pm.watch(\"talk\" as MediaId, { end: 30, fps: 0.1 })).audio?.seconds;"})));
    assert_eq!(reply["value"], 30, "{reply}");
}

/// The clip and media objects pm hands out are watched as themselves: a
/// clip from pm.layers.list() as the clip (not its media), media from
/// pm.media.list() as the project's media (never its file by path).
#[test]
fn a_watch_takes_the_objects_pm_hands_out() {
    let f = Fixture::new(None);
    let (_, reply) = f.run(
        CODEX,
        "const clip = (await pm.layers.list()).find((l) => l.id === \"clip\")!;\n\
         const media = (await pm.media.list()).find((m) => m.id === \"a\")!;\n\
         const a = await pm.watch(clip, { end: 3, sound: false });\n\
         const b = await pm.watch(media, { end: 1, sound: false });\n\
         return [a.of, b.of, typeof clip.asset, media.path];",
    );
    assert_eq!(
        reply["value"],
        json!([{"kind":"clip","id":"clip","name":"IMG_6476.MOV"}, {"kind":"media","id":"a","name":"IMG_6476.MOV"}, "string", "/synthetic/IMG_6476.MOV"])
    );
}

/// A run with Composition-only access reads the project's media and no
/// files: pm.watch, and every media read, refuse a file by path.
#[test]
fn composition_only_reads_no_file_by_path() {
    let f = Fixture::new(None);
    let thread = f.root.join("thread");
    grant(&f, &thread, "editor");
    let file = f.root.join("secret.mov");
    std::fs::write(&file, b"not for this run").unwrap();
    let mut s = run_session(&f);
    for script in [
        format!("return await pm.watch({{ path: {:?} }});", file.display().to_string()),
        format!("return await pm.look.source({{ path: {:?} }}, [0]);", file.display().to_string()),
    ] {
        let out = s.call("run_script", json!({ "script": script }));
        let reply: Value = serde_json::from_str(out["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(reply["ok"], false, "{script}: {reply}");
        assert!(reply["error"].as_str().unwrap().contains("Composition-only access, which reads no files"), "{script}: {reply}");
    }
    let probed = s.call("probe_media", json!({ "path": file }));
    assert_eq!(probed["isError"], true, "{probed}");
    assert!(f.engine.heard.lock().unwrap().is_empty() && f.engine.sheets.lock().unwrap().is_empty(), "nothing was read");
    // The project's own media still is.
    let reply = ok(s.call("run_script", json!({"script": "return (await pm.watch(\"a\" as MediaId, { end: 2 })).heard;"})));
    assert_eq!(reply["value"], "sound", "{reply}");
}

/// A watch stops with its script: the script's time running out stops
/// the mix it waits on, and the script fails saying so. It draws few
/// frames, so it reaches its sound within the script's time however fast
/// frames are drawn (an unoptimized build spent over 2 s on the clip's).
#[test]
fn a_watch_stops_with_its_script() {
    let f = Fixture::new(None);
    f.engine.slow.store(true, Ordering::Relaxed);
    let mut s = f.session(Some(CODEX));
    let began = Instant::now();
    let out = s.call("run_script", json!({"script": "return await pm.watch(\"clip\" as LayerId, { fps: 0.1 });", "timeoutSeconds": 2}));
    let reply: Value = serde_json::from_str(out["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(reply["ok"], false, "{reply}");
    let stopped = f.engine.stopped_after.lock().unwrap().expect("the mix was asked");
    assert!(stopped < Duration::from_secs(6), "stopped after {stopped:?}");
    assert!(began.elapsed() < Duration::from_secs(10), "{:?}", began.elapsed());
}

/// A watch stops with its script while the engine draws: the script's time
/// running out reaches the composition's renders and a file's decodes, one
/// frame to an image or four to a sheet, not only the gaps between them.
#[test]
fn a_watch_stops_with_its_script_while_it_draws() {
    let f = Fixture::new(None);
    f.engine.stalled.store(true, Ordering::Relaxed);
    for (client, of) in [(CODEX, "\"composition\""), (CODEX, "\"talk\" as MediaId"), (CLAUDE, "\"composition\""), (CLAUDE, "\"talk\" as MediaId")] {
        let mut s = f.session(Some(client));
        let began = Instant::now();
        let script = format!("return await pm.watch({of}, {{ end: 10 }});");
        let out = s.call("run_script", json!({"script": script, "timeoutSeconds": 2}));
        let reply: Value = serde_json::from_str(out["content"][0]["text"].as_str().unwrap()).unwrap();
        // Cut off, the script fails, or, when it returns before its runtime
        // is stopped, hands back what the watch drew, marked partial.
        assert!(reply["ok"] == false || reply["value"]["partial"] == true, "{of}: {reply}");
        let stalls = std::mem::take(&mut *f.engine.stalls.lock().unwrap());
        assert_eq!(stalls.len(), 1, "{of} ({}): {stalls:?}", client.0);
        assert!(stalls[0] < Duration::from_secs(6), "{of} ({}): the draw was stopped after {:?}", client.0, stalls[0]);
        assert!(began.elapsed() < Duration::from_secs(10), "{of} ({}): {:?}", client.0, began.elapsed());
    }
}

/// A watch cut off by its script's time hands back what it drew by then,
/// marked partial: the frames of the batches it finished and those the
/// engine finished of the one it was drawing, and no sound.
#[test]
fn a_watch_cut_off_hands_back_what_it_drew() {
    let f = Fixture::new(None);
    f.engine.stalled.store(true, Ordering::Relaxed);
    f.engine.stall_after.store(1, Ordering::Relaxed);
    let mut s = f.session(Some(CODEX));
    let began = Instant::now();
    let out = s.call("run_script", json!({"script": "return await pm.watch(\"composition\", { start: 0, end: 12 });", "timeoutSeconds": 2}));
    assert!(began.elapsed() < Duration::from_secs(10), "{:?}", began.elapsed());
    let content = out["content"].as_array().unwrap();
    assert_eq!(of_type(content, "image").len(), 16 + 8, "the first batch, and half the second");
    assert!(of_type(content, "audio").is_empty());
    let digest = content.iter().filter_map(|c| c["text"].as_str()).find(|t| t.starts_with("Watched Main")).expect("the watch's digest");
    assert!(digest.contains("12 of 36 frames: the script was stopped or ran out of time while it watched"), "{digest}");
    assert!(digest.contains("before it finished, so it hands back no sound"), "{digest}");
}

/// A short span is never called speechless (no 1.6 s window of the voice
/// check fits it): what was said in it is read.
#[test]
fn a_short_span_still_says_what_was_said() {
    let f = Fixture::new(None);
    let (_, reply) = f.run(CLAUDE, "return await pm.watch(\"a\" as MediaId, { start: 0.4, end: 1.5 });");
    let w = &reply["value"];
    assert_eq!(w["heard"], "transcript", "{w}");
    assert_eq!(w["transcript"][0]["text"], "Can I borrow it?", "{w}");
}

/// A review of the joins asked, with transcription failing: what it finds
/// at those joins counts (a flash frame there is still blocking), and the
/// joins it couldn't hear are said.
#[test]
fn a_scoped_review_keeps_a_blocker_at_a_join_it_could_not_hear() {
    let refused = Error {
        code: "invalid_request".into(),
        message: "Powermove Cloud answered but couldn’t transcribe right now (transcription unavailable). The problem is on Powermove’s side, not your connection.".into(),
        backing: None,
    };
    let f = Fixture::new(Some(refused));
    let mut s = f.session(None);
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"add_layer","id":"flash","layerType":"video","name":"talk.mov","from":11.03,"duration":0.05,
         "content":{"asset":"talk","trim":30,"speed":1,"embeddedAudio":true}}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    let (_, reply) = f.run(CLAUDE, "return await pm.review({ joins: [11.03] });");
    let r = &reply["value"];
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["blocking"].as_u64().unwrap() >= 1, "{r}");
    assert!(r["verdict"].as_str().unwrap().contains("in the 1 join asked"), "{r}");
    assert!(r["verdict"].as_str().unwrap().ends_with("; cuts inside words not checked (transcription failed)"), "{r}");
    assert!(r["findings"].as_array().unwrap().iter().any(|f| f["kind"] == "flash-frame"), "{r}");
    assert!(r.get("outside").is_none_or(|o| o.as_array().unwrap().iter().all(|f| f["kind"] != "flash-frame")), "{r}");
}

/// A review reads each file's words once: a transcription that fails is
/// not asked again for the wording checks, and a failure that isn't
/// transcription's (the joins unheard) is said as what it is.
#[test]
fn a_review_asks_each_transcription_once_and_names_what_failed() {
    let refused = Error {
        code: "invalid_request".into(),
        message: "Powermove Cloud answered but couldn’t transcribe right now (transcription unavailable). The problem is on Powermove’s side, not your connection.".into(),
        backing: None,
    };
    let f = Fixture::new(Some(refused));
    let (_, reply) = f.run(CLAUDE, "return await pm.review({ frames: false, loudness: false });");
    assert!(reply["value"]["unchecked"].is_array(), "{reply}");
    let asked = f.speech.asked.lock().unwrap();
    let mut seen: Vec<String> = vec![];
    for a in asked.iter() {
        let key = format!("{}|{}|{}", a["assetId"], a["perceive"], a["compositionId"]);
        assert!(!seen.contains(&key), "asked twice: {key} in {asked:?}");
        seen.push(key);
    }
    drop(asked);

    // Words read, the joins unheard: said as the joins, not as transcription.
    let f = Fixture::new(None);
    *f.speech.refuse_perceive.lock().unwrap() = Some(("joins", Error::invalid("The mix couldn't be decoded.")));
    let (_, reply) = f.run(CLAUDE, "return await pm.review({ frames: false, loudness: false });");
    let r = &reply["value"];
    assert!(r["verdict"].as_str().unwrap().ends_with("; the joins not heard"), "{r}");
    assert_eq!(r["unchecked"], json!(["The joins: they couldn't be heard (The mix couldn't be decoded). Watch them instead (pm.watch), or review again."]), "{r}");
}

/// Claude reads a script's images together: a watch hands back at most 8
/// sheets (Aero opens 8 at once), and the script's sheets and pm.show's
/// images at most 16 in all; what is left out is said.
#[test]
fn a_scripts_sheets_and_shown_images_share_its_sixteen() {
    let f = Fixture::new(None);
    let (content, reply) = f.run(
        CLAUDE,
        "const a = await pm.watch(\"talk\" as MediaId, { end: 60, fps: 0.5 });\n\
         const frames = await pm.look.frames([1, 2, 3, 4, 5, 6, 7, 8, 9, 10], { width: 320 });\n\
         const shown = pm.show(...frames);\n\
         const b = await pm.watch(\"talk\" as MediaId, { start: 60, end: 70 });\n\
         return { a: a.frames, shown, b: b.frames, left: b.left ?? [] };",
    );
    let v = &reply["value"];
    assert_eq!(v["a"], 30, "{v}");
    assert_eq!((&v["shown"]["shown"], &v["shown"]["dropped"]), (&json!(8), &json!(2)), "{v}");
    assert!(v["shown"]["warning"].as_str().unwrap().contains("(its watches handed back 8)"), "{v}");
    assert_eq!(v["b"], 0, "{v}");
    assert!(v["left"].as_array().unwrap().iter().any(|l| l.as_str().unwrap().contains("this script's result holds no more images")), "{v}");
    assert_eq!(of_type(&content, "image").len(), 16);
    assert!(f.engine.sheets.lock().unwrap().iter().all(|(cells, _)| *cells <= 4));
}

/// Media that plays only some of its audio tracks isn't read by its
/// transcript (the file's main track, maybe one it doesn't play): what was
/// said is declined and says why; media with every track off has no sound.
#[test]
fn a_watch_reads_no_transcript_of_tracks_it_does_not_play() {
    let f = Fixture::new(None);
    {
        let mut host = f.host.lock().unwrap();
        let entry = |index: u32, on: bool| json!({"index":index,"channels":1,"sampleRate":48000,"on":on});
        let asset = |id: &str, streams: Value| {
            let record = json!({"id":id,"name":format!("{id}.mov"),"kind":"video","dur":300,"w":1920,"h":1080,"persisted":true,
                "sourcePath":format!("/synthetic/{id}.mov"),"fingerprint":pm_kernel::new_id("print"),"audioStreams":streams});
            MediaCommand::AddAsset { asset_id: id.into(), asset: pm_model::json::parse(&record.to_string()).unwrap() }.into()
        };
        let r = host.revision(&f.project).unwrap();
        host.apply_commands(
            &f.project,
            vec![asset("second", json!([entry(1, false), entry(2, true)])), asset("muted", json!([entry(1, false)]))],
            "Tracks",
            Origin::Mcp,
            r,
            1,
        )
        .unwrap();
    }
    let (_, reply) = f.run(CLAUDE, "return [await pm.watch(\"second\" as MediaId, { end: 10 }), await pm.watch(\"muted\" as MediaId, { end: 10 })];");
    let w = reply["value"].as_array().unwrap();
    assert_eq!(w[0]["heard"], "nothing", "{}", w[0]);
    assert!(w[0]["why"].as_str().unwrap().contains("it plays only some of its audio tracks"), "{}", w[0]);
    assert_eq!(w[1]["why"], "its audio tracks are all off", "{}", w[1]);
    assert!(f.speech.asked.lock().unwrap().is_empty(), "no transcript was read");
}

/// The run ends (Stop, or its grant taken back) while a watch waits for
/// what was said: the watch ends then, failing its script, and asks for no
/// transcription after it.
#[test]
fn a_watch_ends_when_its_run_stops_while_it_waits_for_words() {
    /// Waits as long as it is asked to, a transcript always still being
    /// made; the run ends at its first call.
    struct Slow {
        ended: Arc<AtomicBool>,
        ended_at: Mutex<Option<Instant>>,
        asked: Mutex<Vec<Value>>,
    }
    impl Speech for Slow {
        fn transcribe(&self, _: &FrozenProject, args: &Value) -> Result<Value> {
            self.asked.lock().unwrap().push(args.clone());
            self.ended.store(true, Ordering::Release);
            self.ended_at.lock().unwrap().get_or_insert_with(Instant::now);
            std::thread::sleep(Duration::from_millis(args["_waitMs"].as_u64().unwrap_or(0).min(30_000)));
            Ok(json!({"status":"transcribing","progress":0.1}))
        }
        fn captions(&self, _: &FrozenProject, _: &Value, _: u32) -> Result<Value> {
            unreachable!()
        }
    }
    let f = Fixture::new(None);
    grant(&f, &f.root.join("thread"), "project");
    let ended = Arc::new(AtomicBool::new(false));
    let speech = Arc::new(Slow { ended: ended.clone(), ended_at: Mutex::default(), asked: Mutex::default() });
    {
        let mut host = f.host.lock().unwrap();
        host.speech = Some(speech.clone());
        let grants = host.agent_grants.clone().unwrap();
        host.agent_grants = Some(Arc::new(move |token: &str| if ended.load(Ordering::Acquire) { None } else { grants(token) }));
    }
    let mut s = McpSession::new(f.host.clone());
    s.set_agent_run("synthetic-grant");
    s.set_client(CLAUDE.0, CLAUDE.1);
    ok(s.call("start_session", json!({"prompt":"Synthetic watch"})));
    let out = s.call("run_script", json!({"script": "return await pm.watch(\"talk\" as MediaId, { end: 10 });"}));
    // Timed from the run's end: compiling and starting the script is not the
    // watch's wait.
    let waited = speech.ended_at.lock().unwrap().expect("the watch asked for words").elapsed();
    let reply: Value = serde_json::from_str(out["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(reply["ok"], false, "{reply}");
    let asked = speech.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 1, "nothing is asked after the run ended: {asked:?}");
    assert!(waited < Duration::from_secs(5), "{waited:?}");
}

/// What the count of a thread's conversation says it heard (seconds).
fn heard_seconds(f: &Fixture, thread: &std::path::Path) -> f64 {
    std::fs::read(heard_count(f, thread)).ok().and_then(|kept| serde_json::from_slice::<Value>(&kept).ok()).and_then(|kept| kept["seconds"].as_f64()).unwrap_or(0.)
}

/// A run whose grant (and its workspace) is taken back once `ended`
/// says so, as when the person presses Stop or the run ends.
fn ending_run(f: &Fixture, thread: &std::path::Path, ended: &Arc<AtomicBool>) -> McpSession {
    grant(f, thread, "project");
    {
        let mut host = f.host.lock().unwrap();
        let (grants, workspace) = (host.agent_grants.clone().unwrap(), host.agent_workspace.clone().unwrap());
        let (a, b) = (ended.clone(), ended.clone());
        host.agent_grants = Some(Arc::new(move |token: &str| if a.load(Ordering::Acquire) { None } else { grants(token) }));
        host.agent_workspace = Some(Arc::new(move |token: &str| if b.load(Ordering::Acquire) { None } else { workspace(token) }));
    }
    run_session(f)
}

/// The run ends while a watch that hears waits for what was said: the
/// watch fails, and the 120 s of sound it took from its conversation's
/// count go back to that count, though the run's workspace is gone by
/// then.
#[test]
fn a_watch_stopped_mid_way_gives_back_the_sound_it_took() {
    struct Ending(Arc<AtomicBool>);
    impl Speech for Ending {
        fn transcribe(&self, _: &FrozenProject, _: &Value) -> Result<Value> {
            self.0.store(true, Ordering::Release);
            Ok(json!({"status":"transcribing","progress":0.1}))
        }
        fn captions(&self, _: &FrozenProject, _: &Value, _: u32) -> Result<Value> {
            unreachable!()
        }
    }
    let f = Fixture::new(None);
    let thread = f.root.join("thread");
    let ended = Arc::new(AtomicBool::new(false));
    let mut s = ending_run(&f, &thread, &ended);
    f.host.lock().unwrap().speech = Some(Arc::new(Ending(ended.clone())));
    let out = s.call("run_script", json!({"script": "return await pm.watch(\"talk\" as MediaId, { end: 10 });"}));
    let reply: Value = serde_json::from_str(out["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(reply["ok"], false, "{reply}");
    assert!(ended.load(Ordering::Acquire), "the run ended mid-watch");
    assert_eq!(heard_seconds(&f, &thread), 0.);
}

/// A watch of pictures only (sound: false) takes none of its
/// conversation's sound, even for a while: at 700 s heard, its count
/// stays 700 while it draws.
#[test]
fn a_picture_only_watch_takes_no_sound() {
    let f = Fixture::new(None);
    let thread = f.root.join("thread");
    grant(&f, &thread, "project");
    let path = heard_count(&f, &thread);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, json!({"seconds": 700.0}).to_string()).unwrap();
    let during = Arc::new(Mutex::new(vec![]));
    *f.engine.drawing.lock().unwrap() = Some(Box::new({
        let (during, path) = (during.clone(), path.clone());
        move || during.lock().unwrap().push(std::fs::read_to_string(&path).unwrap())
    }));
    let mut s = run_session(&f);
    let reply = ok(s.call("run_script", json!({"script": "return (await pm.watch(\"talk\" as MediaId, { end: 10, sound: false })).heard;"})));
    assert_eq!(reply["value"], "nothing", "{reply}");
    let during = during.lock().unwrap();
    assert!(!during.is_empty() && during.iter().all(|kept| kept.contains("700")), "{during:?}");
    assert_eq!(heard_seconds(&f, &thread), 700.);
}

/// A watch that fails unexpectedly (its mixer panics) gives back the
/// sound it took: the script fails, and its conversation's count is as it
/// was.
#[test]
fn a_watch_that_fails_unexpectedly_gives_back_its_sound() {
    let f = Fixture::new(None);
    let thread = f.root.join("thread");
    grant(&f, &thread, "project");
    f.engine.broken.store(true, Ordering::Relaxed);
    let mut s = run_session(&f);
    let out = s.call("run_script", json!({"script": "return await pm.watch(\"talk\" as MediaId, { end: 10 });"}));
    let reply: Value = serde_json::from_str(out["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(reply["ok"], false, "{reply}");
    assert_eq!(heard_seconds(&f, &thread), 0.);
}

/// Media that Interpret Footage conforms from 60 fps to 30 plays twice as
/// long as its file: 12–14.01 s of a 10 s file is watched in the seconds it
/// plays, its last frame one of its frames (a thirtieth of a second) before
/// the end.
#[test]
fn conformed_media_is_watched_in_the_seconds_it_plays() {
    let f = Fixture::new(None);
    {
        let mut host = f.host.lock().unwrap();
        let record = json!({"id":"slow","name":"slow.mov","kind":"video","dur":20,"w":1920,"h":1080,"persisted":true,
            "sourcePath":"/synthetic/slow.mov","interpret":{"frameRate":30}});
        let added = MediaCommand::AddAsset { asset_id: "slow".into(), asset: pm_model::json::parse(&record.to_string()).unwrap() };
        let r = host.revision(&f.project).unwrap();
        host.apply_commands(&f.project, vec![added.into()], "Conformed footage", Origin::Mcp, r, 1).unwrap();
    }
    let script = "const w = await pm.watch(\"slow\" as MediaId, { start: 12, end: 14.01, fps: 4, sound: false }); return [w.span, w.times.at(-1)];";
    let (_, reply) = f.run(CLAUDE, script);
    let value = &reply["value"];
    assert_eq!((value[0]["start"].as_f64(), value[0]["end"].as_f64(), value[1].as_f64()), (Some(12.), Some(14.01), Some(13.976)), "{reply}");
}

/// A watch reads what a kept transcript of the whole file says in its span
/// (pm.media.words reads the whole file) rather than asking for the span
/// again, so a model that hears and doesn't wait for words still gets them.
#[test]
fn a_watch_reads_a_kept_transcript_of_the_whole_file() {
    let f = Fixture::new(None);
    let script = "await pm.media.words({ asset: \"talk\" as MediaId }, { dialogue: false }); return await pm.watch(\"talk\" as MediaId, { end: 10 });";
    let (_, reply) = f.run(CODEX, script);
    assert_eq!(reply["value"]["transcript"][0]["text"], "Can I borrow it?", "{reply}");
    let asked = f.speech.asked.lock().unwrap();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].get("start").is_none(), "{asked:?}");
}
