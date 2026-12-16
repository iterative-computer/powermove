//! pm.watch through run_script: a span's frames in time order with the
//! script's result, and its sound: the sound itself (one WAV) for a model
//! that hears, what was said and where it sounds for one that doesn't;
//! within a watch's, a script's and a conversation's caps, and never
//! failing on transcription. pm.review goes on when transcription fails.
//! Synthetic fixtures only: no provider, window or user's profile.
use base64::Engine as _;
use pm_kernel::{MediaCommand, Origin};
use pm_mcp::media_tools::{FrameRequest, MediaSource, Probe, SheetRequest, Sound, SoundRequest};
use pm_mcp::services::{FrozenProject, Image, MediaRequest, Speech};
use pm_mcp::{Automation, CaptureRequest, EngineHook, Error, McpSession, Result};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

const CODEX: (&str, &str) = ("codex-mcp-client", "0.169.0");
const OLD_CODEX: (&str, &str) = ("codex-mcp-client", "0.168.0");
const CLAUDE: (&str, &str) = ("claude-code", "2.1.0");

/// The engine's eyes and ears on the footage: IMG_6476.MOV (9.03 s of
/// upright phone video with sound) and a 300 s talk (landscape, with
/// sound). It draws every frame asked and hears every span asked, a tone
/// with speech 0.5–1.9 s in.
#[derive(Default)]
struct Footage {
    heard: Mutex<Vec<SoundRequest>>,
    rendered: Mutex<Vec<CaptureRequest>>,
    /// Each sheet's cells, and whether it was the composition's.
    sheets: Mutex<Vec<(usize, bool)>>,
}
fn png(width: u32, height: u32) -> String {
    let picture = image::RgbImage::from_fn(width, height, |x, y| image::Rgb([(x % 251) as u8, (y % 241) as u8, 96]));
    let mut out = std::io::Cursor::new(vec![]);
    picture.write_to(&mut out, image::ImageFormat::Png).unwrap();
    base64::engine::general_purpose::STANDARD.encode(out.into_inner())
}
fn media(id: &str) -> (f64, u32, u32, f64) {
    match id {
        "a" => (9.03, 1080, 1920, 30.),
        _ => (300., 1920, 1080, 25.),
    }
}
impl EngineHook for Footage {
    fn capture(&self, r: &CaptureRequest) -> Result<Value> {
        self.rendered.lock().unwrap().push(r.clone());
        let data = png(r.width, r.width * 9 / 16);
        Ok(json!({"images": r.times.iter().map(|_| format!("data:image/png;base64,{data}")).collect::<Vec<_>>()}))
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
        Ok(r.frames.iter().map(|_| Image { data: png(r.width, r.height), mime_type: "image/png".into() }).collect())
    }
    fn sheet(&self, r: &SheetRequest) -> Result<Image> {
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
        let n = ((r.end - r.start) * f64::from(r.rate)).round() as usize;
        Ok(Sound {
            samples: (0..n).map(|i| (i as f32 * 0.07).sin() * 0.25).collect(),
            rate: r.rate,
            speech: vec![[r.start + 0.5, r.start + 1.9]],
            music: vec![],
            silence: vec![],
            integrated_lufs: Some(-18.24),
            peak_db: Some(-12.04),
            notes: vec![],
        })
    }
}

/// The app's speech service: a transcript of every file (source seconds),
/// or the refusal it answers with.
struct Said {
    refusal: Option<Error>,
    asked: Mutex<Vec<Value>>,
}
impl Speech for Said {
    fn transcribe(&self, _: &FrozenProject, args: &Value) -> Result<Value> {
        self.asked.lock().unwrap().push(args.clone());
        if let Some(refusal) = &self.refusal {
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
        let speech = Arc::new(Said { refusal, asked: Mutex::default() });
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
            "sound past 240 s: one script's watches hand back at most 240 s of sound (its facts and transcript cover the whole span)"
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
    {
        let mut host = f.host.lock().unwrap();
        let (project, dir) = (f.project.clone(), thread.clone());
        host.agent_grants = Some(Arc::new(|token| (token == "synthetic-grant").then(|| ("synthetic-run".into(), "project".into()))));
        host.agent_projects = Some(Arc::new(move |token| (token == "synthetic-grant").then(|| project.clone())));
        host.agent_workspace = Some(Arc::new(move |token| (token == "synthetic-grant").then(|| dir.clone())));
    }
    let run = || {
        let mut s = McpSession::new(f.host.clone());
        s.set_agent_run("synthetic-grant");
        s.set_client(CODEX.0, CODEX.1);
        ok(s.call("start_session", json!({"prompt":"Synthetic watch"})));
        s
    };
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
    let kept: Value = serde_json::from_slice(&std::fs::read(thread.join("artifacts/heard.json")).unwrap()).unwrap();
    assert_eq!(kept, json!({"seconds": 720.0}));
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
    let rendered = f.engine.rendered.lock().unwrap();
    assert_eq!(rendered.len(), 1);
    assert_eq!((rendered[0].times.len(), rendered[0].width), (36, 768));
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
