//! Reels from talking footage through `run_script`: pm.timeline.tighten cuts
//! only real pauses with air kept beside the words, reports what it took,
//! punches in on jump cuts; pm.media.snapToSentences keeps ranges on whole
//! sentences; pm.review flags jump cuts and captions outside the vertical
//! safe zone.
use pm_kernel::{MediaCommand, Origin};
use pm_mcp::{Automation, McpSession};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

const FRAME: f64 = 1. / 30.;

struct Fixture {
    root: PathBuf,
    host: Arc<Mutex<Automation>>,
    id: String,
}
impl Fixture {
    /// A 1080×1920 composition 11.5 s long holding one clip of a 60 s
    /// talking video, from source 0.5 s (composition = source − 0.5).
    fn new() -> Self {
        let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-reels"));
        let mut host = Automation::new(root.clone(), root.join("exports")).unwrap();
        let id: String = host
            .create_project(
                &json!({"name":"Synthetic reel","width":1080,"height":1920,"duration":11.5}),
            )
            .unwrap()["projectId"]
            .as_str()
            .unwrap()
            .into();
        let r = host.revision(&id).unwrap();
        host.apply_commands(
            &id,
            vec![MediaCommand::AddAsset{asset_id:"a".into(),asset:pm_model::json::parse(r#"{"id":"a","name":"Synthetic talk","kind":"video","dur":60,"w":1080,"h":1920,"persisted":true,"sourcePath":"/synthetic/talk.mp4"}"#).unwrap()}.into()],
            "Synthetic fixture",
            Origin::Mcp,
            r,
            1,
        )
        .unwrap();
        let f = Self {
            root,
            host: Arc::new(Mutex::new(host)),
            id,
        };
        let mut s = f.session();
        ok(s.call("apply_commands", json!({"commands":[
            {"type":"add_layer","id":"clip","layerType":"video","name":"Talk","from":0,"duration":11.5,
             "content":{"asset":"a","trim":0.5,"speed":1,"embeddedAudio":false}}]})));
        ok(s.call("finish_session", json!({"commit":true})));
        f
    }
    fn session(&self) -> McpSession {
        let mut s = McpSession::new(self.host.clone());
        ok(s.call("start_session", json!({"prompt":"Synthetic reel"})));
        s
    }
    /// Runs a script with `words` (the transcript, source seconds) in scope.
    fn script(&self, words: &Value, body: &str) -> Value {
        let mut s = self.session();
        let out = ok(s.call(
            "run_script",
            json!({"script": format!("const words: Word[] = {words};\n{body}")}),
        ));
        assert_eq!(out["ok"], true, "{out}");
        ok(s.call("finish_session", json!({"commit":true})));
        out["value"].clone()
    }
    fn layers(&self) -> Vec<Value> {
        self.host.lock().unwrap().read_document(&self.id).unwrap()["layers"]
            .as_array()
            .unwrap()
            .clone()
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

/// Source-second words: four sentences with a 1.5 s and a 0.9 s pause
/// between them, delivery pauses of 0.3, 0.5 and 0.65 s, and 1.6 s of air
/// after the last word before the clip ends (source 12 s).
fn talk() -> Value {
    let w = [
        ("Do", 1.00, 1.20),
        ("you", 1.25, 1.40),
        ("know", 1.45, 1.70),
        ("who", 1.75, 1.95),
        ("I", 2.00, 2.10),
        ("am?", 2.15, 2.50),
        ("I", 4.00, 4.10),
        ("got", 4.15, 4.35),
        ("rich", 4.40, 4.70),
        ("asking", 5.00, 5.40),
        ("people.", 5.45, 5.90),
        ("It", 6.40, 6.55),
        ("is", 6.60, 6.75),
        ("simple.", 6.80, 7.30),
        ("Work", 8.20, 8.50),
        ("hard,", 8.55, 8.90),
        ("stay", 9.55, 9.80),
        ("humble.", 9.85, 10.40),
    ];
    json!(
        w.iter()
            .map(|(t, s, e)| json!({"text":t,"start":s,"end":e}))
            .collect::<Vec<_>>()
    )
}
/// The words in composition time (the clip plays source 0.5 s at 0).
fn spoken() -> Vec<(f64, f64)> {
    talk()
        .as_array()
        .unwrap()
        .iter()
        .map(|w| {
            (
                w["start"].as_f64().unwrap() - 0.5,
                w["end"].as_f64().unwrap() - 0.5,
            )
        })
        .collect()
}
fn spans(r: &Value) -> Vec<(f64, f64)> {
    r["ranges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| (x["start"].as_f64().unwrap(), x["end"].as_f64().unwrap()))
        .collect()
}
const TIGHTEN: &str =
    "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words } });";

/// Only pauses of 0.7 s or longer go (the 1.5 s, 0.9 s and the 1.6 s tail);
/// the 0.3, 0.5 and 0.65 s pauses are delivery and stay, and say so.
#[test]
fn only_pauses_over_the_minimum_are_cut() {
    let f = Fixture::new();
    let r = f.script(&talk(), TIGHTEN);
    assert_eq!(r["cuts"], 3, "{r}");
    let cut = spans(&r);
    for (a, b) in [(2.0, 3.5), (6.8, 7.7), (9.9, 11.5)] {
        assert!(
            cut.iter().any(|(x, y)| *x > a && *y <= b + 1e-6),
            "no cut in the pause {a}–{b}: {cut:?}"
        );
    }
    for (a, b) in [(4.2, 4.5), (5.4, 5.9), (8.4, 9.05)] {
        assert!(
            !cut.iter().any(|(x, y)| *x < b && *y > a),
            "a delivery pause {a}–{b} was cut: {cut:?}"
        );
    }
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.starts_with("Removed 3 pauses"), "{summary}");
    assert!(summary.contains("3 shorter pauses"), "{summary}");
    assert_eq!(r["littleDeadSpace"], false);
    // A larger minimum leaves the 0.9 s pause too.
    let f = Fixture::new();
    let r = f.script(
        &talk(),
        "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, minPause: 1.0 });",
    );
    assert_eq!(r["cuts"], 2, "{r}");
}

/// Every cut keeps 80–150 ms of air beside the words on both sides (the pad,
/// moved inward to whole frames), and the result names the words around it
/// and where it was in the source.
#[test]
fn cuts_keep_air_beside_the_words() {
    let f = Fixture::new();
    let r = f.script(&talk(), TIGHTEN);
    let words = spoken();
    for x in r["ranges"].as_array().unwrap() {
        let (a, b) = (x["start"].as_f64().unwrap(), x["end"].as_f64().unwrap());
        let before = words
            .iter()
            .filter(|w| w.1 <= a)
            .map(|w| w.1)
            .fold(f64::MIN, f64::max);
        let air = a - before;
        assert!((0.08..=0.15 + FRAME).contains(&air), "{air} before {x}");
        if let Some(next) = words
            .iter()
            .map(|w| w.0)
            .filter(|s| *s >= b)
            .reduce(f64::min)
        {
            let air = next - b;
            assert!((0.08..=0.15 + FRAME).contains(&air), "{air} after {x}");
        }
        let source = x["source"].as_array().unwrap();
        assert!(
            (source[0].as_f64().unwrap() - (a + 0.5)).abs() < 1e-3,
            "{x}"
        );
    }
    let first = &r["ranges"][0];
    assert_eq!(first["before"], "who I am?", "{first}");
    assert_eq!(first["after"], "I got rich", "{first}");
    let total: f64 = r["ranges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["seconds"].as_f64().unwrap())
        .sum();
    assert!((total - r["removed"].as_f64().unwrap()).abs() < 2e-3, "{r}");
}

/// No cut touches a word, even when word timings overlap (a drawn-out
/// "am?" under a short "yeah"): the pause runs from the latest end, and a
/// stray word inside a long pause leaves two short pauses uncut.
#[test]
fn nothing_is_cut_inside_a_word() {
    let mut words = talk();
    words[5]["end"] = json!(3.25);
    let list = words.as_array_mut().unwrap();
    list.push(json!({"text":"yeah","start":2.30,"end":2.50}));
    list.push(json!({"text":"uh","start":7.70,"end":7.80}));
    let f = Fixture::new();
    let r = f.script(&words, TIGHTEN);
    let spoken: Vec<(f64, f64)> = words
        .as_array()
        .unwrap()
        .iter()
        .map(|w| {
            (
                w["start"].as_f64().unwrap() - 0.5,
                w["end"].as_f64().unwrap() - 0.5,
            )
        })
        .collect();
    let cut = spans(&r);
    for (a, b) in &cut {
        for (w0, w1) in &spoken {
            assert!(b <= w0 || a >= w1, "cut {a}–{b} touches word {w0}–{w1}");
        }
    }
    // The pause after "am?" (3.25–4.00) is 0.75 s: cut with air; the 0.9 s
    // pause split by "uh" is not; the tail is.
    assert_eq!(r["cuts"], 2, "{r}");
    assert!((cut[0].0 - 2.9).abs() < 0.02, "{cut:?}");
}

/// Footage with little dead space gets little cut, and the result says so;
/// with no pause long enough nothing is cut at all.
#[test]
fn little_dead_space_is_reported_and_left_alone() {
    // 40 words of 0.3 s with 0.2 s between, one 0.8 s pause in the middle.
    let mut t = 0.6;
    let mut words = vec![];
    for i in 0..40 {
        words.push(json!({"text": format!("w{i}"), "start": t, "end": t + 0.3}));
        t += if i == 19 { 1.1 } else { 0.5 };
    }
    let words = json!(words);
    let f = Fixture::new();
    let r = f.script(&words, TIGHTEN);
    assert_eq!(r["littleDeadSpace"], true, "{r}");
    assert_eq!(r["cuts"], 1, "{r}");
    assert!(r["removed"].as_f64().unwrap() < 0.6, "{r}");
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("There was little dead space: removed 1 pause"),
        "{summary}"
    );

    let even: Vec<Value> = (0..20)
        .map(|i| json!({"text": format!("w{i}"), "start": 0.5 + i as f64 * 0.58, "end": 0.8 + i as f64 * 0.58}))
        .collect();
    let f = Fixture::new();
    let r = f.script(
        &json!(even),
        "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, punchIn: false });",
    );
    assert_eq!(r["cuts"], 0, "{r}");
    assert_eq!(r["clips"], json!(["clip"]));
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .starts_with("There was little dead space: no pause of 0.7 s"),
        "{r}"
    );
    // The clip is untouched.
    let clips: Vec<_> = f
        .layers()
        .into_iter()
        .filter(|l| l["type"] == "video")
        .collect();
    assert_eq!(clips.len(), 1);
}

/// A range moves onto whole sentences: it never starts or ends mid-sentence,
/// and keeps a little air clear of the neighbouring words.
#[test]
fn ranges_snap_to_sentence_boundaries() {
    let f = Fixture::new();
    let r = f.script(
        &talk(),
        "return [pm.media.snapToSentences([1.6, 6.0], words), pm.media.snapToSentences([4.3, 9.0], words), pm.media.sentences(words).map((s) => s.text)];",
    );
    assert_eq!(r[0]["start"], 0.88, "{r}");
    assert_eq!(r[0]["end"], 6.02, "{r}");
    assert_eq!(r[0]["sentences"], 2);
    assert_eq!(r[0]["last"], "I got rich asking people.");
    // Starts 0.3 s into a sentence: back to "I got rich…" (within the 1 s
    // slack), no further than halfway into the pause before it; ends on the
    // last sentence that ends inside the range, not one running past it.
    assert_eq!(r[1]["start"], 3.88, "{r}");
    assert_eq!(r[1]["end"], 7.42, "{r}");
    assert_eq!(r[1]["first"], "I got rich asking people.");
    assert_eq!(r[1]["last"], "It is simple.");
    assert_eq!(
        r[2],
        json!([
            "Do you know who I am?",
            "I got rich asking people.",
            "It is simple.",
            "Work hard, stay humble."
        ])
    );
    // Fast speech loses its full stops: a run-on over 12 s breaks at its
    // pauses of 0.7 s or more, shorter pauses stay inside.
    let mut run = vec![json!({"text":"Hello.","start":0.0,"end":0.4})];
    let mut t = 1.0;
    for i in 0..30 {
        run.push(json!({"text": format!("w{i}"), "start": t, "end": t + 0.3}));
        t += if i == 9 || i == 19 { 1.1 } else { 0.5 };
    }
    let f = Fixture::new();
    let r = f.script(
        &json!(run),
        "return pm.media.sentences(words).map((s) => s.words);",
    );
    assert_eq!(r, json!([1, 10, 10, 10]), "{r}");
}

/// The reel keeps one clip track: the pieces are the only video layers, on
/// the clip's track, in order and back to back, and the composition ends
/// where they do.
#[test]
fn the_pieces_stay_on_one_track_in_order() {
    let f = Fixture::new();
    let r = f.script(&talk(), TIGHTEN);
    let mut clips: Vec<_> = f
        .layers()
        .into_iter()
        .filter(|l| l["type"] == "video")
        .collect();
    clips.sort_by(|a, b| {
        a["from"]
            .as_f64()
            .unwrap()
            .total_cmp(&b["from"].as_f64().unwrap())
    });
    let ids: Vec<_> = clips.iter().map(|l| l["id"].clone()).collect();
    assert_eq!(json!(ids), r["clips"], "{r}");
    assert_eq!(clips.len(), 3);
    let track = &clips[0]["track"];
    let mut end = 0.;
    for l in &clips {
        assert_eq!(&l["track"], track, "{l}");
        let from = l["from"].as_f64().unwrap();
        assert!(
            (from - end).abs() < 1e-3,
            "gap or overlap at {from} (after {end})"
        );
        end = from + l["dur"].as_f64().unwrap();
    }
    assert!((end - r["duration"].as_f64().unwrap()).abs() < 1e-3, "{r}");
    assert!(
        (r["duration"].as_f64().unwrap() - (11.5 - r["removed"].as_f64().unwrap())).abs() < 5e-3,
        "{r}"
    );
    let shortest = r["shortest"].as_f64().unwrap();
    assert!(shortest > 1.0, "{r}");
}

/// Jump cuts get an alternating punch-in around the focus point (every
/// other piece at 112%), so review finds no jump; without the punch-in
/// review flags each jump. A shot change inside a cut is not a jump.
#[test]
fn jump_cuts_get_punch_ins_and_review_flags_the_rest() {
    let review = "const tight = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, OPTIONS });\n\
         const pieces = await Promise.all(tight.clips.map((id) => pm.layers.get(id)));\n\
         const r = await pm.review({ frames: false, transcript: false });\n\
         return { tight, framing: pieces.map((p) => ['scale.x', 'position.x', 'position.y'].map((k) => p.properties.find((x) => x.path === k)!.value)), jumps: r.findings.filter((f) => f.kind === 'jump-cut').map((f) => f.time) };";
    let f = Fixture::new();
    let r = f.script(&talk(), &review.replace("OPTIONS", ""));
    assert_eq!(r["tight"]["jumps"].as_array().unwrap().len(), 2, "{r}");
    let framing = r["framing"].as_array().unwrap();
    let (x, y) = (
        framing[0][1].as_f64().unwrap(),
        framing[0][2].as_f64().unwrap(),
    );
    assert_eq!(framing[0][0], 100, "{r}");
    assert_eq!(framing[1][0], 112, "{r}");
    assert_eq!(framing[2][0], 100, "{r}");
    // Scaled about (0.5, 0.4) of the frame: that point stays put.
    let (fx, fy) = (540., 768.);
    assert!((framing[1][1].as_f64().unwrap() - (fx + (x - fx) * 1.12)).abs() < 1e-2);
    assert!((framing[1][2].as_f64().unwrap() - (fy + (y - fy) * 1.12)).abs() < 1e-2);
    assert_eq!(r["tight"]["punchedIn"].as_array().unwrap().len(), 1);
    assert_eq!(r["jumps"], json!([]), "{r}");

    let f = Fixture::new();
    let r = f.script(&talk(), &review.replace("OPTIONS", "punchIn: false"));
    assert_eq!(r["jumps"].as_array().unwrap().len(), 2, "{r}");

    // A shot change at source 7.8 s falls in the second cut: that cut is a
    // real cut, so the third piece keeps the second's framing.
    let f = Fixture::new();
    let r = f.script(&talk(), &review.replace("OPTIONS", "shots: [7.8]"));
    assert_eq!(r["tight"]["jumps"][1]["jump"], false, "{r}");
    let framing = r["framing"].as_array().unwrap();
    assert_eq!(framing[1][0], 112, "{r}");
    assert_eq!(framing[2][0], 112, "{r}");
}

/// Captions at the bottom of a vertical frame sit under the platform's own
/// text and buttons: review says so; placed in the middle band they pass.
#[test]
fn review_keeps_vertical_captions_in_the_safe_zone() {
    let f = Fixture::new();
    let r = f.script(
        &json!([]),
        "const cap = await pm.captions.add([{ start: 0, end: 2, text: \"Do you know who I am?\" }]);\n\
         const before = (await pm.review({ frames: false, transcript: false })).findings.filter((f) => f.kind === 'caption-safe-zone').map((f) => f.message);\n\
         await pm.captions.style(cap, { placement: 'middle', offsetY: 190 });\n\
         const after = (await pm.review({ frames: false, transcript: false })).findings.filter((f) => f.kind === 'caption-safe-zone').map((f) => f.message);\n\
         return { before, after };",
    );
    assert_eq!(r["before"].as_array().unwrap().len(), 1, "{r}");
    assert!(
        r["before"][0].as_str().unwrap().contains("bottom 25%"),
        "{r}"
    );
    assert_eq!(r["after"], json!([]), "{r}");
}

/// False starts the agent picks go in the same cut as the pauses, their
/// words whole with air kept either side, and the report says which were
/// chosen.
#[test]
fn chosen_ranges_go_with_the_pauses_and_are_reported() {
    let f = Fixture::new();
    let r = f.script(
        &talk(),
        "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, remove: [[6.40, 7.30]], punchIn: false });",
    );
    let reasons: Vec<_> = r["ranges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["reason"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(reasons, ["pause", "asked", "pause"], "{r}");
    let asked = &r["ranges"][1];
    assert_eq!(asked["before"], "rich asking people.", "{r}");
    assert_eq!(asked["after"], "Work hard, stay", "{r}");
    // "It is simple." (5.9–6.8 in the composition) went whole; the words
    // around kept their air.
    let (a, b) = (
        asked["start"].as_f64().unwrap(),
        asked["end"].as_f64().unwrap(),
    );
    assert!(a > 5.4 + 0.08 && a < 5.9, "{asked}");
    assert!(b > 6.8 && b < 7.7 - 0.08, "{asked}");
    for (w0, w1) in spoken() {
        let gone = w0 >= 5.9 - 1e-6 && w1 <= 6.8 + 1e-6;
        assert_eq!(gone, a <= w0 && b >= w1, "word {w0}–{w1} vs cut {a}–{b}");
    }
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.contains("and 1 chosen range"), "{summary}");
}

/// The engine's audio measurement, as the app's worker reports it: the
/// voice stops at 1.5 s and starts again at 3.5 s, and pauses 0.6 s at 5.0 s
/// (source seconds).
struct Quiet;
impl pm_mcp::EngineHook for Quiet {
    fn capture(&self, _: &pm_mcp::CaptureRequest) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn resolve_media(
        &self,
        _: &pm_mcp::services::MediaRequest,
    ) -> pm_mcp::Result<pm_mcp::media_tools::MediaSource> {
        Ok(pm_mcp::media_tools::MediaSource {
            asset: json!({"id":"a","name":"Synthetic talk","kind":"video"}),
            duration: Some(60.),
            proxy: false,
            layer: None,
        })
    }
    fn probe(
        &self,
        _: &pm_mcp::services::MediaRequest,
        _: &pm_mcp::media_tools::MediaSource,
    ) -> pm_mcp::Result<pm_mcp::media_tools::Probe> {
        Ok(pm_mcp::media_tools::Probe {
            format: Some("mov/mp4".into()),
            duration: Some(60.),
            start: 0.,
            bitrate_kbps: None,
            video: vec![json!({"index":0,"codec":"h264","width":1080,"height":1920,"fps":30})],
            audio: vec![json!({"index":1,"codec":"aac","sampleRate":48000,"channels":2})],
            other_streams: 0,
        })
    }
    fn waveform(
        &self,
        r: &pm_mcp::media_tools::WaveformRequest,
    ) -> pm_mcp::Result<pm_mcp::media_tools::Waveform> {
        assert_eq!(r.threshold_db, -40.);
        Ok(pm_mcp::media_tools::Waveform {
            loudness: json!({}),
            silences: vec![[1.5, 3.5], [5.0, 5.6]],
            image: None,
        })
    }
}

/// Speech models stretch a word's end over the pause after it: the audio
/// shows where the voice stops, so the pause is still found and cut with
/// air kept beside the voice; with `audio: false` only word times count.
/// Without a measurement the summary says pauses came from word times alone.
#[test]
fn pauses_are_measured_where_the_audio_goes_quiet() {
    // "one" really ends at source 1.5 s; its time runs on past the silence to 3.6 s.
    // "three" is timed to end early and "four." to start late: 0.8 s apart by
    // word times, 0.6 s of measured silence.
    let words = json!([{"text":"one","start":0.7,"end":3.6},{"text":"two.","start":3.7,"end":4.3},
        {"text":"three","start":4.5,"end":4.95},{"text":"four.","start":5.75,"end":6.2}]);
    let tighten = |f: &Fixture, audio: &str| {
        f.script(
            &words,
            &format!("return await pm.timeline.tighten(pm.ids.layer(\"clip\"), {{ transcript: {{ words }}, punchIn: false{audio} }});"),
        )
    };
    let f = Fixture::new();
    let unmeasured = tighten(&f, "");
    assert!(
        unmeasured["summary"]
            .as_str()
            .unwrap()
            .contains("could not be measured"),
        "{unmeasured}"
    );
    let f = Fixture::new();
    f.host.lock().unwrap().engine = Some(Arc::new(Quiet));
    let off = tighten(&f, ", audio: false");
    let cut = spans(&off);
    // By word times alone: no pause after "one", and the 0.8 s word gap
    // (really 0.6 s of silence) is cut.
    assert!(cut.iter().all(|(a, _)| *a > 3.5), "{off}");
    assert!((4.5..4.65).contains(&cut[0].0), "{off}");
    let f = Fixture::new();
    f.host.lock().unwrap().engine = Some(Arc::new(Quiet));
    let on = tighten(&f, "");
    // Composition time = source − 0.5: the voice stops at 1.0 and resumes at
    // 3.0 ("two." is timed from 3.2); the 0.6 s pause stays; the tail goes.
    let cut = spans(&on);
    assert_eq!(cut.len(), 2, "{on}");
    assert!((1.08..=1.16).contains(&cut[0].0), "{on}");
    assert!((2.84..=2.9).contains(&cut[0].1), "{on}");
    assert!(cut[1].0 > 5.7, "{on}");
    assert!(
        !on["summary"]
            .as_str()
            .unwrap()
            .contains("could not be measured"),
        "{on}"
    );
    // A false start is given in the transcript's own word times ("two." from
    // 3.7 s, aligned to 3.5 s by the audio): it still goes, whole.
    let f = Fixture::new();
    f.host.lock().unwrap().engine = Some(Arc::new(Quiet));
    let dropped = tighten(&f, ", remove: [[3.7, 4.3]]");
    let asked: Vec<_> = dropped["ranges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["reason"] == "asked")
        .collect();
    assert_eq!(asked.len(), 1, "{dropped}");
    assert_eq!(asked[0]["after"], "three four.", "{dropped}");
    assert!(asked[0]["start"].as_f64().unwrap() <= 3.0, "{dropped}");
}
