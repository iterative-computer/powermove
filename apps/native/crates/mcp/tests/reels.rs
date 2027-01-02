//! Reels from talking footage through `run_script`: pm.timeline.tighten cuts
//! by transcript words, trims dead air to a leave, places every edge on
//! measured quiet (or hands it back for review), records each cut for review
//! and punches in on jump cuts; pm.media.snapToSentences keeps reel ranges on
//! whole sentences;
//! pm.review flags jump cuts and captions outside the vertical safe zone.
use pm_kernel::{MediaCommand, Origin};
use pm_mcp::{Automation, McpSession};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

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
        // Exporting the project packs the clip, so its file has to be there.
        let talk = root.join("talk.mp4");
        std::fs::write(&talk, b"synthetic talk").unwrap();
        host.apply_commands(
            &id,
            vec![MediaCommand::AddAsset{asset_id:"a".into(),asset:pm_model::json::parse(&json!({"id":"a","name":"Synthetic talk","kind":"video","dur":60,"w":1080,"h":1920,"persisted":true,"sourcePath":talk}).to_string()).unwrap()}.into()],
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
    /// The clip plays its own sound (a talking clip as imported).
    fn sounding(&self) {
        let mut s = self.session();
        ok(s.call("apply_commands", json!({"commands":[{"type":"set_content","target":"clip","patch":{"embeddedAudio":true}}]})));
        ok(s.call("finish_session", json!({"commit":true})));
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
/// The engine's audio as the app measures it: a 10 ms peak envelope (dBFS)
/// built from voiced spans, over a digital-silence floor.
struct Heard {
    voice: Vec<(f64, f64, f32)>,
}
impl Heard {
    fn level(&self, t: f64) -> f32 {
        self.voice
            .iter()
            .find(|(a, b, _)| t >= a - 1e-9 && t < b - 1e-9)
            .map_or(-90., |v| v.2)
    }
}
impl pm_mcp::EngineHook for Heard {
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
    fn mix_loudness(
        &self,
        _: &pm_mcp::media_tools::MixLoudnessRequest,
    ) -> pm_mcp::Result<pm_mcp::media_tools::MixLoudness> {
        Ok(pm_mcp::media_tools::MixLoudness {
            integrated_lufs: Some(-16.),
            loudness_range_lu: Some(5.),
            true_peak_db: Some(-3.),
            sample_peak_db: Some(-3.),
            clipping: false,
            peak_p95_db: Some(-9.),
            noise_floor_lufs: None,
            sibilance_db: None,
            master_gain: 1.,
            errors: vec![],
                spans: serde_json::Value::Null,
        })
    }
    fn waveform(
        &self,
        r: &pm_mcp::media_tools::WaveformRequest,
    ) -> pm_mcp::Result<pm_mcp::media_tools::Waveform> {
        let slots = ((r.end - r.start) * 100.).round() as usize;
        let at = |i: usize| r.start + i as f64 / 100.;
        let mut silences = vec![];
        let mut from = None;
        for i in 0..=slots {
            let quiet = i < slots && f64::from(self.level(at(i))) < r.threshold_db;
            match (from, quiet) {
                (None, true) => from = Some(at(i)),
                (Some(a), false) => {
                    if at(i) - a >= r.min_silence {
                        silences.push([a, at(i)]);
                    }
                    from = None;
                }
                _ => {}
            }
        }
        // Loudness per asked span: the energy mean of the voiced levels
        // (a stand-in for the engine's gated LUFS).
        let mean = |ranges: &[(f64, f64)]| -> Option<f64> {
            let e: Vec<f64> = ranges
                .iter()
                .flat_map(|(a, b)| (0..((b - a) * 100.).round() as usize).map(move |i| a + i as f64 / 100.))
                .map(|t| f64::from(self.level(t)))
                .filter(|l| *l > -70.)
                .map(|l| 10f64.powf(l / 10.))
                .collect();
            (!e.is_empty()).then(|| 10. * (e.iter().sum::<f64>() / e.len() as f64).log10())
        };
        let loudness = if r.spans.is_empty() {
            json!({})
        } else {
            let mut groups: Vec<(String, Vec<(f64, f64)>)> = vec![];
            for (a, b, g) in &r.spans {
                if let Some(g) = g {
                    match groups.iter_mut().find(|x| &x.0 == g) {
                        Some(x) => x.1.push((*a, *b)),
                        None => groups.push((g.clone(), vec![(*a, *b)])),
                    }
                }
            }
            json!({"spans": r.spans.iter().map(|(a, b, g)| json!({"start": a, "end": b, "group": g, "integratedLufs": mean(&[(*a, *b)])})).collect::<Vec<_>>(),
                "groups": groups.iter().map(|(g, x)| json!({"group": g, "integratedLufs": mean(x)})).collect::<Vec<_>>()})
        };
        Ok(pm_mcp::media_tools::Waveform {
            loudness,
            silences,
            image: None,
            levels: r
                .levels
                .then(|| (0..slots).map(|i| self.level(at(i))).collect()),
        })
    }
}

/// Source-second words of a rough take, and what the microphone heard. The
/// clip plays from source 0.5 s, so composition = source − 0.5.
/// - "talk." is timed to 3.70 s, but the voice stops at 2.30 s: 1.6 s of
///   dead air between sentences.
/// - "is" is timed to 4.25 s, but its sound runs to 4.33 s; "um" starts
///   0.03 s later.
/// - "um" (6) is a filler; 1.2 s of dead air follows "really" inside the
///   sentence; 0.8 s after "simple" is the speaker's rhythm.
/// - "that that" (10, 11) is said in one breath: -50 dBFS dips, no quiet.
/// - between "today" and "we" the sound never drops (-35 dBFS).
/// - 2.9 s of dead air after "changes." to the end of the clip.
fn rough() -> (Value, Heard) {
    let w = [
        ("So", 1.00, 1.20),
        ("today", 1.25, 1.60),
        ("we", 1.65, 1.80),
        ("talk.", 1.85, 3.70),
        ("It", 3.90, 4.05),
        ("is", 4.10, 4.25),
        ("um", 4.36, 4.70),
        ("really", 4.85, 5.30),
        ("simple", 6.50, 7.00),
        ("and", 7.80, 8.00),
        ("that", 8.05, 8.25),
        ("that", 8.30, 8.50),
        ("changes.", 8.55, 9.10),
    ];
    let mut voice: Vec<(f64, f64, f32)> = w.iter().map(|(_, a, b)| (*a, *b, -20.)).collect();
    voice[3].1 = 2.30;
    voice[5].1 = 4.33;
    voice.extend([(1.60, 1.65, -35.), (8.00, 8.05, -50.), (8.25, 8.30, -50.)]);
    let words = json!(
        w.iter()
            .map(|(t, s, e)| json!({"text":t,"start":s,"end":e}))
            .collect::<Vec<_>>()
    );
    (words, Heard { voice })
}
fn measured(heard: Heard) -> Fixture {
    let f = Fixture::new();
    f.host.lock().unwrap().engine = Some(Arc::new(heard));
    f
}
fn tighten(f: &Fixture, words: &Value, options: &str) -> Value {
    f.script(
        words,
        &format!("return await pm.timeline.tighten(pm.ids.layer(\"clip\"), {{ transcript: {{ words }}, punchIn: false, rhythm: \"even\"{options} }});"),
    )
}
fn ranges(r: &Value) -> Vec<Value> {
    r["ranges"].as_array().unwrap().clone()
}
fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}"))
}

/// Cuts name transcript words by index; the app resolves the edges: "um"
/// goes whole, the start lands in the 0.03 s of quiet after "is" really
/// stops (past its word time) and, with no room for more air, is reported as
/// near speech; the end keeps about 0.05 s before "really".
#[test]
fn cuts_name_words_and_the_app_places_the_edges() {
    let (words, heard) = rough();
    let f = measured(heard);
    let r = tighten(
        &f,
        &words,
        ", deadAir: false, cuts: [{ from: 6, to: 6, kind: \"filler\", reason: \"filler um\" }]",
    );
    let cut = ranges(&r);
    assert_eq!(cut.len(), 1, "{r}");
    let c = &cut[0];
    assert_eq!(c["kind"], "filler");
    assert_eq!(c["reason"], "filler um");
    assert_eq!(c["words"], json!([6, 6]));
    assert_eq!(c["text"], "um");
    let (a, b) = (num(&c["source"][0]), num(&c["source"][1]));
    assert!(
        (4.33..=4.36).contains(&a),
        "start on quiet after the sound of \"is\": {c}"
    );
    assert!(
        (4.76..=4.81).contains(&b),
        "end 0.05 s before \"really\": {c}"
    );
    assert!(
        c["nearSpeech"].is_number(),
        "no room for more air, so it is reported: {c}"
    );
    assert_eq!(c["before"], "talk. It is");
    assert_eq!(c["after"], "really simple and");
    assert!(r["review"].as_array().unwrap().is_empty(), "{r}");
}

/// Dead air of 1 s or more comes down to a leave: about 0.15 s between
/// sentences (measured where the voice stops, not where "talk." is timed),
/// about 0.10 s inside one; the 0.8 s pause is the speaker's rhythm and
/// stays; the tail keeps 0.15 s. A pause can be named with its own leave,
/// and the defaults are arguments.
#[test]
fn dead_air_comes_down_to_a_leave_and_rhythm_stays() {
    let (words, heard) = rough();
    let f = measured(heard);
    let r = tighten(&f, &words, "");
    let cut = ranges(&r);
    assert!(cut.iter().all(|c| c["kind"] == "pause"), "{r}");
    let between = cut
        .iter()
        .find(|c| c["before"] == "today we talk.")
        .expect("between sentences");
    assert!(
        (0.115..=0.185).contains(&num(&between["left"])),
        "{between}"
    );
    assert!(num(&between["seconds"]) > 1.3, "{between}");
    let within = cut
        .iter()
        .find(|c| c["before"] == "is um really")
        .expect("inside a sentence");
    assert!((0.065..=0.135).contains(&num(&within["left"])), "{within}");
    assert!(
        !cut.iter()
            .any(|c| c["before"] == "and that that" || c["after"] == "and that that"),
        "rhythm stays: {r}"
    );
    let tail = cut.iter().find(|c| c["after"] == "").expect("tail");
    assert!((0.115..=0.185).contains(&num(&tail["left"])), "{tail}");
    assert_eq!(cut.len(), 3, "{r}");
    assert!(
        r["summary"].as_str().unwrap().contains("speaker's rhythm"),
        "{r}"
    );

    let (words, heard) = rough();
    let f = measured(heard);
    let r = tighten(
        &f,
        &words,
        ", deadAir: false, pauses: [{ after: 8, leave: 0.4, reason: \"tighter beat\" }]",
    );
    let cut = ranges(&r);
    assert_eq!(cut.len(), 1, "{r}");
    assert_eq!(cut[0]["reason"], "tighter beat");
    assert!((0.365..=0.435).contains(&num(&cut[0]["left"])), "{r}");

    let (words, heard) = rough();
    let f = measured(heard);
    let r = tighten(&f, &words, ", leave: { withinSentence: 0.2 }");
    let within = ranges(&r)
        .into_iter()
        .find(|c| c["before"] == "is um really")
        .unwrap();
    assert!((0.165..=0.235).contains(&num(&within["left"])), "{within}");
}

/// The safety gate: an edge that can't leave sound, a join whose edges both
/// sit in running speech, and a cut that would take under 0.10 s are not
/// applied; each comes back for review with the measurement.
#[test]
fn edges_that_cannot_leave_sound_come_back_for_review() {
    let (words, heard) = rough();
    let f = measured(heard);
    let r = tighten(
        &f,
        &words,
        ", deadAir: false, cuts: [{ from: 1, to: 1, reason: \"aside\", kind: \"aside\" }, { from: 10, to: 10, reason: \"stumble\" }], pauses: [{ after: 4, leave: 0 }]",
    );
    assert!(ranges(&r).is_empty(), "nothing applied: {r}");
    let review = r["review"].as_array().unwrap();
    assert_eq!(review.len(), 3, "{r}");
    let why = |i: usize| review[i]["why"].as_str().unwrap().to_owned();
    let all: Vec<_> = (0..3).map(why).collect();
    assert!(
        all.iter()
            .any(|w| w.contains("can't leave sound") && w.contains("-35")),
        "{all:?}"
    );
    assert!(
        all.iter()
            .any(|w| w.contains("Both edges sit in running speech")),
        "{all:?}"
    );
    assert!(all.iter().any(|w| w.contains("under 0.10 s")), "{all:?}");
    let measured = review
        .iter()
        .find(|x| x["words"] == json!([10, 10]))
        .unwrap();
    assert_eq!(measured["measured"]["floorDb"], -90, "{measured}");
    // Each edge it couldn't place comes back with the nearest quiet either
    // side to move it to, in source and composition time.
    let edges = measured["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 2, "{measured}");
    for e in edges {
        let (before, after) = (num(&e["quietBefore"]), num(&e["quietAfter"]));
        assert!(before < num(&e["at"]) && after > num(&e["at"]), "{e}");
        assert!(
            (num(&e["quietNow"][0]) - (before - 0.5)).abs() < 1e-6,
            "{e}"
        );
    }
    let aside = review.iter().find(|x| x["words"] == json!([1, 1])).unwrap();
    assert!(
        aside["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["quietAfter"].is_number() || e["quietBefore"].is_number()),
        "{aside}"
    );
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .contains("3 joins need review"),
        "{r}"
    );
}

/// Every cut tighten makes is recorded for the person's review with its kind,
/// reason and the words it took (pm.cuts), and the result names them.
#[test]
fn cuts_are_recorded_for_review_with_kind_and_reason() {
    let (words, heard) = rough();
    let f = measured(heard);
    let r = f.script(
        &words,
        "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, punchIn: false, cuts: [{ from: 6, to: 6, kind: \"filler\", reason: \"filler um\" }] });\n\
         return { t, cuts: (await pm.cuts.list()).map((c) => [c.kind, c.reason, c.words]) };",
    );
    let ids = r["t"]["cutIds"].as_array().unwrap();
    assert_eq!(ids.len(), num(&r["t"]["cuts"]) as usize, "{r}");
    let cuts = r["cuts"].as_array().unwrap();
    assert!(cuts.contains(&json!(["filler", "filler um", "um"])), "{r}");
    assert!(
        cuts.iter()
            .any(|c| c[0] == "pause" && c[1].as_str().unwrap().contains("dead air")),
        "{r}"
    );
}

/// Without a measurement, edges sit on word times and the summary says
/// none was checked against the sound.
#[test]
fn unmeasured_audio_falls_back_to_word_times_and_says_so() {
    let f = Fixture::new();
    let r = tighten(&f, &talk(), "");
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .contains("could not be measured"),
        "{r}"
    );
    // The 1.5 s pause between sentences and the 1.6 s tail; 0.9 s stays.
    assert_eq!(r["cuts"], 2, "{r}");
    let first = &ranges(&r)[0];
    assert!((0.115..=0.185).contains(&num(&first["left"])), "{first}");
}

/// A range moves onto whole sentences: it never starts or ends mid-sentence,
/// and keeps a little air clear of the neighbouring words. A run-on over
/// 12 s (fast speech loses its full stops) breaks at its long pauses.
#[test]
fn ranges_snap_to_sentence_boundaries() {
    let f = Fixture::new();
    let r = f.script(
        &talk(),
        "return [pm.media.snapToSentences([1.6, 6.0], words), pm.media.snapToSentences([4.3, 9.0], words)];",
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
    // A start well into a sentence (1.2 s, past the slack) keeps that
    // sentence: the hook is never dropped.
    let r = f.script(
        &talk(),
        "return pm.media.snapToSentences([2.2, 6.0], words);",
    );
    assert_eq!(r["first"], "Do you know who I am?", "{r}");
    let mut run = vec![json!({"text":"Hello.","start":0.0,"end":0.4})];
    let mut t = 1.0;
    for i in 0..30 {
        run.push(json!({"text": format!("w{i}"), "start": t, "end": t + 0.3}));
        t += if i == 9 || i == 19 { 1.1 } else { 0.5 };
    }
    let f = Fixture::new();
    // Ends inside the run-on: on the part that ends before 12.5 s (w19).
    let r = f.script(
        &json!(run),
        "return pm.media.snapToSentences([1.0, 12.5], words);",
    );
    assert_eq!(r["last"], "w10 w11 w12 w13 w14 w15 w16 w17 w18 w19", "{r}");
}

const SPLIT: &str = "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: 0.85 });";

/// The reel keeps one clip track: the pieces are the only video layers, on
/// the clip's track, in order and back to back, and the composition ends
/// where they do.
#[test]
fn the_pieces_stay_on_one_track_in_order() {
    let f = Fixture::new();
    let r = f.script(&talk(), SPLIT);
    let mut clips: Vec<_> = f
        .layers()
        .into_iter()
        .filter(|l| l["type"] == "video")
        .collect();
    clips.sort_by(|a, b| num(&a["from"]).total_cmp(&num(&b["from"])));
    let ids: Vec<_> = clips.iter().map(|l| l["id"].clone()).collect();
    assert_eq!(json!(ids), r["clips"], "{r}");
    assert_eq!(clips.len(), 3);
    let track = &clips[0]["track"];
    let mut end = 0.;
    for l in &clips {
        assert_eq!(&l["track"], track, "{l}");
        let from = num(&l["from"]);
        assert!(
            (from - end).abs() < 1e-3,
            "gap or overlap at {from} (after {end})"
        );
        end = from + num(&l["dur"]);
    }
    assert!((end - num(&r["duration"])).abs() < 1e-3, "{r}");
    assert!(
        (num(&r["duration"]) - (11.5 - num(&r["removed"]))).abs() < 5e-3,
        "{r}"
    );
    assert!(num(&r["shortest"]) > 1.0, "{r}");
}

/// Asked for, jump cuts get an alternating punch-in around the focus point
/// (every other piece at 110%), so review finds no jump; by default tighten
/// only cuts and review flags each jump. A shot change inside a cut is not
/// a jump.
#[test]
fn jump_cuts_get_punch_ins_and_review_flags_the_rest() {
    let review = "const tight = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: 0.85, OPTIONS });\n\
         const pieces = await Promise.all(tight.clips.map((id) => pm.layers.get(id)));\n\
         const r = await pm.review({ frames: false, transcript: false });\n\
         return { tight, punch: pieces.map((p) => p.framing?.punchIn ?? null), framing: pieces.map((p) => ['scale.x', 'position.x', 'position.y'].map((k) => p.properties.find((x) => x.path === k)!.value)), jumps: r.findings.filter((f) => f.kind === 'jump-cut').map((f) => f.time) };";
    // By default (w236): the picture can't be read here, so every jump
    // counts as showing and is punched in, then back out (112%).
    let f = Fixture::new();
    let r = f.script(&talk(), &review.replace("OPTIONS", "leave: {}"));
    assert_eq!(r["tight"]["jumps"].as_array().unwrap().len(), 2, "{r}");
    let framing = r["framing"].as_array().unwrap();
    let (x, y) = (num(&framing[0][1]), num(&framing[0][2]));
    assert_eq!(framing[0][0], 100, "{r}");
    assert_eq!(framing[1][0], 112, "{r}");
    assert_eq!(framing[2][0], 100, "{r}");
    let joins = r["tight"]["joins"].as_array().unwrap();
    assert_eq!(joins[0]["did"], "punch-in", "{r}");
    assert_eq!(joins[1]["did"], "punch-out", "{r}");
    // Layer details say the scale relative to the one that fills the frame
    // (this clip isn't reframed: 100% of its size is 56% of a fill), so the
    // punch-in reads 12% in.
    let punch: Vec<f64> = r["punch"].as_array().unwrap().iter().map(num).collect();
    assert!((punch[1] / punch[0] - 1.12).abs() < 0.01 && punch[0] == punch[2], "{r}");
    // With no face found, scaled about (0.5, 0.4) of the picture (its own
    // 1920×1080 at 100%, centred on its position): that point stays put.
    let (fx, fy) = (x, y + (0.4 - 0.5) * 1080.);
    assert!((num(&framing[1][1]) - (fx + (x - fx) * 1.12)).abs() < 1e-2);
    assert!((num(&framing[1][2]) - (fy + (y - fy) * 1.12)).abs() < 1e-2);
    assert_eq!(r["tight"]["punchedIn"].as_array().unwrap().len(), 1);
    assert_eq!(r["jumps"], json!([]), "{r}");

    // Cuts only when asked.
    let f = Fixture::new();
    let r = f.script(&talk(), &review.replace("OPTIONS", "jumpCuts: false"));
    assert_eq!(r["jumps"].as_array().unwrap().len(), 2, "{r}");
    assert_eq!(r["tight"]["punchedIn"], json!([]), "{r}");

    // A shot change at source 7.8 s falls in the second cut: that cut is a
    // real cut, so the third piece keeps the second's framing.
    let f = Fixture::new();
    let r = f.script(
        &talk(),
        &review.replace("OPTIONS", "punchIn: { scale: 110 }, shots: [7.8]"),
    );
    assert_eq!(r["tight"]["jumps"][1]["jump"], false, "{r}");
    let framing = r["framing"].as_array().unwrap();
    assert_eq!(framing[1][0], 110, "{r}");
    assert_eq!(framing[2][0], 110, "{r}");
}

/// w236: each join is hidden per its measured jump: a face that moves a
/// fifth of its width is punched in on, framed on the face; one that barely
/// moves on a still frame dissolves for a few frames; a picture that doesn't
/// change is left as a cut; `punchIn: false` dissolves instead.
#[test]
fn each_join_is_hidden_by_how_far_the_face_jumps() {
    let run = |change: f64, face: f64, options: &str| {
        let f = Fixture::new();
        f.host.lock().unwrap().engine = Some(Arc::new(Faces { change, face }));
        f.script(
            &talk(),
            &format!("const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), {{ transcript: {{ words }}, deadAir: 0.85, audio: false{options} }});\n\
             const pieces = await Promise.all(t.clips.map((id) => pm.layers.get(id)));\n\
             return {{ t, framing: pieces.map((p) => ['scale.x', 'position.x', 'position.y'].map((k) => p.properties.find((x) => x.path === k)!.value)) }};"),
        )
    };
    // The face jumps 0.2 of its width: punched in, about the face's centre
    // after the cut (x 0.54, y 0.275 of the picture, 1920×1080 at 100%).
    let r = run(0.05, 0.2, "");
    let joins = r["t"]["joins"].as_array().unwrap();
    assert_eq!(joins[0]["did"], "punch-in", "{r}");
    assert!((num(&joins[0]["faceJump"]) - 0.2).abs() < 1e-3, "{r}");
    let framing = r["framing"].as_array().unwrap();
    assert_eq!(framing[1][0], 112, "{r}");
    let (fx, fy) = (num(&framing[0][1]) + 0.04 * 1920., num(&framing[0][2]) - 0.225 * 1080.);
    assert!((num(&framing[1][1]) - (fx + (num(&framing[0][1]) - fx) * 1.12)).abs() < 1e-2, "{r}");
    assert!((num(&framing[1][2]) - (fy + (num(&framing[0][2]) - fy) * 1.12)).abs() < 1e-2, "{r}");
    // Barely moving on a still frame: a short dissolve, no punch-in.
    let r = run(0.03, 0.08, "");
    let joins = r["t"]["joins"].as_array().unwrap();
    assert!(joins.iter().all(|j| j["did"] == "dissolve"), "{r}");
    assert!(joins.iter().all(|j| (2..=4).contains(&j["frames"].as_u64().unwrap())), "{r}");
    assert_eq!(r["t"]["punchedIn"], json!([]), "{r}");
    assert_eq!(r["t"]["dissolved"].as_array().unwrap().len(), 2, "{r}");
    // Nothing moves: left as cuts.
    let r = run(0.002, 0., "");
    assert!(r["t"]["joins"].as_array().unwrap().iter().all(|j| j["did"] == "none" && j["why"].as_str().unwrap().contains("invisible")), "{r}");
    // No punch-ins asked: the jump dissolves.
    let r = run(0.05, 0.2, ", punchIn: false");
    assert!(r["t"]["joins"].as_array().unwrap().iter().all(|j| j["did"] == "dissolve"), "{r}");
    assert_eq!(r["t"]["punchedIn"], json!([]), "{r}");
}

/// w236: without fixed numbers, each join's air follows the speech: more
/// after a question, a breath before a new thought, less mid-thought; with
/// `leave` (or rhythm "even") the same air everywhere.
#[test]
fn the_air_at_each_join_follows_the_speech() {
    let words = json!([
        {"text":"Do","start":1.0,"end":1.2},{"text":"you","start":1.25,"end":1.4},{"text":"know?","start":1.45,"end":1.8},
        {"text":"So","start":3.3,"end":3.5},{"text":"here","start":3.55,"end":3.8},{"text":"is","start":5.0,"end":5.2},
        {"text":"the","start":5.25,"end":5.4},{"text":"thing.","start":5.45,"end":5.9},
        {"text":"It","start":7.0,"end":7.2},{"text":"works,","start":7.25,"end":7.6},{"text":"mostly.","start":8.8,"end":9.3}
    ]);
    let leaves = |options: &str| -> Vec<(f64, String)> {
        let f = Fixture::new();
        let r = f.script(&words, &format!("return await pm.timeline.tighten(pm.ids.layer(\"clip\"), {{ transcript: {{ words }}, deadAir: 0.8, minPiece: false, punchIn: false, jumpCuts: false{options} }});"));
        ranges(&r).iter().filter(|x| x["leave"].is_number()).map(|x| (num(&x["leave"]), x["paced"].as_str().unwrap_or("").to_owned())).collect()
    };
    let natural = leaves("");
    assert_eq!(natural.len(), 4, "{natural:?}");
    // "know?" → "So": a question, then a new thought.
    assert!(natural[0].0 > 0.15 && natural[0].1.contains("question") && natural[0].1.contains("new thought"), "{natural:?}");
    // "here" → "is": mid-thought, under the usual 0.10.
    assert!(natural[1].0 < 0.1 && natural[1].1 == "mid-thought", "{natural:?}");
    // "thing." → "It": a sentence end.
    assert!((0.1..=0.2).contains(&natural[2].0), "{natural:?}");
    // "works," → "mostly.": a clause ends, more than mid-thought.
    assert!(natural[3].0 > natural[1].0 && natural[3].1 == "a clause ends", "{natural:?}");
    let even = leaves(", rhythm: \"even\"");
    assert!(even.iter().all(|(l, why)| (*l == 0.1 || *l == 0.15) && why.is_empty()), "{even:?}");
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
        r["before"][0].as_str().unwrap().contains("bottom 20%"),
        "{r}"
    );
    assert_eq!(r["after"], json!([]), "{r}");
}

/// pm.reels.make: each range becomes its own named vertical composition,
/// filled and tightened, and the result says what was cut; the project and
/// the source composition keep their names (w221).
#[test]
fn reels_make_builds_one_named_composition_per_range_and_reports_its_cuts() {
    let f = Fixture::new();
    let r = f.script(
        &talk(),
        "const before = (await pm.project.state()).composition.name;\n\
         await pm.compositions.set({ duration: 20 });\n\
         const reels = await pm.reels.make(pm.ids.media(\"a\"), [{ start: 0.8, end: 7.4, name: \"Who I am\" }, { start: 8.0, end: 11.5 }], { fill: false, tighten: { transcript: { words } }, captions: false, loudness: false });\n\
         const comps = await pm.compositions.list();\n\
         return { before, after: (await pm.project.state()).composition.name, reels: reels.map((x) => ({ name: x.name, composition: x.composition, duration: x.duration, removed: x.cut?.removed ?? null, ranges: x.cut?.ranges.length ?? null })), comps: comps.map((c) => ({ id: c.id, name: c.name, width: c.width, height: c.height })) };",
    );
    assert_eq!(r["after"], r["before"], "{r}");
    let reels = r["reels"].as_array().unwrap();
    assert_eq!(reels.len(), 2, "{r}");
    assert_eq!(reels[0]["name"], "Who I am");
    assert_eq!(reels[1]["name"], "Reel 2");
    let comps = r["comps"].as_array().unwrap();
    for reel in reels {
        let comp = comps
            .iter()
            .find(|c| c["id"] == reel["composition"])
            .unwrap();
        assert_eq!(
            (
                comp["name"].clone(),
                comp["width"].clone(),
                comp["height"].clone()
            ),
            (reel["name"].clone(), json!(1080), json!(1920)),
            "{r}"
        );
    }
    // The 1.5 s pause after "am?" comes down; the reel is shorter than its range.
    assert!(num(&reels[0]["removed"]) > 1.0, "{r}");
    assert!(num(&reels[0]["ranges"]) >= 1.0, "{r}");
    assert!(num(&reels[0]["duration"]) < 6.6 - 1.0, "{r}");
}

/// A cut gate that holds the range starting at 6 s (an edge in a sounding
/// word) and passes the rest.
struct Holds;
impl pm_mcp::services::Speech for Holds {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, _: &Value) -> pm_mcp::Result<Value> {
        Err(pm_mcp::Error::invalid("no transcription in this test"))
    }
    fn captions(
        &self,
        _: &pm_mcp::services::FrozenProject,
        _: &Value,
        _: u32,
    ) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(
        &self,
        _: &pm_mcp::services::FrozenProject,
        _: Option<&str>,
        _: &str,
    ) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        let (mut kept, mut held) = (vec![], vec![]);
        for r in args["ranges"].as_array()? {
            if (r[0].as_f64()? - 6.).abs() < 1e-6 {
                held.push(json!({"range": r, "edge": "start", "at": 6.0, "sounding": "“word”", "db": -20.0,
                    "quietBefore": 5.9, "quietAfter": 6.2, "note": "held for the test"}));
            } else {
                kept.push(r.clone());
            }
        }
        Some(json!({"ranges": kept, "snapped": [], "held": held}))
    }
}

/// A held range comes back in source seconds and in composition time after
/// the other cuts closed up, not only as it was asked.
#[test]
fn held_ranges_come_back_in_current_and_source_times() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Holds));
    let r = f.script(
        &json!([]),
        "const r = await pm.timeline.cut(pm.ids.layer(\"clip\"), [[2, 3], [6, 6.5], [8, 9]]);\nreturn { held: r.held, cuts: r.cuts };",
    );
    assert_eq!(r["cuts"], 2, "{r}");
    let h = &r["held"][0];
    let pair = |v: &Value| (num(&v[0]), num(&v[1]));
    assert_eq!(pair(&h["range"]), (6., 6.5), "{r}");
    assert_eq!(
        pair(&h["now"]),
        (5., 5.5),
        "after the 1 s cut before it: {r}"
    );
    assert_eq!(pair(&h["source"]), (6.5, 7.), "{r}");
    assert_eq!(num(&h["atNow"]), 5.);
    assert_eq!(pair(&h["quietNow"]), (4.9, 5.2));
}

/// Held ranges are said at the top of the result and in the trace line, so
/// a held cut never reads as done (w221: a 36 s head cut was held).
#[test]
fn held_ranges_are_counted_and_warned_at_the_top_and_in_the_trace() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Holds));
    let mut s = f.session();
    let out = ok(s.call(
        "run_script",
        json!({"script": "const r = await pm.timeline.cut(pm.ids.layer(\"clip\"), [[2, 3], [6, 6.5]]);\nreturn { ok: r.ok, heldCount: r.heldCount, heldSeconds: r.heldSeconds, warning: r.warning ?? null };"}),
    ));
    let r = &out["value"];
    assert_eq!(r["ok"], true, "{out}");
    assert_eq!(r["heldCount"], 1, "{out}");
    assert_eq!(num(&r["heldSeconds"]), 0.5, "{out}");
    assert!(
        r["warning"]
            .as_str()
            .is_some_and(|w| w.contains("1 range held")),
        "{out}"
    );
    let traced = out["trace"].as_array().unwrap().iter().any(|t| {
        t["label"]
            .as_str()
            .is_some_and(|l| l.contains("1 range held, not cut"))
    });
    assert!(traced, "{out}");
    let clean = ok(s.call(
        "run_script",
        json!({"script": "const r = await pm.timeline.cut(pm.ids.layer(\"clip\"), [[1, 1.5]]);\nreturn { heldCount: r.heldCount, warning: r.warning ?? null };"}),
    ));
    assert_eq!(clean["value"]["heldCount"], 0, "{clean}");
    assert_eq!(clean["value"]["warning"], Value::Null, "{clean}");
}

/// A transcript that answers for the asset (source seconds), and an empty
/// join reading.
struct Transcript(Value);
impl pm_mcp::services::Speech for Transcript {
    fn transcribe(
        &self,
        _: &pm_mcp::services::FrozenProject,
        args: &Value,
    ) -> pm_mcp::Result<Value> {
        if args["perceive"] == "joins" {
            return Ok(json!({"joins": []}));
        }
        let words: Vec<Value> = self
            .0
            .as_array()
            .unwrap()
            .iter()
            .map(|w| json!([w["text"], w["start"], w["end"]]))
            .collect();
        Ok(
            json!({"status":"done","language":"en","segments":[{"start":0.0,"end":12.0,"text":"talk","words":words}]}),
        )
    }
    fn captions(
        &self,
        _: &pm_mcp::services::FrozenProject,
        _: &Value,
        _: u32,
    ) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(
        &self,
        _: &pm_mcp::services::FrozenProject,
        _: Option<&str>,
        _: &str,
    ) -> Option<Vec<(f64, f64)>> {
        None
    }
}

/// Review's cut-in-word check believes the audio over a word's time: a cut
/// inside "talk."'s stretched timing but where the voice has stopped is
/// fine; one inside "really" while it sounds is a finding.
#[test]
fn review_trusts_measured_quiet_over_word_times() {
    let review = |range: &str| {
        let (words, heard) = rough();
        let f = measured(heard);
        f.host.lock().unwrap().speech = Some(Arc::new(Transcript(words.clone())));
        let mut s = f.session();
        ok(s.call("apply_commands", json!({"commands":[{"type":"set_content","target":"clip","patch":{"embeddedAudio":true}}]})));
        ok(s.call("finish_session", json!({"commit":true})));
        f.script(
            &words,
            &format!("await pm.timeline.cut(pm.ids.layer(\"clip\"), [{range}]);\n\
                      return (await pm.review({{ frames: false }})).findings.filter((f) => f.kind === \"cut-in-word\").map((f) => f.message);"),
        )
    };
    // Source 2.5–3.5: inside "talk."'s timing (to 3.70), after its voice (2.30).
    assert_eq!(review("[2.0, 3.0]"), json!([]));
    // Source 5.0–5.1: inside "really" while it sounds.
    let found = review("[4.5, 4.6]");
    assert!(
        found
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m.as_str().unwrap().contains("really")),
        "{found}"
    );
}

/// An aside, a retake and a filler in a row go as one cut, and each keeps
/// its own kind, reason and words: in the result, in the summary and in the
/// person's record (pm.cuts), not relabelled as the first.
#[test]
fn cuts_that_meet_keep_their_own_kinds_and_reasons() {
    let (words, heard) = rough();
    let f = measured(heard);
    let r = f.script(
        &words,
        "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, cuts: [\
           { from: 4, to: 4, kind: \"aside\", reason: \"said to the camera\" },\
           { from: 5, to: 5, kind: \"retake\", reason: \"said again\" },\
           { from: 6, to: 6, kind: \"filler\", reason: \"um\" }] });\n\
         return { t, cuts: await pm.cuts.list() };",
    );
    let cut = ranges(&r["t"]);
    assert_eq!(cut.len(), 1, "{r}");
    let parts = cut[0]["parts"].as_array().expect("parts");
    let kinds: Vec<_> = parts
        .iter()
        .map(|p| (p["kind"].clone(), p["words"].clone(), p["reason"].clone()))
        .collect();
    assert_eq!(
        kinds,
        vec![
            (json!("aside"), json!("It"), json!("said to the camera")),
            (json!("retake"), json!("is"), json!("said again")),
            (json!("filler"), json!("um"), json!("um")),
        ],
        "{r}"
    );
    let summary = r["t"]["summary"].as_str().unwrap();
    assert!(
        summary.contains("1 retake, 1 aside, 1 filler")
            || summary.contains("1 filler, 1 retake, 1 aside"),
        "{summary}"
    );
    let record = &r["cuts"][0];
    assert_eq!(record["parts"].as_array().unwrap().len(), 3, "{r}");
    assert_eq!(record["parts"][1]["kind"], "retake", "{r}");
    assert!(
        record["reason"].as_str().unwrap().contains("filler: um"),
        "{r}"
    );
}

/// exact cuts where it is asked, through running speech if the agent means
/// it, and says what the level was at each edge; without it the same words
/// come back for review.
#[test]
fn an_exact_cut_lands_where_asked_and_reports_its_edges() {
    let (words, heard) = rough();
    let f = measured(heard);
    let r = tighten(
        &f,
        &words,
        ", deadAir: false, cuts: [{ from: 10, to: 10, kind: \"retake\", reason: \"stumble\", exact: true }]",
    );
    assert!(r["review"].as_array().unwrap().is_empty(), "{r}");
    let cut = ranges(&r);
    assert_eq!(cut.len(), 1, "{r}");
    assert_eq!(cut[0]["exact"], true, "{r}");
    let edges = cut[0]["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 2, "{r}");
    assert!(edges.iter().all(|e| e["db"].is_number()), "{r}");
    // pm.timeline.cut takes exact too: the range is cut as given.
    let (words, heard) = rough();
    let f = measured(heard);
    let r = f.script(
        &words,
        "return await pm.timeline.cut(pm.ids.layer(\"clip\"), [{ start: 3.62, end: 3.81, kind: \"retake\", reason: \"by hand\", exact: true }], { words: words.map((w) => ({ ...w, start: w.start - 0.5, end: w.end - 0.5 })) });",
    );
    assert!((num(&r["removed"]) - 0.2).abs() < 0.04, "{r}");
}

/// A ripple delete removes the range as given (no snapping), closes up, shortens the
/// composition and records the cut; a hand-made cut (split, remove, close
/// the gap) at between-frame edges closes exactly and the composition
/// follows the content in, so it never ends on black.
#[test]
fn ripple_delete_and_close_gap_shorten_the_composition_exactly() {
    let f = Fixture::new();
    let r = f.script(
        &json!([]),
        "const r = await pm.timeline.rippleDelete({ start: 2.017, end: 3.249, kind: \"aside\", reason: \"off topic\" });\n\
         return { r, cuts: await pm.cuts.list(), duration: (await pm.project.state()).composition.duration };",
    );
    // Exactly there, on the frame grid the cut lands on.
    assert!((num(&r["r"]["removed"]) - 1.232).abs() < 1. / 30., "{r}");
    // The composition shortens by it to the frame (the piece after the cut
    // runs whole frames, w227), and ends on a frame.
    let d = num(&r["duration"]);
    assert!((d - (11.5 - num(&r["r"]["removed"]))).abs() < 1. / 30., "{r}");
    assert!((d * 30. - (d * 30.).round()).abs() < 1e-6, "{r}");
    assert_eq!(r["cuts"][0]["kind"], "aside", "{r}");

    let f = Fixture::new();
    let r = f.script(
        &json!([]),
        "const clip = pm.ids.layer(\"clip\");\n\
         const mid = await pm.timeline.split(clip, 4);\n\
         const tail = await pm.timeline.split(mid, 5);\n\
         await pm.timeline.cut(clip, [{ start: 3.517, end: 4, kind: \"pause\", reason: \"air\" }]);\n\
         await pm.timeline.remove(mid);\n\
         const ls = await pm.layers.list();\n\
         const head = ls.find((l) => l.id === clip)!, t = ls.find((l) => l.id === tail)!;\n\
         await pm.timeline.closeGap([tail], head.end, t.start);\n\
         const after = (await pm.layers.list()).sort((a, b) => a.start - b.start);\n\
         return { edges: after.map((l) => [l.start, l.end]), duration: (await pm.project.state()).composition.duration };",
    );
    let edges = r["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 2, "{r}");
    assert!(
        (num(&edges[0][1]) - num(&edges[1][0])).abs() < 1e-6,
        "butted exactly: {r}"
    );
    assert!(
        (num(&r["duration"]) - num(&edges[1][1])).abs() < 1e-6,
        "ends with its content: {r}"
    );
}

/// timeline.move onto another clip's between-frame edge lands on it exactly.
#[test]
fn a_move_that_butts_against_a_clip_lands_exactly() {
    let f = Fixture::new();
    let r = f.script(
        &json!([]),
        "const clip = pm.ids.layer(\"clip\");\n\
         await pm.timeline.cut(clip, [{ start: 3.517, end: 3.9, kind: \"pause\", reason: \"air\" }]);\n\
         const mid = (await pm.layers.list()).find((l) => l.id !== clip)!.id;\n\
         const tail = await pm.timeline.split(mid, 6.0);\n\
         await pm.timeline.remove(mid);\n\
         const ls = await pm.layers.list();\n\
         const head = ls.find((l) => l.id === clip)!, t = ls.find((l) => l.id === tail)!;\n\
         await pm.timeline.move([tail], { delta: head.end - t.start });\n\
         const after = (await pm.layers.list()).sort((a, b) => a.start - b.start);\n\
         return after.map((l) => [l.start, l.end]);",
    );
    let edges = r.as_array().unwrap();
    assert!((num(&edges[0][1]) - num(&edges[1][0])).abs() < 1e-6, "{r}");
}

/// The dialogue read is where tighten and review get their words: its
/// indices, and its edges on the measured sound (here "yeah" is heard from
/// 5.30 s although the transcript stretches it back to 4.90 s). An edge in
/// the transcript's "yeah" but before its sound is no cut in a word.
struct Dialogue {
    transcript: Value,
    read: Value,
    gaps: Value,
}
impl pm_mcp::services::Speech for Dialogue {
    fn transcribe(
        &self,
        _: &pm_mcp::services::FrozenProject,
        args: &Value,
    ) -> pm_mcp::Result<Value> {
        let tuples = |v: &Value| -> Vec<Value> {
            v.as_array()
                .unwrap()
                .iter()
                .map(|w| json!([w["text"], w["start"], w["end"]]))
                .collect()
        };
        Ok(match args["perceive"].as_str() {
            Some("joins") => json!({"joins": []}),
            Some("dialogue") => json!({"words": tuples(&self.read), "gaps": self.gaps}),
            _ => {
                json!({"status":"done","language":"en","segments":[{"start":0.0,"end":12.0,"text":"talk","words":tuples(&self.transcript)}]})
            }
        })
    }
    fn captions(
        &self,
        _: &pm_mcp::services::FrozenProject,
        _: &Value,
        _: u32,
    ) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(
        &self,
        _: &pm_mcp::services::FrozenProject,
        _: Option<&str>,
        _: &str,
    ) -> Option<Vec<(f64, f64)>> {
        None
    }
}
#[test]
fn tighten_and_review_read_the_dialogue_words() {
    let (words, heard) = rough();
    let mut read = words.clone();
    // "really" (7) heard 5.30–5.80 though the transcript has 4.85–5.30.
    read[7] = json!({"text":"really","start":5.30,"end":5.80});
    let mut sounds = heard;
    sounds.voice[7] = (5.30, 5.80, -20.);
    let f = measured(sounds);
    f.host.lock().unwrap().speech = Some(Arc::new(Dialogue {
        transcript: words.clone(),
        read,
        gaps: json!([]),
    }));
    let mut s = f.session();
    ok(s.call(
        "apply_commands",
        json!({"commands":[{"type":"set_content","target":"clip","patch":{"embeddedAudio":true}}]}),
    ));
    ok(s.call("finish_session", json!({"commit":true})));
    // No transcript given: the cut names "um" by the dialogue read's index,
    // and its end keeps clear of "really" where it is heard.
    let r = f.script(
        &json!([]),
        "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: false, cuts: [{ from: 6, to: 6, kind: \"filler\", reason: \"um\" }] });\n\
         const review = await pm.review({ frames: false });\n\
         return { t, inWord: review.findings.filter((f) => f.kind === \"cut-in-word\").map((f) => f.message) };",
    );
    let cut = ranges(&r["t"]);
    assert_eq!(cut.len(), 1, "{r}");
    assert_eq!(cut[0]["text"], "um", "{r}");
    assert!(
        num(&cut[0]["source"][1]) > 5.0 && num(&cut[0]["source"][1]) < 5.30,
        "{r}"
    );
    assert_eq!(r["inWord"], json!([]), "{r}");
}

/// A cut over two clips where one clip's range is held answers with every
/// range once: the other clip's cut, and the held one (no failed call).
#[test]
fn a_cut_over_clips_answers_for_every_range() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Holds));
    let r = f.script(
        &json!([]),
        "const clip = pm.ids.layer(\"clip\");\n\
         await pm.timeline.split(clip, 5);\n\
         return await pm.timeline.cut([[2, 3], [6, 6.5]]);",
    );
    assert_eq!(r["cuts"], 1, "{r}");
    assert_eq!(r["held"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(
        (
            num(&r["held"][0]["range"][0]),
            num(&r["held"][0]["range"][1])
        ),
        (6., 6.5),
        "{r}"
    );
}

/// A sequence longer than the composition grows it; review checks loudness
/// against the target the mix was set to and says which target it used.
#[test]
fn sequence_grows_the_composition() {
    let f = Fixture::new();
    let r = f.script(
        &json!([]),
        "const clip = pm.ids.layer(\"clip\");\n\
         const tail = await pm.timeline.split(clip, 6);\n\
         await pm.timeline.sequence([clip, tail], { at: 0, gap: 1 });\n\
         return (await pm.project.state()).composition.duration;",
    );
    assert!((num(&r) - 12.5).abs() < 1e-6, "{r}");
}

/// A trim to the length the media reports never fails: an end past what
/// the source holds stops at the media's end, and the answer says so
/// (PM-769: a container a frame longer than its picture).
#[test]
fn a_trim_past_the_media_stops_at_its_end_with_a_note() {
    let f = Fixture::new();
    let r = f.script(
        &json!([]),
        "await pm.compositions.set({ duration: 60 });\n\
         return await pm.timeline.trim(pm.ids.layer(\"clip\"), { start: 0, end: 60 });",
    );
    // The clip plays from source 0.5 s, so 59.5 s of the 60 s media.
    assert!((num(&r["end"]) - 59.5).abs() < 1e-6, "{r}");
    assert_eq!(r["clamped"], true, "{r}");
    assert!(r["note"].as_str().unwrap().contains("asked"), "{r}");
    // Within the media nothing is clamped.
    let r = f.script(
        &json!([]),
        "return await pm.timeline.trim(pm.ids.layer(\"clip\"), { start: 1, end: 20 });",
    );
    assert!(r.get("clamped").is_none(), "{r}");
}

/// A variant is named as the agent named it, and the project keeps its
/// title (set_composition's name is the project's).
#[test]
fn a_variant_takes_its_own_name_and_the_project_keeps_its_title() {
    let f = Fixture::new();
    let title = |f: &Fixture| f.host.lock().unwrap().read_document(&f.id).unwrap()["name"].clone();
    let before = title(&f);
    let r = f.script(
        &json!([]),
        "const id = await pm.compositions.variant({ name: \"01 How I got rich\", width: 1080, height: 1080 });\n\
         return (await pm.compositions.list()).find((c) => c.id === id)!.name;",
    );
    assert_eq!(r, "01 How I got rich");
    assert_eq!(title(&f), before);
}

/// review says where its time went, and skips what it is told to skip.
#[test]
fn review_reports_its_time_and_skips_what_it_is_told() {
    let f = Fixture::new();
    let r = f.script(
        &json!([]),
        "return await pm.review({ frames: false, transcript: false, loudness: false });",
    );
    assert!(r["took"]["total"].is_number(), "{r}");
    assert!(r["took"].get("loudness").is_none(), "{r}");
    assert!(r["took"].get("frames").is_none(), "{r}");
}

/// exports.project takes the file's name.
#[test]
fn a_project_export_takes_a_name() {
    let f = Fixture::new();
    let r = f.script(
        &json!([]),
        "return await pm.exports.project({ name: \"Instagram-Reels\" });",
    );
    let path = r["path"].as_str().unwrap_or_else(|| panic!("{r}"));
    assert!(
        std::path::Path::new(path)
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("Instagram-Reels-"),
        "{r}"
    );
}

/// A gate that holds every range not cut exactly.
struct HoldsAllButExact;
impl pm_mcp::services::Speech for HoldsAllButExact {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, _: &Value) -> pm_mcp::Result<Value> {
        Err(pm_mcp::Error::invalid("no transcription in this test"))
    }
    fn captions(
        &self,
        _: &pm_mcp::services::FrozenProject,
        _: &Value,
        _: u32,
    ) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(
        &self,
        _: &pm_mcp::services::FrozenProject,
        _: Option<&str>,
        _: &str,
    ) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        let (mut kept, mut held) = (vec![], vec![]);
        for (i, r) in args["ranges"].as_array()?.iter().enumerate() {
            if args["exact"] == true || args["notes"][i]["exact"] == true {
                kept.push(r.clone());
            } else {
                held.push(json!({"range": r, "edge": "start", "at": r[0], "sounding": "“word”", "db": -20.0,
                    "quietBefore": null, "quietAfter": null, "note": "held for the test"}));
            }
        }
        Some(json!({"ranges": kept, "snapped": [], "held": held}))
    }
}

/// audio: false does what it says: edges on the word times alone, cut
/// exactly, where the gate would have held them.
#[test]
fn audio_false_cuts_on_the_word_times() {
    let cut = |options: &str| {
        let f = Fixture::new();
        f.host.lock().unwrap().speech = Some(Arc::new(HoldsAllButExact));
        f.script(
            &talk(),
            &format!("return await pm.timeline.tighten(pm.ids.layer(\"clip\"), {{ transcript: {{ words }}, deadAir: false, cuts: [{{ from: 11, to: 11, kind: \"filler\", reason: \"It\" }}]{options} }});"),
        )
    };
    let gated = cut("");
    assert_eq!(gated["cuts"], 0, "{gated}");
    assert_eq!(gated["review"].as_array().unwrap().len(), 1, "{gated}");
    let exact = cut(", audio: false");
    assert_eq!(exact["cuts"], 1, "{exact}");
    assert_eq!(exact["ranges"][0]["exact"], true, "{exact}");
}

/// A long gap whose sound the dialogue read heard at speaking level (words
/// the transcript missed) is not trimmed as dead air: it comes back for
/// review.
#[test]
fn a_gap_holding_unexplained_speech_is_not_trimmed() {
    let (words, heard) = rough();
    let f = measured(heard);
    // After "really" (7): 1.2 s, of which 0.4 s is speech no word explains.
    let gaps = json!([{"afterWord": 7, "beforeWord": 8, "start": 5.3, "end": 6.5, "quiet": false, "sound": [[5.6, 6.0]]}]);
    f.host.lock().unwrap().speech = Some(Arc::new(Dialogue { transcript: words.clone(), read: words.clone(), gaps }));
    let r = f.script(&json!([]), "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), {});");
    assert!(!ranges(&r).iter().any(|c| c["before"].as_str().is_some_and(|b| b.ends_with("really"))), "{r}");
    assert!(r["review"].as_array().unwrap().iter().any(|x| x["why"].as_str().unwrap().contains("no word explains")), "{r}");
}

/// w248: the same gap, when the read heard its sound again and found no words
/// in it (a music bed under a b-roll interlude: `noSpeech`), is dead air:
/// trimmed, and the reason says what it held.
#[test]
fn a_gap_whose_sound_holds_no_speech_is_trimmed_as_dead_air() {
    let (words, heard) = rough();
    let f = measured(heard);
    let gaps = json!([{"afterWord": 7, "beforeWord": 8, "start": 5.3, "end": 6.5, "quiet": false, "noSpeech": true, "sound": [[5.6, 6.0]]}]);
    f.host.lock().unwrap().speech = Some(Arc::new(Dialogue { transcript: words.clone(), read: words.clone(), gaps }));
    let r = f.script(&json!([]), "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), {});");
    let trimmed = ranges(&r).into_iter().find(|c| c["before"].as_str().is_some_and(|b| b.ends_with("really"))).unwrap_or_else(|| panic!("{r}"));
    assert!(trimmed["reason"].as_str().unwrap().contains("no speech"), "{trimmed}");
    // Its edges sit in the bed where asked: no quiet is waited for.
    assert_eq!(trimmed["exact"], true, "{trimmed}");
    assert!(!r["review"].as_array().unwrap().iter().any(|x| x["why"].as_str().unwrap().contains("no word explains")), "{r}");
}

/// minPiece: a piece shorter than it, left between a pause trim and a word
/// cut, keeps the pause beside it instead (folded), so no fragment plays
/// alone; minPiece: false leaves both cuts.
#[test]
fn a_short_piece_between_cuts_keeps_the_pause_beside_it() {
    // "It is simple." (11–13) sits between the 0.5 s pause after "people."
    // and the cut of "Work hard," (14–15).
    let run = |options: &str| {
        let f = Fixture::new();
        f.script(
            &talk(),
            &format!("return await pm.timeline.tighten(pm.ids.layer(\"clip\"), {{ transcript: {{ words }}, deadAir: 0.3, cuts: [{{ from: 14, to: 15, kind: \"aside\", reason: \"aside\" }}]{options} }});"),
        )
    };
    let folded = run(", minPiece: 1.5");
    let f = folded["folded"].as_array().unwrap();
    assert_eq!(f.len(), 1, "{folded}");
    assert_eq!(f[0]["text"], "It is simple.", "{folded}");
    assert!(num(&f[0]["piece"]) < 1.5, "{folded}");
    assert!(!ranges(&folded).iter().any(|c| c["before"] == "rich asking people."), "{folded}");
    assert!(folded["summary"].as_str().unwrap().contains("folded"), "{folded}");
    let kept = run(", minPiece: false");
    assert_eq!(kept["folded"], json!([]), "{kept}");
    assert!(ranges(&kept).iter().any(|c| c["before"] == "rich asking people."), "{kept}");
}

/// w249: a short piece that needs only a little more air to reach minPiece
/// gets it from the pause beside it, trimmed less (`trimmedLess`), instead of
/// keeping the whole pause: reels kept every such pause whole (0.2–0.5 s).
#[test]
fn a_short_piece_takes_only_the_air_it_needs_from_the_pause_beside_it() {
    let run = |options: &str| {
        let f = Fixture::new();
        f.script(
            &talk(),
            &format!("return await pm.timeline.tighten(pm.ids.layer(\"clip\"), {{ transcript: {{ words }}, deadAir: 0.3, cuts: [{{ from: 14, to: 15, kind: \"aside\", reason: \"aside\" }}]{options} }});"),
        )
    };
    let piece = num(&run(", minPiece: 1.5")["folded"][0]["piece"]);
    let r = run(&format!(", minPiece: {}", piece + 0.1));
    let f = r["folded"].as_array().unwrap();
    assert_eq!(f.len(), 1, "{r}");
    assert!((num(&f[0]["trimmedLess"]) - 0.1).abs() < 0.01, "{r}");
    // The pause after "people." is still trimmed, by 0.1 s less.
    assert!(ranges(&r).iter().any(|c| c["before"] == "rich asking people."), "{r}");
    assert!(r["summary"].as_str().unwrap().contains("a little more air"), "{r}");
}

/// What the gate saw and how it answers: records each call's notes, holds
/// a filler's start edge where it runs into the word before it (with the
/// lowest point there), and otherwise moves a start edge 0.6 s later.
struct Gate {
    notes: Mutex<Vec<Value>>,
    hold: bool,
}
impl pm_mcp::services::Speech for Gate {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, _: &Value) -> pm_mcp::Result<Value> {
        Err(pm_mcp::Error::invalid("no transcription in this test"))
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        self.notes.lock().unwrap().push(args["notes"].clone());
        let (mut kept, mut held) = (vec![], vec![]);
        for r in args["ranges"].as_array()? {
            let (a, b) = (r[0].as_f64()?, r[1].as_f64()?);
            if self.hold {
                held.push(json!({"range": r, "edge": "start", "at": a, "sounding": "“It” and “is” where they run together", "db": -21.0,
                    "quietBefore": a - 0.3, "quietAfter": b + 0.2, "dip": {"at": a + 0.01, "db": -31.0, "belowDb": 4.2}, "note": "held for the test"}));
            } else {
                kept.push(json!([a + 0.6, b]));
            }
        }
        Some(json!({"ranges": kept, "snapped": [], "held": held}))
    }
}

/// A filler held where it runs into the word before it comes back with what
/// to do instead: cut exactly at the lowest point (with its measurement and
/// composition time now), or take that word too ("It is").
#[test]
fn a_held_filler_offers_its_dip_and_the_word_it_runs_into() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Gate { notes: Mutex::new(vec![]), hold: true }));
    let r = f.script(
        &talk(),
        "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, cuts: [{ from: 12, to: 12, kind: \"filler\", reason: \"is\" }] });",
    );
    let item = &r["review"][0];
    assert_eq!(item["edges"][0]["dip"]["db"], -31.0, "{r}");
    let options = item["options"].as_array().unwrap();
    assert!(options[0]["exact"] == true && options[0]["now"][0].is_number(), "{r}");
    // "It" is a word to keep: offered to go with the filler all the same,
    // said so (w233; w227 never offered it).
    assert_eq!(options.len(), 2, "{r}");
    assert!(options[1]["note"].as_str().unwrap().contains("\"It\""), "{r}");
    assert_eq!(options[1]["held"], item["held"], "{r}");
    // The held cut stays in the project, with its options, until settled.
    let held = f.script(&talk(), "return await pm.cuts.held();");
    assert_eq!(held[0]["id"], item["held"], "{held}");
    assert_eq!(held[0]["options"].as_array().unwrap().len(), 2, "{held}");
    // "and" is a word that may go with it.
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Gate { notes: Mutex::new(vec![]), hold: true }));
    let words = json!([{"text":"Do","start":1.0,"end":1.2},{"text":"and","start":1.25,"end":1.4},{"text":"um","start":1.42,"end":1.7},{"text":"go.","start":1.9,"end":2.3}]);
    let r = f.script(&words, "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, cuts: [{ from: 2, to: 2, kind: \"filler\", reason: \"um\" }] });");
    let options = r["review"][0]["options"].as_array().unwrap();
    assert_eq!(options[1]["take"], "and um", "{r}");
    assert_eq!(options[1]["cut"]["from"], 1, "{r}");
    assert_eq!(options[1]["cut"]["to"], 2, "{r}");
}

/// A gate that holds the start edge of every range where its lowest point
/// is 1.6 dB louder than the speech (w227: "Okay," before "bye").
struct LoudDip;
impl pm_mcp::services::Speech for LoudDip {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, _: &Value) -> pm_mcp::Result<Value> {
        Err(pm_mcp::Error::invalid("no transcription in this test"))
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        let held: Vec<Value> = args["ranges"].as_array()?.iter().map(|r| {
            let (a, b) = (r[0].as_f64().unwrap(), r[1].as_f64().unwrap());
            json!({"range": r, "edge": "start", "at": a, "sounding": "“guess.” and “Okay,” where they run together", "db": -34.0,
                "quietBefore": a - 0.4, "quietAfter": b + 0.1, "dip": {"at": a + 0.03, "db": -36.3, "belowDb": -1.6}, "note": "held for the test."})
        }).collect();
        Some(json!({"ranges": [], "snapped": [], "held": held}))
    }
}
/// LoudDip, with a boundary by sound where the words meet (w244: the gate
/// measures one where the voice dips or turns into a hiss).
struct LoudDipBoundary;
impl pm_mcp::services::Speech for LoudDipBoundary {
    fn transcribe(&self, f: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        LoudDip.transcribe(f, args)
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, f: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        let mut v = LoudDip.gate_cut(f, args)?;
        for h in v["held"].as_array_mut()? {
            let at = h["at"].as_f64()?;
            h["boundary"] = json!({"at": at + 0.02, "by": "brightness", "strength": 5.2});
        }
        Some(v)
    }
}

/// w227: a held filler whose lowest point is louder than the speech and
/// whose neighbour is a word to keep says plainly there is no clean cut; its
/// only option takes that word too, said so (w233).
#[test]
fn a_held_filler_with_no_clean_edge_says_so_plainly() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(LoudDip));
    let words = json!([{"text":"I","start":1.0,"end":1.1},{"text":"guess.","start":1.2,"end":1.54},{"text":"Okay,","start":1.58,"end":1.64},{"text":"bye.","start":2.35,"end":2.68}]);
    let r = f.script(&words, "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, cuts: [{ from: 2, to: 2, kind: \"filler\", reason: \"Okay\" }] });");
    let item = &r["review"][0];
    let options = item["options"].as_array().unwrap();
    // w244: the words run straight together (no boundary by sound, as
    // IMG_6254's "but um" and "for like"): no option keeps "guess.", and the
    // review says why. Its only option takes it too.
    assert_eq!(options.len(), 1, "{r}");
    assert!(options[0]["note"].as_str().unwrap().contains("guess.") && options[0]["cut"].is_object(), "{r}");
    let why = item["why"].as_str().unwrap();
    assert!(why.contains("No clean cut") && why.contains("1.6 dB louder") && why.contains("\"guess.\"") && why.contains("runs straight into"), "{why}");
    // Where the sound changes between them, keeping "guess." is offered:
    // cut at that boundary, crossfaded (last, and not `exact`).
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(LoudDipBoundary));
    let r = f.script(&words, "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, cuts: [{ from: 2, to: 2, kind: \"filler\", reason: \"Okay\" }] });");
    let item = &r["review"][0];
    let options = item["options"].as_array().unwrap();
    assert_eq!(options.len(), 2, "{r}");
    assert!(options[1]["exact"].is_null() && options[1]["fade"] == 0.03 && options[1]["keeps"] == "guess." && options[1]["fadeEdge"] == "start", "{r}");
    assert_eq!(options[1]["boundary"]["by"], "brightness", "{r}");
    // It cuts from the boundary, not the midpoint between the words.
    let b = options[1]["boundary"]["at"].as_f64().unwrap();
    assert!((options[1]["source"][0].as_f64().unwrap() - b).abs() < 1e-6, "{r}");
    assert!(item["why"].as_str().unwrap().contains("crossfaded"), "{r}");
}

/// LoudDip, with listening that hears every join `verdict`.
struct LoudDipHeard {
    verdict: &'static str,
}
impl pm_mcp::services::Speech for LoudDipHeard {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        match args["perceive"].as_str() {
            Some("joins") => Ok(json!({"joins": args["at"].as_array().into_iter().flatten().map(|t| json!({"at": t, "problems": [], "listen": {"verdict": self.verdict}})).collect::<Vec<_>>()})),
            _ => Err(pm_mcp::Error::invalid("no transcription in this test")),
        }
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, f: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        if args["notes"].as_array().is_some_and(|n| n.iter().all(|x| x["exact"] == true)) {
            return Some(json!({"ranges": args["ranges"].clone(), "snapped": [], "held": []}));
        }
        LoudDipBoundary.gate_cut(f, args)
    }
}

/// w241: the keep-the-neighbour option applies as a crossfaded exact cut
/// and is listened to: heard clean it stays and settles the held cut;
/// heard clipped it is put back and the held cut stays.
#[test]
fn a_crossfaded_held_option_is_heard_before_it_stays() {
    let run = |verdict: &'static str| {
        let f = Fixture::new();
        f.host.lock().unwrap().speech = Some(Arc::new(LoudDipHeard { verdict }));
        let words = json!([{"text":"I","start":1.0,"end":1.1},{"text":"guess.","start":1.2,"end":1.54},{"text":"Okay,","start":1.58,"end":1.64},{"text":"bye.","start":2.35,"end":2.68}]);
        f.script(&words, "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, cuts: [{ from: 2, to: 2, kind: \"filler\", reason: \"Okay\" }] });\n\
            const opt = (await pm.cuts.held())[0].options!.find((o) => o.fade)!;\n\
            const a = await pm.cuts.apply(opt);\n\
            return { a, cuts: (await pm.cuts.list()).length, held: (await pm.cuts.held()).length } as unknown as Json;")
    };
    let r = run("clean");
    assert_eq!(r["a"]["applied"], true, "{r}");
    assert_eq!(r["a"]["heard"], "clean", "{r}");
    assert_eq!((r["cuts"].as_u64(), r["held"].as_u64()), (Some(1), Some(0)), "{r}");
    let r = run("clipped:guess.");
    assert_eq!(r["a"]["applied"], false, "{r}");
    assert!(r["a"]["why"].as_str().unwrap().contains("put back"), "{r}");
    assert_eq!((r["cuts"].as_u64(), r["held"].as_u64()), (Some(0), Some(1)), "{r}");
    // w244: the filler still heard at the join (a scrap of it left) puts it
    // back too, said so.
    let r = run("left:Okay,");
    assert_eq!(r["a"]["applied"], false, "{r}");
    assert!(r["a"]["why"].as_str().unwrap().contains("still playing \"Okay,\""), "{r}");
    assert_eq!((r["cuts"].as_u64(), r["held"].as_u64()), (Some(0), Some(1)), "{r}");
    // Any other verdict stays, with a warning; clean has none.
    let r = run("breath-cut");
    assert_eq!((r["a"]["applied"].as_bool(), r["a"]["heard"].as_str()), (Some(true), Some("breath-cut")), "{r}");
    assert!(r["a"]["warning"].as_str().unwrap().contains("breath-cut"), "{r}");
    let r = run("clean");
    assert!(r["a"]["warning"].is_null(), "{r}");
}

/// A gate that cuts every range where asked and records the notes.
struct Notes(Mutex<Vec<Value>>);
impl pm_mcp::services::Speech for Notes {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, _: &Value) -> pm_mcp::Result<Value> {
        Err(pm_mcp::Error::invalid("no transcription in this test"))
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        self.0.lock().unwrap().push(args["notes"].clone());
        Some(json!({"ranges": args["ranges"].clone(), "snapped": [], "held": []}))
    }
}

/// w227: a pause given its own leave keeps that air: no breath move goes
/// with it to the gate (the air it takes came out 0.16 s of an asked 0.35 s);
/// dead air trimmed by default still takes a breath whole.
#[test]
fn a_pause_given_its_leave_keeps_it() {
    let f = Fixture::new();
    let gate = Arc::new(Notes(Mutex::new(vec![])));
    f.host.lock().unwrap().speech = Some(gate.clone());
    let r = f.script(&talk(), "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: 1.2, minPiece: false, pauses: [{ after: 10, leave: 0.35, reason: \"a beat\" }] });");
    let notes = gate.0.lock().unwrap()[0].clone();
    let by_reason = |x: &str| notes.as_array().unwrap().iter().find(|n| n["reason"].as_str().is_some_and(|r| r.contains(x))).cloned().unwrap_or_else(|| panic!("{notes}"));
    assert!(by_reason("a beat").get("breaths").is_none(), "{notes}");
    assert_eq!(by_reason("dead air")["breaths"], "take", "{notes}");
    let beat = ranges(&r).into_iter().find(|c| c["reason"] == "a beat").unwrap();
    assert!((num(&beat["left"]) - 0.35).abs() < 0.035, "{beat}");
}

/// w227: "Like" left alone between a pause trim and a restart cut, with no
/// pause of its own to keep (its gap is dead air), goes with the cut: one
/// range, reported as folded.
#[test]
fn a_stranded_piece_with_nothing_worth_keeping_goes_with_the_cut() {
    let f = Fixture::new();
    let words = json!([
        {"text":"Do","start":1.0,"end":1.2},{"text":"you","start":1.25,"end":1.4},{"text":"know?","start":1.45,"end":1.7},
        {"text":"Like","start":3.0,"end":3.25},{"text":"I","start":3.3,"end":3.4},{"text":"actually","start":3.45,"end":3.9},
        {"text":"I've","start":4.6,"end":4.8},{"text":"read","start":4.85,"end":5.1},{"text":"now.","start":5.15,"end":5.6}]);
    let r = f.script(&words, "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, cuts: [{ from: 4, to: 5, kind: \"retake\", reason: \"false start\" }] });\n\
         return { ...t, heard: (await pm.timeline.transcript()).text };");
    let folded = r["folded"].as_array().unwrap();
    assert_eq!(folded.len(), 1, "{r}");
    assert_eq!(folded[0]["text"], "Like", "{r}");
    assert_eq!(folded[0]["cut"], true, "{r}");
    let cut = ranges(&r);
    let c = cut.iter().find(|c| c["text"].as_str().is_some_and(|t| t.contains("Like"))).unwrap_or_else(|| panic!("{r}"));
    assert_eq!(c["words"], json!([3, 5]), "{r}");
    assert!(c["parts"].as_array().unwrap().iter().any(|p| p["kind"] == "filler" && p["words"] == "Like"), "{r}");
    assert!(!r["heard"].as_str().unwrap().contains("Like"), "{r}");
    assert!(r["summary"].as_str().unwrap().contains("\"Like\""), "{r}");
}

/// w227: a cut whose filler is timed onto the quiet tail of the word before
/// it ("Um" 65.08–65.12 after "crazy.") and whose edge the gate placed after
/// it says the word still plays by its times, and that none of it sounds.
#[test]
fn a_named_word_left_on_quiet_is_reported_with_no_sound() {
    let words = [("which", 1.0, 1.3), ("is", 1.35, 1.5), ("crazy.", 1.55, 2.0), ("Um", 2.02, 2.06), ("anyways,", 2.5, 3.0), ("if", 3.6, 3.7), ("you", 3.75, 3.9), ("want.", 3.95, 4.4)];
    let voice: Vec<(f64, f64, f32)> = words.iter().filter(|w| w.0 != "Um").map(|(_, a, b)| (*a, *b, -20.)).collect();
    let f = measured(Heard { voice });
    let gate = Arc::new(Gate { notes: Mutex::new(vec![]), hold: false });
    f.host.lock().unwrap().speech = Some(gate);
    let words = json!(words.iter().map(|(t, s, e)| json!({"text":t,"start":s,"end":e})).collect::<Vec<_>>());
    let r = f.script(&words, "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, cuts: [{ from: 3, to: 4, kind: \"filler\", reason: \"Um anyways\" }] });\n\
         return { ...t, heard: (await pm.timeline.transcript()).words.map((w) => w.text) };");
    let c = &ranges(&r)[0];
    assert_eq!(c["keptWords"]["words"], json!([3]), "{r}");
    assert_eq!(c["keptWords"]["sounding"], json!([]), "{r}");
    assert!(c["keptWords"]["note"].as_str().unwrap().contains("no sound at speaking level"), "{r}");
    assert!(!r["review"].as_array().unwrap().iter().any(|x| x["keptWords"].is_object()), "{r}");
    assert!(r["summary"].as_str().unwrap().contains("\"Um\" (no sound at speaking level)"), "{r}");
}

/// w227: pm.cuts.adjust nudges one cut's edge in place (no restore and
/// redo by hand), and pm.timeline.toComposition / toSource map media time
/// to the edit and back after the cuts.
#[test]
fn a_cut_is_adjusted_in_place_and_times_map_through_the_cuts() {
    let f = Fixture::new();
    let r = f.script(
        &talk(),
        "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, minPiece: false, cuts: [{ from: 6, to: 8, kind: \"retake\", reason: \"retake\" }] });\n\
         const before = await pm.cuts.list();\n\
         const a = await pm.cuts.adjust(before[0].id, { inEdge: -0.1 });\n\
         const after = await pm.cuts.list();\n\
         const at = pm.timeline.toComposition(5.0)!;\n\
         return { before, a, after, duration: t.duration, now: (await pm.compositions.list())[0].duration,\n\
           asking: [at, pm.timeline.toSource(at), pm.timeline.toComposition(1.0)],\n\
           gone: pm.timeline.toComposition(4.2), gap: pm.timeline.toSource(999) };",
    );
    assert_eq!(r["a"]["adjusted"], true, "{r}");
    assert_eq!(r["after"].as_array().unwrap().len(), 1, "{r}");
    let (was, now) = (num(&r["before"][0]["source"][1]), num(&r["after"][0]["source"][1]));
    assert!(was - now > 0.06 && was - now < 0.14, "{r}");
    assert!(num(&r["now"]) > num(&r["duration"]) + 0.06, "{r}");
    let a = &r["asking"];
    assert!((num(&a[1]["source"]) - 5.0).abs() < 1e-3, "{r}");
    // Before the cut, composition = source − 0.5; after it, less what it removed.
    assert!((num(&a[2]) - 0.5).abs() < 1e-3, "{r}");
    let removed = num(&r["after"][0]["length"]);
    assert!((num(&a[0]) - (4.5 - removed)).abs() < 1e-3, "{r}");
    assert_eq!(r["gone"], Value::Null, "{r}");
    assert_eq!(r["gap"], Value::Null, "{r}");
}

/// The gate hears which words each cut names (it never moves an edge past
/// them) and how to treat a breath at the join; a cut that still plays a
/// word it named says exactly which.
#[test]
fn a_cut_names_its_words_to_the_gate_and_reports_any_it_kept() {
    let f = Fixture::new();
    let gate = Arc::new(Gate { notes: Mutex::new(vec![]), hold: false });
    f.host.lock().unwrap().speech = Some(gate.clone());
    let r = f.script(
        &talk(),
        "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, cuts: [{ from: 11, to: 12, kind: \"filler\", reason: \"It is\" }] });",
    );
    let notes = gate.notes.lock().unwrap()[0].clone();
    // "It" starts at source 6.40 s: composition 5.90 s.
    assert!((num(&notes[0]["named"][0]) - 5.9).abs() < 1e-6, "{notes}");
    assert!((num(&notes[0]["named"][1]) - 6.25).abs() < 1e-6, "{notes}");
    assert_eq!(notes[0]["breaths"], "take", "{notes}");
    let c = &ranges(&r)[0];
    assert_eq!(c["keptWords"]["words"], json!([11]), "{r}");
    assert_eq!(c["keptWords"]["text"], "It", "{r}");
    assert!(r["review"].as_array().unwrap().iter().any(|x| x["why"].as_str().unwrap().contains("kept \"It\"")), "{r}");
    // breaths: false sends none.
    let f = Fixture::new();
    let gate = Arc::new(Gate { notes: Mutex::new(vec![]), hold: false });
    f.host.lock().unwrap().speech = Some(gate.clone());
    f.script(&talk(), "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, breaths: false, cuts: [{ from: 11, to: 12, kind: \"filler\", reason: \"It is\" }] });");
    assert!(gate.notes.lock().unwrap()[0][0].get("breaths").is_none());
}

/// pm.cuts.list says which pieces each cut joins, and `approved` (false
/// until the person approves it) replaces the misleading `kept`.
#[test]
fn the_cut_list_names_the_pieces_each_cut_joins() {
    let f = Fixture::new();
    let r = f.script(
        &talk(),
        "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, minPiece: false, cuts: [{ from: 6, to: 8, kind: \"retake\", reason: \"retake\" }] });\n\
         const pieces = (await pm.layers.list({ type: \"video\" })).sort((a, b) => a.start - b.start).map((l) => l.id);\n\
         return { pieces, cuts: await pm.cuts.list() };",
    );
    let c = &r["cuts"][0];
    assert_eq!(c["joins"]["out"], r["pieces"][0], "{r}");
    assert_eq!(c["joins"]["in"], r["pieces"][1], "{r}");
    assert_eq!(c["approved"], false, "{r}");
    assert!(c.get("kept").is_none(), "{r}");
}

/// pm.timeline.transcript reads the edit as heard: the words that still play,
/// in playback order, in composition time.
#[test]
fn the_edits_own_transcript_reads_what_plays() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Dialogue { transcript: talk(), read: talk(), gaps: json!([]) }));
    f.sounding();
    let r = f.script(
        &json!([]),
        "await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: false, minPiece: false, cuts: [{ from: 6, to: 8, kind: \"retake\", reason: \"retake\" }] });\n\
         return await pm.timeline.transcript();",
    );
    let text = r["text"].as_str().unwrap();
    assert!(text.starts_with("Do you know who I am? asking people."), "{r}");
    assert!(!text.contains("rich"), "{r}");
    let words = r["words"].as_array().unwrap();
    assert_eq!(words[0]["start"], 0.5, "{r}");
    assert_eq!(words[6]["text"], "asking", "{r}");
    assert_eq!(words[6]["index"], 9, "{r}");
    assert!(num(&words[6]["start"]) < 4.0, "{r}");
    for pair in words.windows(2) {
        assert!(num(&pair[0]["start"]) <= num(&pair[1]["start"]), "{r}");
    }
}

/// The picture either side of a seam, as the engine compares it.
struct Picture {
    change: f64,
}
/// The picture with a face either side of each cut: the face before at
/// x 0.40–0.60, the one after moved `face` of its width to the right (w236).
struct Faces {
    change: f64,
    face: f64,
}
impl pm_mcp::EngineHook for Faces {
    fn capture(&self, _: &pm_mcp::CaptureRequest) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn resolve_media(&self, r: &pm_mcp::services::MediaRequest) -> pm_mcp::Result<pm_mcp::media_tools::MediaSource> {
        Picture { change: self.change }.resolve_media(r)
    }
    fn probe(&self, r: &pm_mcp::services::MediaRequest, m: &pm_mcp::media_tools::MediaSource) -> pm_mcp::Result<pm_mcp::media_tools::Probe> {
        Picture { change: self.change }.probe(r, m)
    }
    fn compare_frames(&self, r: &pm_mcp::media_tools::CompareRequest) -> pm_mcp::Result<Vec<f64>> {
        Ok(r.pairs.iter().map(|_| self.change).collect())
    }
    fn compare_pictures(&self, r: &pm_mcp::media_tools::CompareRequest) -> pm_mcp::Result<Vec<pm_mcp::media_tools::PictureCompare>> {
        let dx = self.face * 0.2;
        Ok(r.pairs.iter().map(|_| pm_mcp::media_tools::PictureCompare {
            change: self.change,
            shift: Some(0.),
            faces: [vec![[0.4, 0.2, 0.6, 0.35]], vec![[0.4 + dx, 0.2, 0.6 + dx, 0.35]]],
        }).collect())
    }
}
impl pm_mcp::EngineHook for Picture {
    fn capture(&self, _: &pm_mcp::CaptureRequest) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn resolve_media(&self, _: &pm_mcp::services::MediaRequest) -> pm_mcp::Result<pm_mcp::media_tools::MediaSource> {
        Ok(pm_mcp::media_tools::MediaSource { asset: json!({"id":"a","name":"Synthetic talk","kind":"video"}), duration: Some(60.), proxy: false, layer: None })
    }
    fn probe(&self, _: &pm_mcp::services::MediaRequest, _: &pm_mcp::media_tools::MediaSource) -> pm_mcp::Result<pm_mcp::media_tools::Probe> {
        Ok(pm_mcp::media_tools::Probe { format: Some("mov/mp4".into()), duration: Some(60.), start: 0., bitrate_kbps: None,
            video: vec![json!({"index":0,"codec":"h264","width":1080,"height":1920,"fps":30})], audio: vec![], other_streams: 0 })
    }
    fn compare_frames(&self, r: &pm_mcp::media_tools::CompareRequest) -> pm_mcp::Result<Vec<f64>> {
        Ok(r.pairs.iter().map(|_| self.change).collect())
    }
}

/// Jump cuts come from the picture: a still shot (a ceiling) hides every
/// seam, a subject that moves across one shows it.
#[test]
fn jump_cuts_are_the_seams_where_the_picture_moves() {
    let jumps = |change: f64| {
        let f = Fixture::new();
        f.host.lock().unwrap().engine = Some(Arc::new(Picture { change }));
        let r = f.script(
            &talk(),
            "await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: 0.85, audio: false, jumpCuts: false });\n\
             return (await pm.review({ frames: false, transcript: false, loudness: false })).findings.filter((f) => f.kind === 'jump-cut');",
        );
        r.as_array().unwrap().clone()
    };
    assert_eq!(jumps(0.002), Vec::<Value>::new());
    let moved = jumps(0.08);
    assert_eq!(moved.len(), 2, "{moved:?}");
    assert!(moved[0]["message"].as_str().unwrap().contains("picture moves"), "{moved:?}");
}

/// Captions the edit as it plays: generate with fromEdit asks for the kept
/// words of every piece (no clips, nothing to transcribe) and the cues land
/// as one captions layer; replace and maxWords go along.
struct Captioner {
    asked: Mutex<Vec<Value>>,
}
impl pm_mcp::services::Speech for Captioner {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, _: &Value) -> pm_mcp::Result<Value> {
        Err(pm_mcp::Error::invalid("no transcription in this test"))
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, args: &Value, _: u32) -> pm_mcp::Result<Value> {
        self.asked.lock().unwrap().push(args.clone());
        Ok(json!({"status":"done","cues":1,"language":null,"command":{"type":"add_captions","id":"Lcaps","name":"Captions","from":0,
            "cues":[{"id":"cue1","start":0.5,"end":1.2,"text":"Do you know"}]}}))
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
}
#[test]
fn captions_from_the_edit_need_no_clips_or_remapping() {
    let f = Fixture::new();
    let speech = Arc::new(Captioner { asked: Mutex::new(vec![]) });
    f.host.lock().unwrap().speech = Some(speech.clone());
    let r = f.script(
        &json!([]),
        "return await pm.captions.generate([], { fromEdit: true, style: \"pop\", maxWords: 3, replace: { \"power move\": \"Powermove\" } });",
    );
    assert_eq!(r["layer"], "Lcaps", "{r}");
    let asked = speech.asked.lock().unwrap()[0].clone();
    assert_eq!(asked["fromEdit"], true, "{asked}");
    assert!(asked.get("layerIds").is_none(), "{asked}");
    assert_eq!(asked["maxWords"], 3, "{asked}");
    assert_eq!(asked["replace"]["power move"], "Powermove", "{asked}");
    assert!(f.layers().iter().any(|l| l["id"] == "Lcaps" && l["type"] == "captions"));
}

/// With the dialogue read's words, a gap under deadAir is never cut as a
/// pause, even where the measured sound sits inside the words' timing (a
/// music bed or a soft tail): those words are not shrunk to it. Each note
/// tells the gate the kept words either side.
#[test]
fn a_gap_under_dead_air_is_never_cut_by_the_dialogue_words() {
    // The voice sounds 0.12 s inside each word's timing: shrunk to it, the
    // 0.5 s gap after "people." would read as 0.74 s.
    let voice: Vec<(f64, f64, f32)> = talk()
        .as_array()
        .unwrap()
        .iter()
        .map(|w| (num(&w["start"]) + 0.12, num(&w["end"]) - 0.12, -20.))
        .collect();
    let f = measured(Heard { voice });
    f.host.lock().unwrap().speech = Some(Arc::new(Dialogue { transcript: talk(), read: talk(), gaps: json!([]) }));
    let r = f.script(&json!([]), "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: 0.55, minPiece: false });");
    assert!(!ranges(&r).iter().any(|c| c["before"].as_str().is_some_and(|b| b.ends_with("people."))), "{r}");
    // The 1.5 s gap after "am?" is cut, by the read's own word edges.
    let first = ranges(&r).into_iter().find(|c| c["before"].as_str().is_some_and(|b| b.ends_with("am?"))).expect("1.5 s gap cut");
    assert!(num(&first["source"][0]) >= 2.5 - 1e-6 && num(&first["source"][1]) <= 4.0 + 1e-6, "{first}");
    // The gate hears where the kept words end and start.
    let f = Fixture::new();
    let gate = Arc::new(Gate { notes: Mutex::new(vec![]), hold: true });
    f.host.lock().unwrap().speech = Some(gate.clone());
    f.script(&talk(), "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, cuts: [{ from: 12, to: 12, kind: \"filler\", reason: \"is\" }] });");
    let notes = gate.notes.lock().unwrap()[0].clone();
    // "It" ends at source 6.55 (composition 6.05), "simple." starts at 6.80 (6.30).
    assert!((num(&notes[0]["keep"][0]) - 6.05).abs() < 1e-6 && (num(&notes[0]["keep"][1]) - 6.3).abs() < 1e-6, "{notes}");
}

/// A gate that joins the first range on the same word (as the app's does for
/// "that that") and holds the second with a same-word miss.
struct SameGate;
impl pm_mcp::services::Speech for SameGate {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, _: &Value) -> pm_mcp::Result<Value> {
        Err(pm_mcp::Error::invalid("no transcription in this test"))
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        let ranges = args["ranges"].as_array()?;
        let (a, b) = (ranges[0][0].as_f64()?, ranges[0][1].as_f64()?);
        let (x, y) = ((a * 30.).round() / 30., b + 0.0123);
        let found = json!({"word": "is", "r": 0.83, "offset": y - x});
        let mut held = vec![];
        if let Some(r) = ranges.get(1) {
            held.push(json!({"range": r, "edge": "start", "at": r[0], "sounding": "“is”", "db": -20.0, "quietBefore": null, "quietAfter": null,
                "note": "held for the test", "sameWord": {"word": "it", "r": 0.31, "offset": 0.2, "note": "“it” is said twice, but the two deliveries don't match on their sound (r 0.31 under 0.6), so no same-word join was made."}}));
        }
        Some(json!({"ranges": [[x, y]], "snapped": [], "held": held, "edges": [],
            "tight": [{"at": y, "crossfade": 0.008, "dipDb": null, "belowDb": null, "sameWord": found}],
            "sameWord": [{"range": ranges[0], "to": [x, y], "crossfade": 0.008, "word": "is", "r": 0.83, "offset": y - x, "note": "joined for the test"}]}))
    }
}

/// A restart said on the same word with no quiet between, joined on that
/// word by the gate, comes back as `sameWord` on its range (and in the
/// summary and the cut's record, crossfaded); one whose deliveries don't
/// match goes to review saying so.
#[test]
fn a_same_word_join_is_reported_on_its_range_and_a_miss_in_review() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(SameGate));
    let r = f.script(
        &talk(),
        "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, minPiece: false, cuts: [{ from: 6, to: 8, kind: \"retake\", reason: \"said again\" }, { from: 12, to: 12, kind: \"retake\", reason: \"said again\" }] });\n\
         return { t, cuts: await pm.cuts.list() };",
    );
    let t = &r["t"];
    let c = &t["ranges"][0];
    assert_eq!(c["sameWord"]["word"], "is", "{t}");
    assert_eq!(c["sameWord"]["r"], 0.83, "{t}");
    assert!(t["summary"].as_str().unwrap().contains("joined on that word (sameWord)"), "{t}");
    let miss = t["review"].as_array().unwrap().iter().find(|x| x["sameWord"].is_object()).expect("miss in review");
    assert_eq!(miss["sameWord"]["capable"], false, "{t}");
    assert!(miss["why"].as_str().unwrap().contains("don't match on their sound"), "{t}");
    assert_eq!(r["cuts"][0]["sameWord"]["word"], "is", "{r}");
}

/// SameGate with a dialogue read (so tighten works on the gate's words) and
/// listening that answers every join asked about with `verdict`.
struct HeardSame {
    verdict: &'static str,
    asked: Mutex<Vec<Value>>,
}
impl pm_mcp::services::Speech for HeardSame {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        match args["perceive"].as_str() {
            Some("dialogue") => Ok(json!({"words": talk().as_array().unwrap().iter().map(|w| json!([w["text"], w["start"], w["end"]])).collect::<Vec<_>>(), "gaps": []})),
            Some("joins") => {
                self.asked.lock().unwrap().push(args.clone());
                let joins: Vec<Value> = args["at"].as_array().into_iter().flatten()
                    .map(|t| json!({"at": t, "problems": [], "listen": {"verdict": self.verdict, "heard": "it is is simple"}})).collect();
                Ok(json!({"joins": joins}))
            }
            _ => Err(pm_mcp::Error::invalid("no transcription in this test")),
        }
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, f: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        SameGate.gate_cut(f, args)
    }
}

/// w227: a same-word join is listened to before it is kept: one that
/// doesn't sound clean is put back and goes to review; a clean one stays,
/// with what was heard on its range.
#[test]
fn a_same_word_join_is_heard_before_it_is_kept() {
    let run = |verdict: &'static str| {
        let f = Fixture::new();
        let speech = Arc::new(HeardSame { verdict, asked: Mutex::new(vec![]) });
        f.host.lock().unwrap().speech = Some(speech.clone());
        let r = f.script(
            &json!([]),
            "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: false, minPiece: false, cuts: [{ from: 6, to: 8, kind: \"retake\", reason: \"said again\" }] });\n\
             return { t, cuts: await pm.cuts.list(), duration: (await pm.compositions.list())[0].duration };",
        );
        // Listening's own calls (the join read after the cuts reads the
        // sound at each join without listening).
        let asked: Vec<Value> = speech.asked.lock().unwrap().iter().filter(|a| a["listen"] == true).cloned().collect();
        (r, asked)
    };
    let (kept, asked) = run("clean");
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0]["listen"], true);
    assert_eq!(kept["t"]["ranges"][0]["sameWord"]["heard"], "clean", "{kept}");
    assert_eq!(kept["cuts"].as_array().unwrap().len(), 1, "{kept}");
    let (back, _) = run("clipped:is");
    assert!(back["t"]["ranges"].as_array().unwrap().is_empty(), "{back}");
    assert!(back["cuts"].as_array().unwrap().is_empty(), "{back}");
    assert_eq!(back["t"]["cutIds"], json!([]), "{back}");
    assert!((num(&back["duration"]) - 11.5).abs() < 1e-6, "{back}");
    let why = back["t"]["review"][0]["why"].as_str().unwrap();
    assert!(why.contains("didn't sound clean by ear (clipped:is"), "{why}");
}

/// A dialogue read with a 40 ms "Um" timed onto the tail of "crazy." and
/// listening that hears the window around the composition's first join
/// without it.
struct Listened;
fn listened_words() -> Value {
    json!([["which", 1.0, 1.3], ["is", 1.35, 1.5], ["crazy.", 1.55, 2.0], ["Um", 2.02, 2.06], ["anyways,", 2.5, 3.0], ["if", 3.6, 3.7], ["you", 3.75, 3.9], ["want.", 3.95, 4.4], ["So", 5.5, 5.7], ["go.", 5.75, 6.1]])
}
impl pm_mcp::services::Speech for Listened {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        match args["perceive"].as_str() {
            Some("dialogue") => Ok(json!({"words": listened_words(), "gaps": []})),
            Some("joins") => Ok(json!({"joins": [{"at": 1.9, "problems": [], "outWords": "crazy. Um", "inWords": "if you want.",
                "listen": {"verdict": "clean", "window": [0.4, 3.3], "heard": "which is crazy. If you want.", "expected": "which is crazy. Um if you want."}}],
                "listened": {"joins": 1, "verdicts": {"clean": 1}, "reused": 0}})),
            _ => Err(pm_mcp::Error::invalid("no transcription in this test")),
        }
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
}

/// w227: the edit's transcript agrees with listening: a 40 ms "Um" the last
/// listening pass didn't hear at its join is left out of the text (heard:
/// false, in unheard); before any listening, and once the cuts change, it
/// reads as the transcript has it.
#[test]
fn the_edit_transcript_leaves_out_a_word_listening_did_not_hear() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Listened));
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[{"type":"set_content","target":"clip","patch":{"embeddedAudio":true}}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    let r = f.script(
        &json!([]),
        "await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: false, minPiece: false, listen: false, cuts: [{ from: 4, to: 4, kind: \"filler\", reason: \"anyways\" }] });\n\
         const before = await pm.timeline.transcript();\n\
         await pm.review({ listen: true, frames: false, loudness: false });\n\
         const after = await pm.timeline.transcript();\n\
         await pm.timeline.rippleDelete({ start: 4.8, end: 5.0, kind: \"pause\", reason: \"air\" });\n\
         const changed = await pm.timeline.transcript();\n\
         return { before: before.text, after: after.text, unheard: after.unheard ?? [], um: after.words.find((w) => w.text === \"Um\"), changed: changed.text };",
    );
    assert!(r["before"].as_str().unwrap().contains("crazy. Um"), "{r}");
    // w230: a word in the kept audio stays in the text, low-confidence.
    assert!(r["after"].as_str().unwrap().contains("crazy. Um"), "{r}");
    assert_eq!(r["um"]["heard"], false, "{r}");
    assert_eq!(r["um"]["confidence"], "low", "{r}");
    assert_eq!(r["unheard"][0]["text"], "Um", "{r}");
    assert!(r["changed"].as_str().unwrap().contains("crazy. Um"), "{r}");
}

/// A dialogue read (talk()), a gate that cuts where asked, and listening
/// that answers each join from `verdicts` in turn (then "clean"), hearing
/// "asking" on the in side.
struct Ear {
    verdicts: Mutex<Vec<&'static str>>,
}
impl pm_mcp::services::Speech for Ear {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        match args["perceive"].as_str() {
            Some("dialogue") => Ok(json!({"words": talk().as_array().unwrap().iter().map(|w| json!([w["text"], w["start"], w["end"]])).collect::<Vec<_>>(), "gaps": []})),
            Some("joins") => {
                let mut q = self.verdicts.lock().unwrap();
                let joins: Vec<Value> = args["at"].as_array().into_iter().flatten().map(|t| {
                    let v = if q.is_empty() { "clean" } else { q.remove(0) };
                    json!({"at": t, "problems": [], "inWords": "asking people.", "listen": {"verdict": v, "heard": "rich sking people", "words": {"out": {"word": "am?"}, "in": {"word": "asking"}}}})
                }).collect();
                Ok(json!({"joins": joins}))
            }
            _ => Err(pm_mcp::Error::invalid("no transcription in this test")),
        }
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        Some(json!({"ranges": args["ranges"].clone(), "snapped": [], "held": []}))
    }
}

/// w227: tighten hears every join it made before returning: one heard
/// clipping a word is widened on that word's side and heard again; one
/// still clipped after two tries is put back, for review.
#[test]
fn a_join_heard_clipped_is_widened_or_put_back() {
    let run = |verdicts: Vec<&'static str>| {
        let f = Fixture::new();
        f.host.lock().unwrap().speech = Some(Arc::new(Ear { verdicts: Mutex::new(verdicts) }));
        f.script(
            &json!([]),
            "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: false, minPiece: false, cuts: [{ from: 6, to: 8, kind: \"retake\", reason: \"said again\" }] });\n\
             return { t, cuts: await pm.cuts.list() };",
        )
    };
    let widened = run(vec!["clipped:asking"]);
    let c = &widened["t"]["ranges"][0];
    assert_eq!(c["widened"]["side"], "in", "{widened}");
    assert_eq!(c["heard"], "clean", "{widened}");
    assert_eq!(widened["cuts"].as_array().unwrap().len(), 1, "{widened}");
    assert_eq!(widened["t"]["cutIds"][0], widened["cuts"][0]["id"], "{widened}");
    assert!(widened["t"]["summary"].as_str().unwrap().contains("1 widened"), "{widened}");
    // Still clipped after two tries: a word cut stays (on its first edges),
    // for review; the filler or restart it takes is the sure fault.
    let flagged = run(vec!["clipped:asking"; 3]);
    assert_eq!(flagged["cuts"].as_array().unwrap().len(), 1, "{flagged}");
    assert_eq!(flagged["t"]["ranges"][0]["heard"], "clipped:asking", "{flagged}");
    assert!((num(&flagged["cuts"][0]["source"][1]) - num(&widened_or_first(&flagged)[1])).abs() < 1e-3, "{flagged}");
    let why = flagged["t"]["review"][0]["why"].as_str().unwrap();
    assert!(why.contains("up to 0.08 s") && why.contains("Still clipped"), "{why}");
    assert_eq!(flagged["t"]["review"][0]["stillClipped"], true, "{flagged}");
    // w230: with the sound measured, the edge goes first onto the quiet
    // before the clipped word's sound ("asking" starts 0.15 s before its
    // transcript time), exactly, and is heard again.
    let mut voice: Vec<(f64, f64, f32)> = talk().as_array().unwrap().iter().map(|w| (num(&w["start"]), num(&w["end"]), -20.)).collect();
    voice[9].0 = 4.85;
    let f = measured(Heard { voice });
    f.host.lock().unwrap().speech = Some(Arc::new(Ear { verdicts: Mutex::new(vec!["clipped:asking"]) }));
    let quiet = f.script(
        &json!([]),
        "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: false, minPiece: false, cuts: [{ from: 6, to: 8, kind: \"retake\", reason: \"said again\" }] });\n\
         return { t, cuts: await pm.cuts.list() };",
    );
    let c = &quiet["t"]["ranges"][0];
    assert_eq!(c["widened"]["onto"], "quiet", "{quiet}");
    assert_eq!(c["heard"], "clean", "{quiet}");
    assert!(num(&quiet["cuts"][0]["source"][1]) < 4.85, "{quiet}");
    assert!(num(&quiet["cuts"][0]["source"][1]) > 4.70, "{quiet}");
}
fn widened_or_first(r: &Value) -> Value {
    r["t"]["ranges"][0]["source"].clone()
}

/// w227: review flags captions running on after the last frame of footage,
/// pm.timeline.trim takes the captions layer (its cues end with it), and a
/// composition ended on the last frame has no tail.
#[test]
fn a_caption_only_tail_is_flagged_and_captions_trim() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"set_composition","patch":{"duration":12.5}},
        {"type":"add_captions","id":"caps","name":"Captions","from":0,"cues":[
            {"id":"c1","start":10.0,"end":11.0,"text":"almost done"},{"id":"c2","start":11.0,"end":12.4,"text":"on black"}]}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    let r = f.script(
        &json!([]),
        "const before = (await pm.review({ frames: false, loudness: false, transcript: false })).findings.filter((x) => x.kind === \"tail\");\n\
         const t = await pm.timeline.trim(pm.ids.layer(\"caps\"), { end: 11.5 });\n\
         await pm.compositions.set({ duration: 11.5 });\n\
         const after = (await pm.review({ frames: false, loudness: false, transcript: false })).findings.filter((x) => x.kind === \"tail\");\n\
         return { before, t, after, cues: await pm.captions.cues(pm.ids.layer(\"caps\")) };",
    );
    assert_eq!(r["before"].as_array().unwrap().len(), 1, "{r}");
    assert!(r["before"][0]["message"].as_str().unwrap().starts_with("Captions alone for 1.00 s"), "{r}");
    assert_eq!(r["t"]["end"], 11.5, "{r}");
    assert!(r["after"].as_array().unwrap().is_empty(), "{r}");
    assert!(r["cues"].as_array().unwrap().iter().all(|c| c["end"].as_f64().unwrap() <= 11.5 + 1e-9), "{r}");
}

/// A talk with two restarts (source seconds): "So I actually … I read now."
/// (the clause begun again on "I" after a pause) and "That that you can
/// see." (the same word twice, run together).
fn restart_talk() -> Value {
    json!([["So", 1.0, 1.2], ["I", 1.3, 1.4], ["actually", 1.45, 1.9], ["I", 2.7, 2.8], ["read", 2.9, 3.2], ["now.", 3.25, 3.6],
        ["That", 4.5, 4.7], ["that", 4.72, 4.9], ["you", 4.95, 5.1], ["can", 5.15, 5.4], ["see.", 5.45, 5.9], ["It", 7.0, 7.2], ["works.", 7.25, 7.8]])
}
/// The cut gate's restart protocol with a dialogue read of restart_talk():
/// a range (or candidate) whose `alt` is in `held` is held, every other is
/// placed where asked; the first placed is cut and every candidate reported.
/// Listening answers each join asked about from `verdicts` in turn (then
/// "clean").
struct RestartEar {
    held: Vec<&'static str>,
    verdicts: Mutex<Vec<&'static str>>,
    retakes: Value,
}
impl pm_mcp::services::Speech for RestartEar {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        match args["perceive"].as_str() {
            Some("dialogue") => Ok(json!({"words": restart_talk(), "gaps": [], "retakes": self.retakes})),
            Some("joins") => {
                let mut q = self.verdicts.lock().unwrap();
                let joins: Vec<Value> = args["at"].as_array().into_iter().flatten().map(|t| {
                    let v = if q.is_empty() { "clean" } else { q.remove(0) };
                    json!({"at": t, "problems": [], "inWords": "you can", "listen": {"verdict": v, "heard": "that you can", "words": {"out": {"word": "now."}, "in": {"word": "that"}}}})
                }).collect();
                Ok(json!({"joins": joins}))
            }
            _ => Err(pm_mcp::Error::invalid("no transcription in this test")),
        }
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        let held_alt = |a: &Value| a.as_str().is_some_and(|a| self.held.contains(&a));
        let (mut kept, mut notes, mut held, mut alternatives) = (vec![], vec![], vec![], vec![]);
        for (i, r) in args["ranges"].as_array()?.iter().enumerate() {
            let note = &args["notes"][i];
            let bare = |n: &Value| {
                let mut n = n.clone();
                if let Some(o) = n.as_object_mut() {
                    o.remove("alternatives");
                }
                n
            };
            let mut outs = vec![(note["alt"].clone(), r.clone(), bare(note))];
            for a in note["alternatives"].as_array().into_iter().flatten() {
                let mut n = bare(note);
                for (k, v) in a.as_object().unwrap() {
                    if k != "range" {
                        n[k] = v.clone();
                    }
                }
                outs.push((a["alt"].clone(), a["range"].clone(), n));
            }
            let win = outs.iter().position(|o| !held_alt(&o.0));
            let tried: Vec<Value> = outs.iter().map(|o| json!({"alt": o.0, "range": o.1,
                "placed": if held_alt(&o.0) { Value::Null } else { o.1.clone() },
                "why": if held_alt(&o.0) { json!("held for the test.") } else { Value::Null }})).collect();
            if note["alternatives"].is_array() {
                alternatives.push(json!({"range": r, "won": win.map(|k| outs[k].0.clone()), "tried": tried}));
            }
            match win {
                Some(k) => {
                    kept.push(outs[k].1.clone());
                    notes.push(outs[k].2.clone());
                }
                None => held.push(json!({"range": r, "edge": "end", "at": r[1], "sounding": "“that”", "db": -20.0,
                    "quietBefore": null, "quietAfter": null, "note": "held for the test", "alternatives": tried})),
            }
        }
        Some(json!({"ranges": kept, "held": held, "snapped": [], "edges": [], "tight": [], "notes": notes, "alternatives": alternatives}))
    }
}
fn restart_run(held: Vec<&'static str>, verdicts: Vec<&'static str>, body: &str) -> Value {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(RestartEar { held, verdicts: Mutex::new(verdicts), retakes: json!([]) }));
    f.script(&json!([]), &format!("{body}\nreturn {{ t, cuts: await pm.cuts.list(), duration: (await pm.compositions.list())[0].duration }};"))
}

/// w229: a restart whose first delivery says a word the second never does
/// ("I actually … I read now") keeps it: the second delivery's repeat is
/// cut instead (c), ahead of cutting the first (b), which would drop
/// "actually".
#[test]
fn a_restart_keeps_a_clean_first_delivery_and_cuts_the_repeat() {
    let r = restart_run(vec![], vec![], "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: false, minPiece: false, cuts: [{ from: 1, to: 2, kind: \"retake\", reason: \"begun again\" }] });");
    let x = &r["t"]["ranges"][0];
    assert_eq!(x["restart"]["won"], "c", "{r}");
    assert_eq!(x["text"], "I", "{r}");
    let tried: Vec<&str> = x["restart"]["tried"].as_array().unwrap().iter().map(|y| y["alt"].as_str().unwrap()).collect();
    assert_eq!(tried, ["c", "b", "e"], "{r}");
    assert_eq!(x["restart"]["tried"][1]["drops"], "actually", "{r}");
    let src = &r["cuts"][0]["source"];
    assert!(num(&src[0]) > 1.9 && num(&src[1]) > 2.8 && num(&src[1]) < 2.9, "{r}");
    assert!(r["t"]["summary"].as_str().unwrap().contains("cut another way"), "{r}");
}

/// w229: candidates go to the gate in order; the first placed is cut and
/// heard; one heard not clean gives way to the next placed one, cut again
/// and heard; every candidate's verdict is on the range.
#[test]
fn a_restart_tries_the_next_candidate_when_one_does_not_sound_clean() {
    let body = "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: false, minPiece: false, cuts: [{ from: 6, to: 6, kind: \"retake\", reason: \"that that\" }] });";
    let r = restart_run(vec!["b"], vec!["doubled:that", "clean"], body);
    let x = &r["t"]["ranges"][0];
    assert_eq!(x["restart"]["won"], "e", "{r}");
    let tried = x["restart"]["tried"].as_array().unwrap();
    assert_eq!(tried[0]["alt"], "b", "{r}");
    assert!(tried[0]["verdict"].as_str().unwrap().starts_with("held"), "{r}");
    assert_eq!(tried[1]["alt"], "c", "{r}");
    assert_eq!(tried[1]["verdict"], "cut; heard doubled:that", "{r}");
    assert_eq!(tried[2]["verdict"], "cut; heard clean", "{r}");
    assert_eq!(r["cuts"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(r["t"]["cutIds"][0], r["cuts"][0]["id"], "{r}");
    // None sounds clean: the restart is put back, held with every verdict.
    let back = restart_run(vec!["b"], vec!["doubled:that"; 4], body);
    assert!(back["cuts"].as_array().unwrap().is_empty(), "{back}");
    assert_eq!(back["t"]["cutIds"], json!([]), "{back}");
    assert!((num(&back["duration"]) - 11.5).abs() < 1e-6, "{back}");
    let item = back["t"]["review"].as_array().unwrap().iter().find(|y| y["alternatives"].is_array()).expect("held restart");
    assert!(item["why"].as_str().unwrap().contains("No way to cut this restart sounded clean"), "{back}");
    assert_eq!(item["text"], "That", "{back}");
    assert_eq!(item["alternatives"].as_array().unwrap().len(), 3, "{back}");
    // Every candidate held by the gate: review lists each with why.
    let none = restart_run(vec!["b", "c", "e"], vec![], body);
    let item = none["t"]["review"].as_array().unwrap().iter().find(|y| y["alternatives"].is_array()).expect("held restart");
    assert!(item["why"].as_str().unwrap().contains("No other way to cut this restart placed safely"), "{none}");
    assert!(none["cuts"].as_array().unwrap().is_empty(), "{none}");
}

/// w229: pm.timeline.cut takes kind "restart" (recorded as a retake): the
/// range goes to the gate with its candidates and the one cut is heard.
#[test]
fn a_restart_cut_by_time_tries_its_candidates() {
    let r = restart_run(vec!["b"], vec![], "const t = await pm.timeline.cut(pm.ids.layer(\"clip\"), [{ start: 3.98, end: 4.21, kind: \"restart\", reason: \"that that\" }]);");
    assert_eq!(r["t"]["restarts"][0]["won"], "c", "{r}");
    assert_eq!(r["cuts"][0]["kind"], "retake", "{r}");
    assert_eq!(r["cuts"].as_array().unwrap().len(), 1, "{r}");
    let src = &r["cuts"][0]["source"];
    assert!(num(&src[0]) > 4.7 && num(&src[1]) < 4.96, "{r}");
}

/// w230: a cut keeps its id for life. pm.cuts.adjust moves only the edge
/// asked about (exact: true too), keeps the pieces end to end on the
/// composition's frames, and a second adjust finds the cut by the same id.
#[test]
fn an_adjusted_cut_keeps_its_id_and_its_other_edge() {
    let f = Fixture::new();
    let r = f.script(
        &talk(),
        "await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, minPiece: false, cuts: [{ from: 6, to: 8, kind: \"retake\", reason: \"retake\" }] });\n\
         const before = (await pm.cuts.list())[0];\n\
         const a = await pm.cuts.adjust(before.id, { inEdge: -0.1 });\n\
         const mid = (await pm.cuts.list())[0];\n\
         const b = await pm.cuts.adjust(before.id, { outEdge: 0.05, exact: true });\n\
         const after = await pm.cuts.list();\n\
         return { before, a, mid, b, after, duration: (await pm.compositions.list())[0].duration };",
    );
    let id = r["before"]["id"].clone();
    assert_eq!(r["a"]["id"], id, "{r}");
    assert_eq!(r["b"]["id"], id, "{r}");
    assert_eq!(r["after"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(r["after"][0]["id"], id, "{r}");
    assert_eq!(r["after"][0]["reason"], "retake", "{r}");
    let src = |k: &str, i: usize| num(&r[k]["source"][i]);
    // In edge 0.1 s earlier; the out edge exactly where it was.
    assert!((src("mid", 0) - src("before", 0)).abs() < 1e-3, "{r}");
    assert!((src("before", 1) - src("mid", 1) - 0.1).abs() < 1e-3, "{r}");
    // Out edge later by 0.05 s (to its frame); the in edge stays.
    let after = &r["after"][0]["source"];
    assert!((num(&after[1]) - src("mid", 1)).abs() < 1e-3, "{r}");
    let moved = num(&after[0]) - src("mid", 0);
    assert!(moved > 0.04 && moved < 0.05 + 1. / 30. + 1e-3, "{r}");
    // Contiguous, on frames, and the composition ends with the last piece.
    let mut clips: Vec<(f64, f64)> = f
        .layers()
        .iter()
        .filter(|l| l["type"] == "video")
        .map(|l| (num(&l["from"]), num(&l["from"]) + num(&l["dur"])))
        .collect();
    clips.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(clips.len(), 2, "{clips:?}");
    assert!((clips[1].0 - clips[0].1).abs() < 1e-6, "{clips:?}");
    for (a, b) in &clips {
        assert!(((a * 30.) - (a * 30.).round()).abs() < 1e-4 && ((b * 30.) - (b * 30.).round()).abs() < 1e-4, "{clips:?}");
    }
    assert!((num(&r["duration"]) - clips[1].1).abs() < 1e-6, "{r} {clips:?}");
}

/// An adjust that leaves nothing to cut puts the cut back as it was. The
/// cut was lost, and tighten failed on the cut it could no longer find.
#[test]
fn an_adjust_refused_keeps_the_cut() {
    let f = Fixture::new();
    // The dialogue read hears a sound where the first cut took silence.
    let mut read = talk();
    read.as_array_mut().unwrap().insert(11, json!({"text":"Uh","start":5.92,"end":6.38}));
    f.host.lock().unwrap().speech = Some(Arc::new(Dialogue { transcript: talk(), read, gaps: json!([]) }));
    let r = f.script(
        &talk(),
        "await pm.timeline.cut(pm.ids.layer(\"clip\"), [{ start: 5.5, end: 5.8, kind: \"pause\", reason: \"dead air\", exact: true }]);\n\
         const before = await pm.cuts.list();\n\
         const a = await pm.cuts.adjust(before[0].id, { inEdge: -0.04 });\n\
         return { before, a, after: await pm.cuts.list() };",
    );
    assert_eq!(r["a"]["adjusted"], false, "{r}");
    assert!(r["a"]["why"].as_str().unwrap().starts_with("Nothing was cut"), "{r}");
    assert_eq!(r["after"][0]["id"], r["before"][0]["id"], "{r}");
    assert_eq!(r["after"][0]["source"], r["before"][0]["source"], "{r}");
}

/// w230: an edge moved past a kept word's transcript edge is placed exactly
/// where asked ("So" leaks there by ear) and the result says which word.
#[test]
fn an_adjust_may_cross_a_word_edge_and_says_so() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Dialogue { transcript: talk(), read: talk(), gaps: json!([]) }));
    let r = f.script(
        &talk(),
        "await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, minPiece: false, cuts: [{ from: 6, to: 8, kind: \"retake\", reason: \"retake\" }] });\n\
         const c = (await pm.cuts.list())[0];\n\
         const a = await pm.cuts.adjust(c.id, { outEdge: -0.6 });\n\
         return { c, a, after: await pm.cuts.list() };",
    );
    assert_eq!(r["a"]["adjusted"], true, "{r}");
    assert_eq!(r["a"]["id"], r["c"]["id"], "{r}");
    assert_eq!(r["a"]["crossed"][0]["word"], "am?", "{r}");
    assert!((num(&r["after"][0]["source"][1]) - num(&r["c"]["source"][1])).abs() < 1e-3, "{r}");
}

/// Holds every range that isn't exact, with a clean dip beside its start.
struct DipHold;
impl pm_mcp::services::Speech for DipHold {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, _: &Value) -> pm_mcp::Result<Value> {
        Err(pm_mcp::Error::invalid("no transcription in this test"))
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        let (mut kept, mut held) = (vec![], vec![]);
        for (i, r) in args["ranges"].as_array()?.iter().enumerate() {
            let (a, b) = (r[0].as_f64()?, r[1].as_f64()?);
            if args["notes"][i]["exact"] == true {
                kept.push(r.clone());
            } else {
                held.push(json!({"range": r, "edge": "start", "at": a, "sounding": "“is” and “um”", "db": -21.0,
                    "quietBefore": a - 0.3, "quietAfter": b + 0.2, "dip": {"at": a + 0.04, "db": -38.0, "belowDb": 9.0}, "note": "held for the test"}));
            }
        }
        Some(json!({"ranges": kept, "snapped": [], "held": held}))
    }
}

/// w230: a held cut is settled by passing one of its options to
/// pm.cuts.apply: one call, the cut lands where the option says, recorded
/// with the held cut's kind and reason.
#[test]
fn a_held_cut_is_settled_by_applying_an_option() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(DipHold));
    let r = f.script(
        &talk(),
        "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, cuts: [{ from: 12, to: 12, kind: \"filler\", reason: \"is\" }] });\n\
         const option = t.review[0].options![0];\n\
         const a = await pm.cuts.apply(option);\n\
         return { t, option, a, cuts: await pm.cuts.list() };",
    );
    assert_eq!(r["t"]["cuts"], 0, "{r}");
    assert_eq!(r["a"]["applied"], true, "{r}");
    assert_eq!(r["a"]["cutIds"].as_array().unwrap().len(), 1, "{r}");
    let cuts = r["cuts"].as_array().unwrap();
    assert_eq!(cuts.len(), 1, "{r}");
    assert_eq!(cuts[0]["kind"], "filler", "{r}");
    assert!((num(&cuts[0]["source"][0]) - num(&r["option"]["source"][0])).abs() < 1. / 30. + 1e-3, "{r}");
    assert!((num(&cuts[0]["source"][1]) - num(&r["option"]["source"][1])).abs() < 1e-3, "{r}");
}

/// A gate that puts every edge a second further out (onto a word that
/// starts before the clip, as a reel's first word does).
struct Widens;
impl pm_mcp::services::Speech for Widens {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, _: &Value) -> pm_mcp::Result<Value> {
        Err(pm_mcp::Error::invalid("no transcription in this test"))
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        let kept: Vec<Value> = args["ranges"].as_array()?.iter().map(|r| json!([r[0].as_f64().unwrap() - 1., r[1].as_f64().unwrap() + 1.])).collect();
        Some(json!({"ranges": kept, "snapped": [], "held": []}))
    }
}

/// w230: an edge the gate puts before the clip's start (or after its end)
/// stops at the clip's edge instead of failing the call ("Range [-0.567,
/// 2.155] is outside the clip").
#[test]
fn a_cut_at_the_clips_ends_stays_inside_it() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Widens));
    let r = f.script(
        &json!([]),
        "const a = await pm.timeline.cut(pm.ids.layer(\"clip\"), [{ start: 0.2, end: 0.5, kind: \"filler\", reason: \"first word\" }]);\n\
         const b = await pm.timeline.cut(pm.ids.layer(\"clip\"), [{ start: 9.6, end: 9.8, kind: \"filler\", reason: \"last word\" }]);\n\
         return { a, b, cuts: await pm.cuts.list() };",
    );
    assert_eq!(r["a"]["cuts"], 1, "{r}");
    assert_eq!(r["b"]["cuts"], 1, "{r}");
    assert_eq!(r["cuts"].as_array().unwrap().len(), 2, "{r}");
}

/// w230: a batch of reels stands reel by reel: one that fails is taken out
/// and reported, the others are made; a reel end that splits a word says so.
#[test]
fn reels_make_survives_one_failed_reel_and_reports_split_words() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Dialogue { transcript: talk(), read: talk(), gaps: json!([]) }));
    let r = f.script(
        &talk(),
        "await pm.compositions.set({ duration: 20 });\n\
         const reels = await pm.reels.make(pm.ids.media(\"a\"), [{ start: 0.8, end: 5.6, snap: false, name: \"One\" }, { start: 70, end: 80, name: \"Past the media\" }], { fill: false, tighten: false, captions: false, loudness: false, evenSpeakers: false });\n\
         return { reels: reels.map((x) => ({ name: x.name, composition: x.composition, failed: x.failed ?? false, error: x.error ?? null, trimmed: x.trimmed ?? [] })), comps: (await pm.compositions.list()).map((c) => c.name) };",
    );
    let reels = r["reels"].as_array().unwrap();
    assert_eq!(reels.len(), 2, "{r}");
    assert_eq!(reels[0]["failed"], false, "{r}");
    assert_eq!(reels[0]["trimmed"][0]["text"], "people.", "{r}");
    assert_eq!(reels[0]["trimmed"][0]["edge"], "end", "{r}");
    assert_eq!(reels[1]["failed"], true, "{r}");
    assert!(reels[1]["error"].as_str().unwrap().len() > 5, "{r}");
    assert_eq!(reels[1]["composition"], Value::Null, "{r}");
    let comps: Vec<&str> = r["comps"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(comps.contains(&"One") && !comps.contains(&"Past the media"), "{r}");
}

/// w230: a held restart's candidate (review[i].alternatives[k], w229) is
/// applied the same way: cut exactly at its source range as a retake.
#[test]
fn a_restart_candidate_is_applied_by_its_source_range() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(DipHold));
    let r = f.script(
        &talk(),
        "const alt: RestartTry = { alt: \"b\", does: \"cuts the first delivery\", cuts: \"I got\", source: [4.0, 4.35], verdict: \"held\" };\n\
         const a = await pm.cuts.apply(alt);\n\
         return { a, cuts: await pm.cuts.list() };",
    );
    assert_eq!(r["a"]["applied"], true, "{r}");
    let c = &r["cuts"][0];
    assert_eq!(c["kind"], "retake", "{r}");
    assert_eq!(c["words"], "I got", "{r}");
    assert!((num(&c["source"][1]) - 4.35).abs() < 1e-3, "{r}");
}

/// w231: a filler cut beside a restart keeps its own cut, and the restart
/// its own handling: "So" goes as a filler, and the restart "I actually …
/// I read now" keeps its first delivery (c) instead of going with "So" as
/// one filler cut that drops "actually". The edge where they meet is
/// chosen once. Named as one restart that opens on "So", the same.
#[test]
fn a_filler_beside_a_restart_keeps_its_own_kind() {
    for cuts in [
        "[{ from: 0, to: 0, kind: \"filler\", reason: \"So\" }, { from: 1, to: 2, kind: \"retake\", reason: \"begun again\" }]",
        "[{ from: 0, to: 2, kind: \"restart\", reason: \"So I actually, begun again\" }]",
    ] {
        let r = restart_run(vec![], vec![], &format!("const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), {{ deadAir: false, minPiece: false, cuts: {cuts} }});"));
        let ranges = r["t"]["ranges"].as_array().unwrap();
        assert_eq!(ranges.len(), 2, "{r}");
        let filler = ranges.iter().find(|x| x["kind"] == "filler").expect("the filler's own cut");
        assert_eq!(filler["text"], "So", "{r}");
        let restart = ranges.iter().find(|x| x["kind"] == "retake").expect("the restart's own cut");
        assert_eq!(restart["restart"]["won"], "c", "{r}");
        assert_eq!(restart["text"], "I", "{r}");
        let kinds: Vec<&str> = r["cuts"].as_array().unwrap().iter().map(|c| c["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds.len(), 2, "{r}");
        assert!(kinds.contains(&"filler") && kinds.contains(&"retake"), "{r}");
    }
}

/// w231: keep locks words: no restart candidate takes one (the second "I"
/// locked, the restart cuts its first delivery instead), and a cut that
/// names a locked word is refused.
#[test]
fn locked_words_are_never_cut() {
    let r = restart_run(vec![], vec![], "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: false, minPiece: false, keep: [3], cuts: [{ from: 1, to: 2, kind: \"retake\", reason: \"begun again\" }] });");
    let x = &r["t"]["ranges"][0];
    assert_eq!(x["restart"]["won"], "b", "{r}");
    assert!(x["restart"]["tried"].as_array().unwrap().iter().all(|y| y["alt"] != "c"), "{r}");
    let e = restart_run(vec![], vec![], "let t; try { await pm.timeline.tighten(pm.ids.layer(\"clip\"), { keep: [2], cuts: [{ from: 1, to: 2, kind: \"retake\", reason: \"x\" }] }); t = null; } catch (err: any) { t = String(err?.message ?? err); }");
    assert!(e["t"].as_str().unwrap().contains("locked by keep"), "{e}");
}

/// w231: pm.cuts.adjust says where an edge landed when that isn't where it
/// was asked (cuts sit on frames), takes an edge at a source time (inAt,
/// exactly), lays the alternating punch-ins again, and the composition
/// still ends on its content.
#[test]
fn an_adjust_reports_frames_takes_source_times_and_keeps_punch_ins() {
    let f = Fixture::new();
    let r = f.script(
        &talk(),
        "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: 0.85, punchIn: true });\n\
         const c = (await pm.cuts.list())[0];\n\
         const a = await pm.cuts.adjust(c.id, { outEdge: 0.04 });\n\
         const b = await pm.cuts.adjust(c.id, { inAt: Number((a.source[1] - 0.1).toFixed(3)) });\n\
         const clips = (await pm.layers.list()).filter((l) => l.type === \"video\").sort((x, y) => x.start - y.start);\n\
         const pieces = await Promise.all(clips.map((x) => pm.layers.get(x.id)));\n\
         return { t, c, a, b, scales: pieces.map((p) => p.properties.find((x) => x.path === 'scale.x')!.value), ends: clips.map((x) => x.end), duration: (await pm.compositions.list())[0].duration };",
    );
    assert_eq!(r["a"]["adjusted"], true, "{r}");
    let landed = &r["a"]["onFrames"][0];
    assert_eq!(landed["edge"], "out", "{r}");
    let frames = num(&landed["moved"]) * 30.;
    assert!((frames - frames.round()).abs() < 0.05, "{r}");
    assert!(r["a"]["framesNote"].as_str().unwrap().contains("whole frames"), "{r}");
    // The in edge where asked (to its frame), the out edge where a left it.
    assert_eq!(r["b"]["adjusted"], true, "{r}");
    assert!((num(&r["b"]["source"][1]) - (num(&r["a"]["source"][1]) - 0.1)).abs() <= 1. / 60. + 1e-3, "{r}");
    assert!((num(&r["b"]["source"][0]) - num(&r["a"]["source"][0])).abs() < 1e-3, "{r}");
    // Still alternating wide / punched in / wide.
    let s: Vec<f64> = r["scales"].as_array().unwrap().iter().map(num).collect();
    assert_eq!(s.len(), 3, "{r}");
    assert!(s[0] == s[2] && (s[1] / s[0] - 1.12).abs() < 1e-3, "{r}");
    let last = r["ends"].as_array().unwrap().iter().map(num).fold(0., f64::max);
    assert!((num(&r["duration"]) - last).abs() < 1e-6, "{r}");
}

/// w231: a word a recorded cut names that still overlaps a piece (the cut's
/// edge left its middle playing) is left out of pm.timeline.transcript(),
/// its words and its text.
#[test]
fn the_edit_transcript_marks_a_cut_word_still_overlapping() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Dialogue { transcript: talk(), read: talk(), gaps: json!([]) }));
    f.sounding();
    let r = f.script(
        &talk(),
        "await pm.timeline.cut(pm.ids.layer(\"clip\"), [{ start: 3.8, end: 3.97, kind: \"filler\", reason: \"test\", words: \"rich\", exact: true }]);\n\
         return await pm.timeline.transcript();",
    );
    assert!(r["words"].as_array().unwrap().iter().all(|w| w["text"] != "rich"), "{r}");
    // w261: a removed word is listed nowhere.
    assert!(r.get("cut").is_none(), "{r}");
    assert!(!r["text"].as_str().unwrap().contains("rich"), "{r}");
    assert!(r["text"].as_str().unwrap().contains("got asking"), "{r}");
}

/// w231: a pause named after the word before a filler cut sets that join's
/// air instead of being refused.
#[test]
fn a_pause_beside_a_filler_cut_sets_its_air() {
    let f = Fixture::new();
    let r = f.script(
        &talk(),
        "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, minPiece: false, cuts: [{ from: 6, to: 6, kind: \"filler\", reason: \"I\" }], pauses: [{ after: 5, leave: 0.4 }] });",
    );
    assert!(r["review"].as_array().unwrap().iter().all(|x| !x["why"].as_str().unwrap_or("").contains("No pause after word")), "{r}");
    // The 0.4 s asked, kept where the pause was (w251: halved either side
    // of the cut, an asked pause lost its air to the filler cut beside it).
    let x = &r["ranges"][0];
    assert!((num(&x["left"]) - 0.4).abs() < 0.03, "{r}");
}

/// Two voices: a dialogue read whose words carry speakers.
struct Voices;
impl pm_mcp::services::Speech for Voices {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        match args["perceive"].as_str() {
            // "for" (one word, 0.15 s) is a slip of the speaker read; the
            // last word lies past the clip's end.
            Some("dialogue") => Ok(json!({"words": [["We", 1.0, 1.3, 0], ["make", 1.35, 1.7, 0], ["money", 1.75, 2.2, 0], ["for", 2.25, 2.4, 1], ["a", 2.42, 2.5, 0],
                ["living.", 2.55, 3.0, 0], ["Right,", 4.0, 4.6, 1], ["and", 4.7, 4.9, 1], ["then", 4.95, 5.4, 1], ["more.", 5.5, 6.0, 1], ["So", 12.05, 12.3, 0]],
                "gaps": [], "speakers": {"count": 2, "levelsDb": [-20.0, -30.0], "talkSeconds": [2.0, 2.0]}})),
            _ => Err(pm_mcp::Error::invalid("no transcription in this test")),
        }
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
}

/// w231: evenSpeakers keys the gain only at turns between words the clip
/// plays: a one-word slip of the speaker read is no turn, and a word past
/// the clip's edge keys nothing (the ramp over "living." at a cut).
#[test]
fn even_speakers_turns_only_between_played_words() {
    // Speaker 0 heard at -20 dB, speaker 1 at -30 dB (source seconds).
    let f = measured(Heard { voice: vec![(1.0, 3.0, -20.), (4.0, 6.0, -30.)] });
    f.host.lock().unwrap().speech = Some(Arc::new(Voices));
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[{"type":"set_content","target":"clip","patch":{"embeddedAudio":true}}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    let r = f.script(
        &json!([]),
        "const e = await pm.audio.evenSpeakers([pm.ids.layer(\"clip\")]);\n\
         const l = await pm.layers.get(pm.ids.layer(\"clip\"));\n\
         return { e, keys: l.properties.find((x) => x.path === \"c.audioGain\")?.keyframes ?? null };",
    );
    let keys: Vec<f64> = r["keys"].as_array().expect("keyed gain").iter().map(|k| num(&k["time"])).collect();
    // The clip's start, the one turn ("living." → "Right,", source 3.5 s =
    // composition 3.0 s) either side, and the clip's end.
    assert_eq!(keys.len(), 4, "{r}");
    assert!(keys.iter().all(|t| !(1.4..2.6).contains(t)), "{r}");
    assert!((keys[1] - 2.96).abs() < 0.02 && (keys[2] - 3.04).abs() < 0.02, "{r}");
    // w262: each line is levelled from its own measured loudness: the
    // quieter speaker's line comes up 10 dB more than the louder one's.
    let lines = r["e"]["lines"].as_array().expect("lines");
    let gain = |speaker: i64| lines.iter().find(|l| l["speaker"] == speaker).map(|l| num(&l["gainDb"])).unwrap();
    assert!((gain(1) - gain(0) - 10.).abs() < 0.6, "{r}");
}

/// w232: source-second words with a long opening sentence (a question after
/// a pause), a back-reference ("Like I said"), and sentences opening on "So".
fn spoken() -> Value {
    let w = [
        ("My", 1.00, 1.20), ("brother,", 1.25, 1.60), ("now", 1.70, 1.90), ("tell", 1.95, 2.20), ("me,", 2.25, 2.50),
        ("what", 3.60, 3.80), ("do", 3.85, 3.95), ("you", 4.00, 4.10), ("do?", 4.15, 4.50),
        ("Like", 5.00, 5.20), ("I", 5.30, 5.35), ("said,", 5.40, 5.70), ("money", 5.80, 6.10), ("is", 6.15, 6.30), ("not", 6.35, 6.60), ("everything.", 6.65, 7.30),
        ("So", 7.80, 8.00), ("just", 8.10, 8.30), ("keep", 8.35, 8.60), ("going.", 8.65, 9.10),
        ("People", 9.60, 10.00), ("matter.", 10.05, 10.60),
        ("So", 11.00, 11.20), ("think", 11.30, 11.60), ("big.", 11.65, 12.00),
    ];
    json!(w.iter().map(|(t, s, e)| json!({"text":t,"start":s,"end":e})).collect::<Vec<_>>())
}

/// w232: a reel starts on its sentence's start when that is within 4 s (it
/// started mid-thought on "what do you do?"), never ends on a sentence's
/// first word (a dangling "So" is left out, even with snap: false), a cut
/// that would leave a sentence's "So" alone takes it too, and an opening
/// back-reference ("Like I said") is warned about.
#[test]
fn reels_start_and_end_on_whole_sentences_and_warn_on_a_back_reference() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Dialogue { transcript: spoken(), read: spoken(), gaps: json!([]) }));
    let r = f.script(
        &spoken(),
        "await pm.compositions.set({ duration: 20 });\n\
         const reels = await pm.reels.make(pm.ids.media(\"a\"), [\n\
           { start: 3.55, end: 4.6, name: \"Question\" },\n\
           { start: 4.9, end: 11.25, snap: false, name: \"Dangling\" },\n\
           { start: 7.7, end: 10.7, name: \"Cut\", cuts: [{ from: 17, to: 19, kind: \"aside\", reason: \"aside\" }] },\n\
         ], { fill: false, tighten: false, captions: false, loudness: false, evenSpeakers: false });\n\
         return reels.map((x) => ({ name: x.name, source: x.source, snapped: x.snapped ?? null, warnings: x.warnings ?? [], extended: x.extended ?? [], failed: x.failed ?? false, error: x.error ?? null }));",
    );
    let reels = r.as_array().unwrap();
    for reel in reels {
        assert_eq!(reel["failed"], false, "{r}");
    }
    // The question's sentence starts 2.6 s back: the reel starts there.
    assert!((num(&reels[0]["source"][0]) - 0.88).abs() < 0.02, "{r}");
    assert_eq!(reels[0]["snapped"]["first"], "My brother, now tell me, what do you do?", "{r}");
    // Ending on "So" (11.0–11.2): it is left out and said.
    assert!(num(&reels[1]["source"][1]) <= 10.8 + 1e-6 && num(&reels[1]["source"][1]) > 10.6, "{r}");
    let warnings = reels[1]["warnings"].as_array().unwrap();
    assert!(warnings.iter().any(|w| w["kind"] == "dangling-end" && w["text"] == "So"), "{r}");
    // It opens on "Like I said": a back-reference.
    assert!(warnings.iter().any(|w| w["kind"] == "back-reference"), "{r}");
    // Cutting "just keep going." would leave its "So" alone: the cut takes it.
    assert_eq!(reels[2]["extended"], json!([{"word":16,"text":"So","cut":[17,19]}]), "{r}");
    assert!(reels[2]["warnings"].as_array().unwrap().iter().all(|w| w["kind"] != "back-reference"), "{r}");
}

/// w232: a long clip's compact dialogue comes a page at a time (it returned
/// no words at all), every page fits a script's return, the pages together
/// hold every word once, and pm.media.words gives each word its index.
#[test]
fn compact_dialogue_pages_its_words_and_word_tuples_carry_their_index() {
    let f = Fixture::new();
    let many: Vec<Value> = (0..6000)
        .map(|i| json!({"text": if i % 9 == 8 { "done." } else { "word" }, "start": 0.2 * i as f64, "end": 0.2 * i as f64 + 0.15}))
        .collect();
    f.host.lock().unwrap().speech = Some(Arc::new(Dialogue { transcript: json!(many), read: json!(many), gaps: json!([]) }));
    let r = f.script(
        &json!([]),
        "const a = pm.ids.media(\"a\");\n\
         const pages = [];\n\
         let cursor: number | undefined = 0;\n\
         while (cursor !== undefined && pages.length < 20) {\n\
           const d = await pm.media.dialogue(a, { compact: true, cursor });\n\
           pages.push({ size: JSON.stringify(d).length, first: d.words[0]?.[0] ?? null, n: d.words.length, lines: d.lines?.length ?? null, next: d.nextCursor ?? null, total: d.wordsTotal });\n\
           cursor = d.nextCursor;\n\
         }\n\
         const span = await pm.media.words(a, { dialogue: true, start: 100, end: 100.5 });\n\
         return { pages, span };",
    );
    let pages = r["pages"].as_array().unwrap();
    assert!(pages.len() >= 2, "{r}");
    assert!(num(&pages[0]["n"]) > 100., "the first page holds words: {r}");
    let mut next = 0.;
    for p in pages {
        assert!(num(&p["size"]) < 56000., "{r}");
        assert_eq!(num(&p["first"]), next, "{r}");
        next += num(&p["n"]);
        assert_eq!(p["total"], 6000, "{r}");
    }
    assert_eq!(next, 6000., "{r}");
    // Word 500 sits at 100 s: its tuple starts with its index.
    assert_eq!(r["span"][0][0], 500, "{r}");
    assert_eq!(r["span"][0][1], "word", "{r}");
}

/// w232: captions whose longest word, highlighted, runs past the column are
/// found by review and by pm.captions.fit, which gives the size they fit at;
/// at that size review is clear. A cue corrected by hand is kept as a
/// correction for the next generate.
#[test]
fn captions_that_run_off_the_frame_are_found_and_corrections_are_kept() {
    let f = Fixture::new();
    let r = f.script(
        &json!([]),
        "const cap = await pm.captions.add([{ start: 0.5, end: 1.5, text: \"Build\" }, { start: 1.5, end: 3, text: \"relationships.\" }, { start: 3, end: 4, text: \"INEV billionaires\" }, { start: 4, end: 5, text: \"his umbility\" }], { style: \"pop\" });\n\
         const before = await pm.captions.fit(cap);\n\
         const flagged = (await pm.review({ frames: false, transcript: false, loudness: false })).findings.filter((x) => x.kind === \"caption-fit\").map((x) => x.message);\n\
         await pm.captions.style(cap, { size: before.fitsAt });\n\
         const after = await pm.captions.fit(cap);\n\
         const clear = (await pm.review({ frames: false, transcript: false, loudness: false })).findings.filter((x) => x.kind === \"caption-fit\").length;\n\
         const cues = await pm.captions.cues(cap);\n\
         await pm.captions.edit(cap, { op: \"update\", cues: [{ id: cues[2].id, text: \"I interview billionaires\" }, { id: cues[3].id, text: \"his humility\" }] });\n\
         await pm.captions.edit(cap, { op: \"update\", cues: [{ id: cues[1].id, text: \"relationships, they can't\" }, { id: cues[3].id, text: \"its humility\" }] });\n\
         const all = await pm.captions.corrections();\n\
         const removed = await pm.captions.corrections.remove(\"umbility\");\n\
         return { before, flagged, after, clear, corrections: all, removed };",
    );
    assert_eq!(r["before"]["fits"], false, "{r}");
    assert_eq!(r["before"]["word"], "RELATIONSHIPS.", "{r}");
    assert!(num(&r["before"]["fitsAt"]) < num(&r["before"]["size"]) * 0.75, "{r}");
    assert!(r["flagged"][0].as_str().unwrap().contains("RELATIONSHIPS."), "{r}");
    assert_eq!(r["after"]["fits"], true, "{r}");
    assert_eq!(r["clear"], 0, "{r}");
    // w238: only the respelled words are corrections; rewording common
    // words (his → its) or adding words stays in its cue.
    assert_eq!(r["corrections"], json!({"INEV": "I interview", "umbility": "humility"}), "{r}");
    assert_eq!(r["removed"]["removed"], json!(["umbility"]), "{r}");
    assert_eq!(r["removed"]["corrections"], json!({"INEV": "I interview"}), "{r}");
}

/// Captions made from the edit, cue by cue as the fake speech service
/// hands them out; the second generate (the re-flow) is asked `into` the
/// same layer.
struct EditCaptions {
    asked: Mutex<Vec<Value>>,
}
impl pm_mcp::services::Speech for EditCaptions {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, _: &Value) -> pm_mcp::Result<Value> {
        Err(pm_mcp::Error::invalid("no transcription in this test"))
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, args: &Value, _: u32) -> pm_mcp::Result<Value> {
        let mut asked = self.asked.lock().unwrap();
        asked.push(args.clone());
        // After the restore, "I got rich" plays again between the two.
        let cues = if asked.len() == 1 {
            json!([{"id":"c1","start":0.5,"end":2.0,"text":"do you know who I am?"},{"id":"c2","start":2.0,"end":3.0,"text":"asking people."}])
        } else {
            json!([{"id":"d1","start":0.5,"end":2.0,"text":"Do you know who I am?"},{"id":"d2","start":3.5,"end":4.2,"text":"I got rich"},{"id":"d3","start":4.2,"end":5.4,"text":"asking people."}])
        };
        Ok(json!({"status":"done","cues":2,"language":null,"command":{"type":"add_captions","id":"Lcaps","name":"Captions","from":0,"cues":cues}}))
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
}

/// w238: captions generated from the edit follow it. A restore re-flows them
/// into the same layer from the words that play, and a cue edited by hand
/// keeps its text where its words still play as they did; a rewording is
/// not a correction. A captions layer a ripple moved spans the edit again.
#[test]
fn captions_from_the_edit_reflow_after_a_restore_keeping_hand_edits() {
    let f = Fixture::new();
    let speech = Arc::new(EditCaptions { asked: Mutex::new(vec![]) });
    f.host.lock().unwrap().speech = Some(speech.clone());
    let r = f.script(
        &talk(),
        "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, minPiece: false, punchIn: false, cuts: [{ from: 6, to: 8, kind: \"retake\", reason: \"retake\" }] });\n\
         const caps = await pm.captions.generate([], { fromEdit: true, style: \"pop\" });\n\
         const cues = await pm.captions.cues(caps.layer);\n\
         const edited = await pm.captions.edit(caps.layer, { op: \"update\", cues: [{ id: cues[0].id, text: \"Do you know who I am??\" }] });\n\
         const cut = (await pm.cuts.list())[0];\n\
         await pm.layers.set(caps.layer, { start: 1 });\n\
         const restored = await pm.cuts.restore(cut.id);\n\
         return { edited: edited ?? null, restored, start: (await pm.layers.get(caps.layer)).start, after: await pm.captions.cues(caps.layer), corrections: await pm.captions.corrections(), layers: (await pm.layers.list({ type: \"captions\" })).length };",
    );
    let asked = speech.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[1]["into"], "Lcaps", "{asked:?}");
    assert_eq!(asked[1]["fromEdit"], true, "{asked:?}");
    assert_eq!(r["edited"], Value::Null, "{r}");
    assert_eq!(r["corrections"], json!({}), "{r}");
    assert_eq!(r["layers"], 1, "{r}");
    let c = &r["restored"]["captions"];
    assert_eq!(c["reflowed"], true, "{r}");
    assert_eq!(c["layer"], "Lcaps", "{r}");
    assert_eq!(c["cues"], 3, "{r}");
    assert_eq!(c["handEdits"], json!(["Do you know who I am??"]), "{r}");
    let texts: Vec<&str> = r["after"].as_array().unwrap().iter().map(|c| c["text"].as_str().unwrap()).collect();
    assert_eq!(texts, ["Do you know who I am??", "I got rich", "asking people."], "{r}");
    // A ripple had moved the captions layer: it spans the edit again.
    assert_eq!(num(&r["start"]), 0., "{r}");
}

/// Faces under each piece: a low face in the first piece's frames, a high
/// one in the second's (source times past 4.3 s).
struct PieceFaces;
impl pm_mcp::EngineHook for PieceFaces {
    fn capture(&self, _: &pm_mcp::CaptureRequest) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn resolve_media(&self, _: &pm_mcp::services::MediaRequest) -> pm_mcp::Result<pm_mcp::media_tools::MediaSource> {
        Ok(pm_mcp::media_tools::MediaSource { asset: json!({"id":"a","name":"Synthetic talk","kind":"video"}), duration: Some(60.), proxy: false, layer: None })
    }
    fn probe(&self, _: &pm_mcp::services::MediaRequest, _: &pm_mcp::media_tools::MediaSource) -> pm_mcp::Result<pm_mcp::media_tools::Probe> {
        Ok(pm_mcp::media_tools::Probe { format: Some("mov/mp4".into()), duration: Some(60.), start: 0., bitrate_kbps: None,
            video: vec![json!({"index":0,"codec":"h264","width":1080,"height":1920,"fps":30})], audio: vec![], other_streams: 0 })
    }
    fn insets(&self, _: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        Ok(vec![])
    }
    fn faces(&self, r: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        let late = r.frames.first().is_some_and(|f| f.source > 4.3);
        Ok(vec![if late { [0.25, 0.1, 0.75, 0.3] } else { [0.25, 0.45, 0.75, 0.62] }])
    }
}

/// Footage with a guest's picture-in-picture baked into its lower right
/// (as this 16:9 picture sits in the 9:16 frame: its right edge at 1078 of 1080 px).
struct BakedInset;
impl pm_mcp::EngineHook for BakedInset {
    fn capture(&self, _: &pm_mcp::CaptureRequest) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn resolve_media(&self, _: &pm_mcp::services::MediaRequest) -> pm_mcp::Result<pm_mcp::media_tools::MediaSource> {
        Ok(pm_mcp::media_tools::MediaSource { asset: json!({"id":"a","name":"Synthetic talk","kind":"video"}), duration: Some(60.), proxy: false, layer: None })
    }
    fn probe(&self, _: &pm_mcp::services::MediaRequest, _: &pm_mcp::media_tools::MediaSource) -> pm_mcp::Result<pm_mcp::media_tools::Probe> {
        Ok(pm_mcp::media_tools::Probe { format: Some("mov/mp4".into()), duration: Some(60.), start: 0., bitrate_kbps: None,
            video: vec![json!({"index":0,"codec":"h264","width":1920,"height":1080,"fps":30})], audio: vec![], other_streams: 0 })
    }
    fn insets(&self, _: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        Ok(vec![[0.55, 0.6, 0.78, 0.95]])
    }
    fn faces(&self, _: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        Ok(vec![[0.3, 0.15, 0.5, 0.45]])
    }
}

/// w242 (open since w236): a punch-in scales about a point that keeps an
/// inset baked into the footage whole, rather than cropping it at the edge.
#[test]
fn punch_ins_keep_a_baked_in_inset_whole() {
    let f = Fixture::new();
    f.host.lock().unwrap().engine = Some(Arc::new(BakedInset));
    let r = f.script(
        &talk(),
        "const tight = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: 0.85, leave: {}, audio: false });\n\
         const pieces = await Promise.all(tight.clips.map((id) => pm.layers.get(id)));\n\
         const c = (await pm.project.state()).composition;\n\
         return { punched: tight.punchedIn.length, W: c.width, H: c.height, framing: pieces.map((p) => ['scale.x', 'position.x', 'position.y'].map((k) => p.properties.find((x) => x.path === k)!.value)) };",
    );
    let (w, h) = (num(&r["W"]), num(&r["H"]));
    let mut punched = 0;
    for fr in r["framing"].as_array().unwrap() {
        let (sc, px, py) = (num(&fr[0]) / 100., num(&fr[1]), num(&fr[2]));
        if sc > 1.0001 {
            punched += 1;
        }
        // The inset's corners where this piece draws them.
        let (x0, x1) = (px + (0.55 - 0.5) * 1920. * sc, px + (0.78 - 0.5) * 1920. * sc);
        let (y0, y1) = (py + (0.6 - 0.5) * 1080. * sc, py + (0.95 - 0.5) * 1080. * sc);
        assert!(x0 >= -0.5 && x1 <= w + 0.5 && y0 >= -0.5 && y1 <= h + 0.5, "inset cropped: {x0},{y0}–{x1},{y1} in {w}×{h}: {r}");
    }
    assert!(punched >= 1, "a punch-in still happens: {r}");
}

/// w238: captions keep one band, and only a cue playing while a face is in
/// that band moves (hold keys on the layer's position.y): per cue, not per
/// layer.
#[test]
fn only_cues_over_a_face_move_off_the_band() {
    let f = Fixture::new();
    f.host.lock().unwrap().engine = Some(Arc::new(PieceFaces));
    let r = f.script(
        &talk(),
        "await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, minPiece: false, punchIn: false, audio: false, cuts: [{ from: 6, to: 8, kind: \"retake\", reason: \"retake\" }] });\n\
         const pieces = await pm.layers.list({ type: \"video\" });\n\
         const late = pieces.find((p) => p.sourceIn > 4)!;\n\
         const cap = await pm.captions.add([{ start: 0.6, end: 1.5, text: \"Do you know\" }, { start: late.start + 0.2, end: late.start + 1, text: \"asking people.\" }], { style: \"pop\" });\n\
         const placed = await (pm as any).__internal.placeCuesByFace(cap);\n\
         const y = (await pm.layers.get(cap)).properties.find((p) => p.path === \"position.y\")!;\n\
         return { placed, keys: y.keyframes, late: late.start };",
    );
    let moved = r["placed"]["moved"].as_array().unwrap();
    assert_eq!(moved.len(), 1, "{r}");
    assert_eq!(moved[0]["text"], "Do you know", "{r}");
    assert!(num(&moved[0]["by"]).abs() > 0., "{r}");
    assert_eq!(r["placed"]["over"], json!([]), "{r}");
    let keys = r["keys"].as_array().unwrap();
    assert!(keys.len() >= 2, "{r}");
    let last = keys.last().unwrap();
    assert!((num(&last["value"]) - num(&r["placed"]["baseY"])).abs() < 0.5, "{r}");
}

/// w242: a cue over a face glides off the band and back (eased keys, no
/// hold jumps); `lock` keeps every cue in one band; `band: "upper"` puts it
/// above the middle; a restyle keeps the placement.
#[test]
fn captions_glide_off_a_face_lock_in_one_band_and_keep_it_through_a_restyle() {
    let f = Fixture::new();
    f.host.lock().unwrap().engine = Some(Arc::new(PieceFaces));
    let r = f.script(
        &talk(),
        "await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, minPiece: false, punchIn: false, audio: false, cuts: [{ from: 6, to: 8, kind: \"retake\", reason: \"retake\" }] });\n\
         const cap = await pm.captions.add([{ start: 0.6, end: 1.5, text: \"Do you know\" }, { start: 5.2, end: 6, text: \"asking people\" }, { start: 6, end: 7, text: \"what I mean.\" }], { style: { preset: \"pop\", size: 170 } });\n\
         const y = async () => (await pm.layers.get(cap)).properties.find((p) => p.path === \"position.y\")!;\n\
         const free = await pm.captions.place(cap);\n\
         const glide = (await y()).keyframes;\n\
         await pm.captions.style(cap, { size: 60 });\n\
         const restyled = (await y()).keyframes;\n\
         await pm.captions.place(cap);\n\
         const replaced = (await y()).keyframes;\n\
         const locked = await pm.captions.place(cap, { lock: true });\n\
         const still = await y();\n\
         const upper = await pm.captions.place(cap, { band: \"upper\", lock: true });\n\
         const H = (await pm.project.state()).composition.height;\n\
         return { free, glide, restyled, replaced, locked, still: { keys: still.keyframes.length, value: still.value }, upper, H };",
    );
    let glide = r["glide"].as_array().unwrap();
    assert!(r["free"]["movedCues"].as_array().unwrap().len() >= 1, "{r}");
    assert!(glide.len() >= 3, "{r}");
    assert!(glide.iter().all(|k| k["hold"] != true), "no hold jumps: {r}");
    // Every change of height takes a glide, never one instant.
    for w in glide.windows(2) {
        if (num(&w[1]["value"]) - num(&w[0]["value"])).abs() > 0.5 {
            assert!(num(&w[1]["time"]) - num(&w[0]["time"]) >= 0.1, "a jump: {r}");
        }
    }
    // A restyle places the cues as placing the restyled layer does.
    assert_eq!(r["restyled"], r["replaced"], "{r}");
    assert_eq!(r["locked"]["locked"], true, "{r}");
    assert_eq!(r["locked"]["movedCues"], json!([]), "{r}");
    assert_eq!(r["still"]["keys"], 0, "{r}");
    let h = num(&r["H"]);
    assert!((num(&r["still"]["value"]) - h / 2.).abs() < 0.5, "{r}");
    let lower = &r["locked"]["band"];
    assert!((num(&lower[0]) + num(&lower[1])) / 2. >= h / 2., "{r}");
    let upper = &r["upper"]["band"];
    assert!((num(&upper[0]) + num(&upper[1])) / 2. < h / 2., "{r}");
}

/// A speech service whose join audit hears one join clipped among clean ones.
struct HeardJoins;
impl pm_mcp::services::Speech for HeardJoins {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        let tuples: Vec<Value> = talk().as_array().unwrap().iter().map(|w| json!([w["text"], w["start"], w["end"]])).collect();
        Ok(match args["perceive"].as_str() {
            Some("joins") => {
                let listen = args["listen"] == true;
                let joins: Vec<Value> = (0..30)
                    .map(|k| {
                        let clipped = k == 3;
                        let mut j = json!({"at": 0.2 + 0.3 * k as f64, "outLayer": "clip", "inLayer": "clip", "pause": 0.1, "airAfter": 0.05, "airBefore": 0.05,
                            "outWords": "who I", "inWords": "am", "edgeInWord": {"out": null, "in": null}, "voiceIn": null, "doubled": null,
                            "problems": if clipped && listen { json!(["heard: clipped \"I\""]) } else { json!([]) }, "audio": null});
                        if listen {
                            j["listen"] = json!({"verdict": if clipped { "clipped:I" } else { "clean" }, "confidence": 0.8, "heard": "who am", "expected": "who I am", "flags": [], "words": {}, "nearCutMismatches": 0, "nearCutScore": null, "window": [0.0, 2.0]});
                        }
                        j
                    })
                    .collect();
                json!({"joins": joins, "listened": if listen { json!({"joins": 30, "verdicts": {"clean": 29, "clipped": 1}}) } else { Value::Null }})
            }
            Some("dialogue") => json!({"words": tuples, "gaps": []}),
            _ => json!({"status":"done","language":"en","segments":[{"start":0.0,"end":12.0,"text":"talk","words":tuples}]}),
        })
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
}

/// w232: review's compact form lists only the joins with a problem and
/// counts the rest; a join heard clipped gets a join card first among its
/// finding's frames, and pm.look.join draws one for any join.
#[test]
fn review_compacts_clean_joins_and_draws_a_card_for_a_join_heard_clipped() {
    let (_, heard) = rough();
    let f = measured(heard);
    f.host.lock().unwrap().speech = Some(Arc::new(HeardJoins));
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[{"type":"set_content","target":"clip","patch":{"embeddedAudio":true}}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    let r = f.script(
        &json!([]),
        "const rv = await pm.review({ listen: true, frames: false, loudness: false, compact: true });\n\
         const heard = rv.findings.filter((x) => x.kind === \"heard-join\");\n\
         const card = await pm.look.join(1.1, { listen: false });\n\
         return { joins: rv.joins.length, clean: rv.joinsClean, compact: rv.compact, heard: heard.length, label: heard[0]?.frames[0]?.label ?? null, card: card.label };",
    );
    assert_eq!(r["compact"], true, "{r}");
    assert_eq!(r["joins"], 1, "{r}");
    assert_eq!(r["clean"], 29, "{r}");
    assert_eq!(r["heard"], 1, "{r}");
    assert!(r["label"].as_str().unwrap().starts_with("join card at 1.10 s"), "{r}");
    assert!(r["card"].as_str().unwrap().starts_with("join card at 1.10 s"), "{r}");
}

/// A speech service whose join audit flags every one of 20 joins, each with
/// the full sound measures and listen details a real audit carries.
struct FlaggedJoins;
impl pm_mcp::services::Speech for FlaggedJoins {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        let tuples: Vec<Value> = talk().as_array().unwrap().iter().map(|w| json!([w["text"], w["start"], w["end"]])).collect();
        Ok(match args["perceive"].as_str() {
            Some("joins") => {
                let word = json!({"kept": 0.6, "heardAs": "people", "asr": "fragment", "edgeScore": -3.4, "recordedEdgeScore": -0.4, "text": "people", "start": 1.0, "end": 1.4});
                let joins: Vec<Value> = (0..20)
                    .map(|k| json!({"at": 0.2 + 0.3 * k as f64, "outLayer": "clip", "inLayer": "clip", "outSource": 1.0 + k as f64, "inSource": 1.5 + k as f64,
                        "pause": 0.1, "airAfter": 0.05, "airBefore": 0.05,
                        "outWords": "asking all the people", "inWords": "because like I said", "edgeInWord": {"out": "people", "in": null}, "voiceIn": 0.12, "doubled": null,
                        "problems": ["the out edge cuts into “people” while it sounds", "a breath is cut in two (−32 dB at the edge)", "heard: clipped \"people\""],
                        "audio": {"outLevelDb": -18.2, "inLevelDb": -21.9, "stepDb": 3.7, "roomOutDb": -52.1, "roomInDb": -49.3, "roomStepDb": 2.8, "breath": {"side": "out", "db": -32.0, "split": true}, "click": null, "tone": {"outHz": 182.0, "inHz": 176.0}, "curve": (0..40).map(|i| -40.0 + i as f64 * 0.5).collect::<Vec<_>>()},
                        "listen": {"verdict": "clipped:people", "confidence": 0.81, "heard": "asking all the peop because like I said", "expected": "asking all the people because like I said", "flags": ["fragment", "edge"],
                            "words": {"out": word, "in": word}, "nearCutMismatches": 2, "nearCutScore": -2.9, "window": [0.0, 2.0],
                            "judges": {"ear": "clipped:people", "secondEar": "clipped:people", "levels": "clipped:people", "words": "clean", "agree": false, "why": "the ear and the levels agree"}}}))
                    .collect();
                json!({"joins": joins, "listened": {"joins": 20, "verdicts": {"clipped": 20}}})
            }
            Some("dialogue") => json!({"words": tuples, "gaps": []}),
            _ => json!({"status":"done","language":"en","segments":[{"start":0.0,"end":12.0,"text":"talk","words":tuples}]}),
        })
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
}

/// w242: a compact review of 20 joins that all have problems fits what one
/// script returns (it passed 16 KB even compact), each join with what to act on.
#[test]
fn a_compact_review_of_twenty_flagged_joins_fits_one_return() {
    let (_, heard) = rough();
    let f = measured(heard);
    f.host.lock().unwrap().speech = Some(Arc::new(FlaggedJoins));
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[{"type":"set_content","target":"clip","patch":{"embeddedAudio":true}}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    let r = f.script(
        &json!([]),
        "const rv = await pm.review({ listen: true, frames: false, loudness: false, cards: false, compact: true });\n\
         return { bytes: JSON.stringify(rv).length, joins: rv.joins.length, first: rv.joins[0] };",
    );
    assert_eq!(r["joins"], 20, "{r}");
    assert!(num(&r["bytes"]) < 14_000.0, "{r}");
    assert_eq!(r["first"]["listen"]["verdict"], "clipped:people", "{r}");
    assert_eq!(r["first"]["problems"].as_array().unwrap().len(), 3, "{r}");
}

/// w234: the dialogue read a speech service gives, from (text, start, end)
/// words, with a captions service that names each layer it adds and gives
/// each one its own cue text (the next of `cues`).
struct Read234 {
    words: Vec<(&'static str, f64, f64)>,
    cues: Vec<&'static str>,
    made: Mutex<usize>,
}
impl pm_mcp::services::Speech for Read234 {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        let tuples: Vec<Value> = self.words.iter().map(|(t, s, e)| json!([t, s, e])).collect();
        Ok(match args["perceive"].as_str() {
            Some("joins") => json!({"joins": []}),
            Some("dialogue") => json!({"words": tuples, "gaps": []}),
            _ => json!({"status":"done","language":"en","segments":[{"start":0.0,"end":12.0,"text":"talk","words":tuples}]}),
        })
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        let mut n = self.made.lock().unwrap();
        *n += 1;
        let text = self.cues[(*n - 1) % self.cues.len()];
        Ok(json!({"status":"done","cues":1,"language":null,"command":{"type":"add_captions","id":format!("Lcaps{n}"),"name":"Captions","from":0,
            "style":"pop","cues":[{"id":format!("cue{n}"),"start":0.2,"end":1.2,"text":text}]}}))
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
}
fn read234(f: &Fixture, words: Vec<(&'static str, f64, f64)>, cues: Vec<&'static str>) {
    f.host.lock().unwrap().speech = Some(Arc::new(Read234 { words, cues, made: Mutex::new(0) }));
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[{"type":"set_content","target":"clip","patch":{"embeddedAudio":true}}]})));
    ok(s.call("finish_session", json!({"commit":true})));
}
fn talk_tuples() -> Vec<(&'static str, f64, f64)> {
    talk().as_array().unwrap().iter().map(|w| {
        let t: &'static str = Box::leak(w["text"].as_str().unwrap().to_owned().into_boxed_str());
        (t, num(&w["start"]), num(&w["end"]))
    }).collect()
}

/// w234: the types match the runtime: a cut id checks like any other,
/// pm.help takes a namespace's own name (pm.reels sits in the compositions
/// topic), and a review told not to measure the mix says so instead of
/// calling it silent.
#[test]
fn cut_ids_check_help_names_every_namespace_and_an_unmeasured_mix_says_why() {
    let f = Fixture::new();
    read234(&f, talk_tuples(), vec!["Do you know"]);
    let r = f.script(
        &talk(),
        "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: 0.8, punchIn: false });\n\
         const id = pm.ids.cut(t.cutIds[0]);\n\
         let bad = \"\"; try { pm.ids.cut(\"cutnope\"); } catch (e) { bad = String(e); }\n\
         const rv = await pm.review({ frames: false, transcript: false, loudness: false });\n\
         return { id, first: t.cutIds[0], bad, reels: pm.help(\"reels\"), make: pm.help(\"pm.reels.make\").length, cuts: pm.help(\"cuts\").length, unmeasured: rv.loudness.unmeasured };",
    );
    assert_eq!(r["id"], r["first"], "{r}");
    assert!(r["bad"].as_str().unwrap().contains("No cut \"cutnope\""), "{r}");
    assert!(r["reels"].as_str().unwrap().contains("function make("), "{r}");
    assert!(num(&r["make"]) > 100. && num(&r["cuts"]) > 100., "{r}");
    assert!(r["unmeasured"].as_str().unwrap().contains("loudness: false"), "{r}");
}

/// w234: every page of a long compact dialogue read stands on its own: its
/// words with the sentence lines and gaps of those words (the first page
/// left 138 lines out and later pages had none), and the pages of an
/// oversized return parse one by one.
#[test]
fn every_dialogue_page_holds_its_own_lines_and_gaps_and_result_pages_parse() {
    let f = Fixture::new();
    let many: Vec<Value> = (0..6000)
        .map(|i| json!({"text": if i % 9 == 8 { "done." } else { "word" }, "start": 0.2 * i as f64, "end": 0.2 * i as f64 + 0.15}))
        .collect();
    let gaps: Vec<Value> = (0..6000).filter(|i| i % 9 == 8).map(|i| json!({"afterWord": i, "beforeWord": i + 1, "start": 0.2 * i as f64 + 0.15, "end": 0.2 * i as f64 + 0.2, "quiet": true, "says": "quiet", "sound": []})).collect();
    f.host.lock().unwrap().speech = Some(Arc::new(Dialogue { transcript: json!(many), read: json!(many), gaps: json!(gaps) }));
    let r = f.script(
        &json!([]),
        "const a = pm.ids.media(\"a\");\n\
         const pages = [];\n\
         let cursor: number | undefined = 0;\n\
         while (cursor !== undefined && pages.length < 20) {\n\
           const d = await pm.media.dialogue(a, { compact: true, cursor });\n\
           const first = d.words[0][0], last = d.words[d.words.length - 1][0];\n\
           pages.push({ first, last, lines: d.lines.length, linesIn: d.lines.every((l) => l[0] >= first && l[0] <= last), gaps: d.gaps.length, gapsIn: d.gaps.every((g) => (g[0] ?? 0) >= first && (g[0] ?? 0) <= last), size: JSON.stringify(d).length, next: d.nextCursor ?? null });\n\
           cursor = d.nextCursor;\n\
         }\n\
         return pages;",
    );
    let pages = r.as_array().unwrap();
    assert!(pages.len() >= 2, "{r}");
    let mut next = 0.;
    for p in pages {
        assert_eq!(num(&p["first"]), next, "{r}");
        next = num(&p["last"]) + 1.;
        assert!(num(&p["lines"]) >= 1., "every page has its lines: {r}");
        assert!(num(&p["gaps"]) >= 1., "every page has its gaps: {r}");
        assert_eq!(p["linesIn"], true, "{r}");
        assert_eq!(p["gapsIn"], true, "{r}");
        assert!(num(&p["size"]) < 56000., "{r}");
    }
    assert_eq!(next, 6000., "{r}");
    // The whole read, oversized: each page of it is the read with a run of
    // its words.
    let mut s = f.session();
    let big = ok(s.call("run_script", json!({"script": "return await pm.media.dialogue(pm.ids.media(\"a\"), { compact: false } as any) as unknown as Json;"})));
    assert!(big["value"]["overflow"].is_string(), "{big}");
    assert!(big["value"]["page1"]["value"]["words"].as_array().is_some_and(|w| !w.is_empty()), "{big}");
    let two = ok(s.call("run_script", json!({"script": "return pm.result.page(2);"})));
    assert_eq!(two["value"]["page"], 2, "{two}");
    assert!(two["value"]["value"]["words"].as_array().is_some_and(|w| !w.is_empty()), "{two}");
    assert!(two["value"]["value"]["gaps"].as_array().is_some_and(|g| !g.is_empty()), "{two}");
}

/// w234: a caption correction spells the words for every read: the
/// dialogue read, pm.media.words and the edit's transcript say "I
/// interview" where the transcript heard "INEV", on the same indices.
#[test]
fn a_caption_correction_spells_the_words_every_read_uses() {
    let f = Fixture::new();
    read234(&f, vec![("I", 1.0, 1.1), ("got", 1.15, 1.3), ("rich.", 1.35, 1.7), ("INEV", 2.0, 2.3), ("billionaires", 2.35, 2.9), ("for", 2.95, 3.05), ("a", 3.1, 3.15), ("living.", 3.2, 3.6)], vec!["x"]);
    let r = f.script(
        &json!([]),
        "const cap = await pm.captions.add([{ start: 1.4, end: 2.5, text: \"INEV billionaires\" }]);\n\
         const cues = await pm.captions.cues(cap);\n\
         await pm.captions.edit(cap, { op: \"update\", cues: [{ id: cues[0].id, text: \"I interview billionaires\" }] });\n\
         const a = pm.ids.media(\"a\");\n\
         const d = await pm.media.dialogue(a, { compact: true });\n\
         const w = await pm.media.words(a, { dialogue: true, start: 1.9, end: 3 });\n\
         const tr = await pm.timeline.transcript();\n\
         return { d: d.words.map((x) => x[1]), lines: d.lines.map((l) => l[3]), w: w.map((x) => [x[0], x[1]]), text: tr.text };",
    );
    assert_eq!(r["d"][3], "I interview", "{r}");
    assert_eq!(r["d"][4], "billionaires", "{r}");
    assert_eq!(r["w"][0], json!([3, "I interview"]), "{r}");
    assert!(r["text"].as_str().unwrap().contains("I interview billionaires"), "{r}");
    assert!(r["lines"].as_array().unwrap().iter().any(|l| l.as_str().unwrap().contains("I interview billionaires")), "{r}");
}

/// w234: one caption size and band across a reel set: a reel whose words
/// fit only smaller sets the size for all, each says where its captions
/// sit (`placed`, also with no face to clear), and `shared` names it.
#[test]
fn a_reel_set_shares_one_caption_size_and_band() {
    let f = measured(Heard { voice: talk_tuples().iter().map(|(_, a, b)| (*a, *b, -20.)).collect() });
    read234(&f, talk_tuples(), vec!["Do you know", "RELATIONSHIPS. EVERYWHERE."]);
    let r = f.script(
        &json!([]),
        "await pm.compositions.set({ duration: 20 });\n\
         const reels = await pm.reels.make(pm.ids.media(\"a\"), [{ start: 0.8, end: 2.6 }, { start: 3.9, end: 7.4 }], { tighten: false, loudness: false, evenSpeakers: false, frames: false, captions: { style: \"pop\", size: 150 } });\n\
         const sizes = [];\n\
         if (reels.some((x) => x.failed)) return { errors: reels.map((x) => x.error ?? null) } as unknown as Json;\n\
         for (const x of reels) sizes.push(await pm.compositions.with(x.composition, async (p) => (await p.captions.fit(x.captions!.layer)).size));\n\
         return { sizes, caps: reels.map((x) => x.captions), errors: reels.map((x) => x.error ?? null) } as unknown as Json;",
    );
    let sizes = r["sizes"].as_array().unwrap_or_else(|| panic!("{r}"));
    assert_eq!(sizes[0], sizes[1], "one size for the set: {r}");
    assert!(num(&sizes[0]) < 150., "the long words set it: {r}");
    for c in r["caps"].as_array().unwrap() {
        assert!(c["placed"].is_string(), "{r}");
        assert_eq!(c["shared"]["size"], sizes[0], "{r}");
        assert_eq!(c["shared"]["sameBand"], true, "{r}");
        assert_eq!(c["band"], r["caps"][0]["band"], "{r}");
    }
}

/// w234: review reads the edit's wording: a sentence's first word left
/// playing before a cut (or at the end), and an edit that opens on a
/// back-reference to something it doesn't play.
#[test]
fn review_flags_a_dangling_sentence_start_and_a_back_reference_opening() {
    let f = Fixture::new();
    read234(&f, vec![("Hello.", 0.6, 0.9), ("Like", 1.0, 1.2), ("I", 1.25, 1.35), ("said,", 1.4, 1.7), ("it", 1.8, 1.9), ("works.", 1.95, 2.4), ("So", 3.0, 3.2), ("we", 3.25, 3.4), ("go", 3.45, 3.6), ("now.", 3.65, 3.9), ("Then", 4.5, 4.7), ("more.", 4.75, 5.1)], vec!["x"]);
    let r = f.script(
        &json!([]),
        "await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: false, punchIn: false, audio: false, cuts: [{ from: 0, to: 0, kind: \"aside\", reason: \"hello\" }, { from: 7, to: 9, kind: \"aside\", reason: \"we go\" }] });\n\
         const rv = await pm.review({ frames: false, loudness: false });\n\
         return rv.findings.filter((x) => x.kind === \"sentence-start\" || x.kind === \"back-reference\").map((x) => [x.kind, x.message]) as unknown as Json;",
    );
    let found = r.as_array().unwrap();
    assert!(found.iter().any(|x| x[0] == "sentence-start" && x[1].as_str().unwrap().contains("\"So\"")), "{r}");
    assert!(found.iter().any(|x| x[0] == "back-reference" && x[1].as_str().unwrap().contains("like i said")), "{r}");
    assert_eq!(found.len(), 2, "{r}");
}

/// w234: a pause whose word sounds on past its transcript time ("action"
/// rings 0.2 s past its end) is trimmed from where the sound stops instead
/// of held whole (0.44 s pauses stayed in reels).
#[test]
fn a_pause_after_a_word_that_rings_on_is_trimmed_from_the_quiet() {
    let words = json!([{"text":"Take","start":0.7,"end":0.9},{"text":"action","start":1.0,"end":1.5},{"text":"every","start":2.3,"end":2.6},{"text":"day.","start":2.65,"end":3.0}]);
    let f = measured(Heard { voice: vec![(0.7, 0.9, -20.), (1.0, 1.7, -20.), (2.3, 2.6, -20.), (2.65, 3.0, -20.)] });
    let r = tighten(&f, &words, ", deadAir: 0.5, minPiece: false, leave: { withinSentence: 0.1, betweenSentences: 0.15 }");
    let cut: Vec<Value> = ranges(&r).into_iter().filter(|x| num(&x["source"][0]) < 2.3).collect();
    assert_eq!(cut.len(), 1, "{r}");
    assert_eq!(cut[0]["kind"], "pause", "{r}");
    assert!(num(&cut[0]["source"][0]) >= 1.7, "the cut starts after the sound: {r}");
    assert!(num(&cut[0]["source"][1]) <= 2.3, "{r}");
    assert!(r["review"].as_array().unwrap().is_empty(), "{r}");
}

/// w234: a join card shown from a script comes back as an image and as a
/// file the agent can open (`shown`: label and path), even when the script
/// then fails.
#[test]
fn a_shown_join_card_names_its_file_even_when_the_script_fails() {
    let (_, heard) = rough();
    let f = measured(heard);
    f.host.lock().unwrap().speech = Some(Arc::new(HeardJoins));
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[{"type":"set_content","target":"clip","patch":{"embeddedAudio":true}}]})));
    let out = s.call("run_script", json!({"script": "const card = await pm.look.join(1.1, { listen: false });\npm.show(card);\nthrow new Error(\"not clean\");"}));
    let images = out["content"].as_array().unwrap().iter().filter(|c| c["type"] == "image").count();
    assert_eq!(images, 1, "{out}");
    let text: Value = serde_json::from_str(out["content"][0]["text"].as_str().unwrap()).unwrap();
    let shown = &text["shown"][0];
    assert!(shown["label"].as_str().unwrap().starts_with("join card at 1.10 s"), "{text}");
    let path = std::path::PathBuf::from(shown["path"].as_str().unwrap());
    assert!(path.exists() && path.extension().is_some_and(|e| e == "png"), "{text}");
}

/// w234: pm.media.understand is compact unless asked in full: a segment's
/// words are the transcript's words again (a 75 s clip passed 16 KB).
#[test]
fn understand_is_compact_unless_asked_in_full() {
    let f = measured(Heard { voice: talk_tuples().iter().map(|(_, a, b)| (*a, *b, -20.)).collect() });
    read234(&f, talk_tuples(), vec!["x"]);
    let r = f.script(
        &json!([]),
        "const [u] = await pm.media.understand(pm.ids.media(\"a\"));\n\
         const [full] = await pm.media.understand(pm.ids.media(\"a\"), { full: true });\n\
         return { compact: u.compact, seg: u.transcript!.segments![0], words: full.transcript!.words.length, full: full.transcript!.segments[0].words?.length ?? null, size: JSON.stringify(u).length };",
    );
    // w245: compact by default (the transcript as lines, the read as its
    // restarts and fillers with counts), everything with full: true.
    assert!(r["compact"].is_string(), "{r}");
    assert!(r["seg"].is_array() && r["seg"][2].is_string(), "{r}");
    assert_eq!(r["words"], 18, "{r}");
    assert_eq!(r["full"], 18, "{r}");
    assert!(num(&r["size"]) < 16000., "{r}");
}

/// A gate that holds every range over `over` (composition seconds) and cuts
/// the rest where asked.
struct HoldOver(f64, f64);
impl pm_mcp::services::Speech for HoldOver {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, _: &Value) -> pm_mcp::Result<Value> {
        Err(pm_mcp::Error::invalid("no transcription in this test"))
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        let (mut kept, mut held) = (vec![], vec![]);
        for r in args["ranges"].as_array()? {
            let (a, b) = (r[0].as_f64()?, r[1].as_f64()?);
            if a < self.1 && b > self.0 {
                held.push(json!({"range": r, "edge": "start", "at": a, "db": -21.0, "quietBefore": a - 0.1, "quietAfter": b + 0.1, "note": "held for the test"}));
            } else {
                kept.push(json!([a, b]));
            }
        }
        Some(json!({"ranges": kept, "snapped": [], "held": held}))
    }
}

/// w233: a held filler's review item is kept in the project (pm.cuts.held,
/// with its id on the item) until dismissed, and the dead air either side of
/// it is still trimmed (0.72 s before a held "uh" stayed with deadAir 0.3).
#[test]
fn a_held_filler_is_kept_in_the_project_and_its_dead_air_still_goes() {
    let f = Fixture::new();
    // "um" is at source 2.0–2.2: composition 1.5–1.7.
    f.host.lock().unwrap().speech = Some(Arc::new(HoldOver(1.5, 1.7)));
    // 0.8 s of dead air before "um" (deadAir 0.3), 0.2 s after it.
    let words = json!([{"text":"Do","start":1.0,"end":1.2},{"text":"um","start":2.0,"end":2.2},{"text":"go.","start":2.4,"end":2.8}]);
    let r = f.script(&words, "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: 0.3, minPiece: false, cuts: [{ from: 1, to: 1, kind: \"filler\", reason: \"um\" }] });");
    let id = r["review"][0]["held"].as_str().unwrap_or_else(|| panic!("{r}")).to_owned();
    let air: Vec<&Value> = r["ranges"].as_array().unwrap().iter().filter(|x| x["besideHeld"] == true).collect();
    assert_eq!(air.len(), 1, "{r}");
    assert!(air[0]["source"][0].as_f64().unwrap() >= 1.2 && air[0]["source"][1].as_f64().unwrap() <= 2.0, "{r}");
    assert!(air.iter().all(|x| x["kind"] == "pause" && x["compStart"].is_number() && x["start"] == x["compStart"]), "{r}");
    let held = f.script(&words, "return await pm.cuts.held();");
    assert_eq!(held.as_array().unwrap().len(), 1, "{held}");
    assert_eq!(held[0]["id"], id.as_str(), "{held}");
    assert_eq!(held[0]["source"], json!([2, 2.2]), "{held}");
    assert!(held[0]["at"].is_number(), "{held}");
    let gone = f.script(&words, &format!("return await pm.cuts.dismiss({id:?});"));
    assert_eq!(gone["dismissed"], json!([id]), "{gone}");
    assert_eq!(f.script(&words, "return await pm.cuts.held();"), json!([]));
}

/// w233: tighten's total is what the clip plays less on the committed
/// timeline, and each range says it in media seconds (source), where it was
/// in the composition when cut (compStart/compEnd) and where its join is now.
#[test]
fn tighten_reports_what_the_timeline_lost_and_labels_range_times() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Notes(Mutex::new(vec![]))));
    let words = json!([{"text":"Do","start":1.0,"end":1.2},{"text":"it.","start":3.2,"end":3.5},{"text":"Go.","start":5.5,"end":5.8}]);
    let r = f.script(&words, "const before = (await pm.layers.list()).find((l) => l.id === \"clip\")!; const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: 1, minPiece: false }); return { t, before: (before as any).duration ?? null };");
    let t = &r["t"];
    let ranges = t["ranges"].as_array().unwrap();
    assert!(ranges.len() >= 2, "{t}");
    let sum: f64 = ranges.iter().map(|x| x["seconds"].as_f64().unwrap()).sum();
    assert!((t["removed"].as_f64().unwrap() - sum).abs() < 0.02, "{t}");
    for x in ranges {
        assert!(x["start"] == x["compStart"] && x["compStart"].is_number() && x["compEnd"].is_number(), "{x}");
        // A join inside the clip says where it is now (a head trim has no piece before it).
        assert!(x["at"].is_number() || x["compStart"] == 0, "{x}");
        assert!((x["compStart"].as_f64().unwrap() - (x["source"][0].as_f64().unwrap() - 0.5)).abs() < 0.04, "{x}");
    }
}

/// w233: a short piece holding a word the agent kept (keep) is not folded
/// into a long pause before it ("but" after 0.7 s, alone before a cut): both
/// cuts stand and the piece is said (shortKept).
#[test]
fn a_kept_word_is_never_left_after_a_long_pause_by_the_fold() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Notes(Mutex::new(vec![]))));
    let words = json!([{"text":"simple.","start":1.0,"end":1.5},{"text":"but","start":2.2,"end":2.4},{"text":"um","start":2.45,"end":2.6},{"text":"it","start":2.7,"end":2.9},{"text":"works.","start":3.0,"end":3.5}]);
    let r = f.script(&words, "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: 0.3, minPiece: 1, keep: [1], rhythm: \"even\", cuts: [{ from: 2, to: 2, kind: \"filler\", reason: \"um\" }] });");
    assert!(r["shortKept"].as_array().is_some_and(|x| !x.is_empty()), "{r}");
    assert!(r["ranges"].as_array().unwrap().iter().any(|x| x["kind"] == "pause" && x["source"][1].as_f64().unwrap() > 2.1 && x["source"][0].as_f64().unwrap() < 1.6), "{r}");
    assert!(r["ranges"].as_array().unwrap().iter().any(|x| x["kind"] == "pause"), "{r}");
    assert_eq!(r["folded"], json!([]), "{r}");
}

/// w233: pm.media.assignSpeaker keeps who says a stretch of words on the
/// project's media record (applied to every later dialogue read), by the
/// dialogue read's word indices; a later assignment over it replaces it.
#[test]
fn assign_speaker_is_kept_with_the_media() {
    let (words, heard) = rough();
    let f = measured(heard);
    f.host.lock().unwrap().speech = Some(Arc::new(Dialogue { transcript: words.clone(), read: words.clone(), gaps: json!([]) }));
    let r = f.script(&json!([]), "return await pm.media.assignSpeaker(\"a\" as MediaId, [1, 2], 1);");
    assert_eq!(r["text"], "today we", "{r}");
    assert_eq!(r["source"], json!([1.25, 1.8]), "{r}");
    f.script(&json!([]), "return await pm.media.assignSpeaker(\"a\" as MediaId, [1, 2], 0);");
    let doc = f.host.lock().unwrap().read_document(&f.id).unwrap();
    assert_eq!(doc["assets"]["a"]["speakers"], json!([{"start": 1.25, "end": 1.8, "speaker": 0, "text": "today we"}]), "{doc}");
}

/// A dialogue read that names its speakers as the project's media record
/// corrects them, the way the app's speech service does.
struct Corrected;
impl pm_mcp::services::Speech for Corrected {
    fn transcribe(&self, frozen: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        let assigned = frozen.project["assets"][args["assetId"].as_str().unwrap_or("")]["speakers"].clone();
        let words: Vec<Value> = [("One", 1.0, 1.3, 0), ("two", 1.4, 1.7, 0), ("three", 2.0, 2.3, 1), ("four", 2.4, 2.7, 1)]
            .iter()
            .map(|(t, a, b, s)| {
                let mid = (a + b) / 2.;
                let s = assigned.as_array().into_iter().flatten().rev()
                    .find(|r| r["start"].as_f64().unwrap() <= mid && mid <= r["end"].as_f64().unwrap())
                    .map_or(json!(s), |r| r["speaker"].clone());
                json!([t, a, b, s])
            })
            .collect();
        match args["perceive"].as_str() {
            Some("dialogue") => Ok(json!({"words": words, "gaps": [], "speakers": {"count": 2}})),
            _ => Err(pm_mcp::Error::invalid("no transcription in this test")),
        }
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
}

/// w262: a read kept for the same file (the second dialogue read answers at
/// once) names the speakers as corrected since: assignSpeaker counts in the
/// next script's words.
#[test]
fn a_kept_dialogue_read_follows_speaker_corrections() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Corrected));
    {
        let mut h = f.host.lock().unwrap();
        let r = h.revision(&f.id).unwrap();
        h.apply_commands(
            &f.id,
            vec![MediaCommand::AddAsset{asset_id:"k".into(),asset:pm_model::json::parse(r#"{"id":"k","name":"Kept talk","kind":"video","dur":60,"w":1080,"h":1920,"persisted":true,"fingerprint":"v2:kept","sourcePath":"/synthetic/kept.mp4"}"#).unwrap()}.into()],
            "Synthetic fixture",
            Origin::Mcp,
            r,
            1,
        )
        .unwrap();
    }
    let speakers = "return (await pm.media.words({ asset: \"k\" as MediaId })).map((w) => w[4] ?? null) as unknown as Json;";
    assert_eq!(f.script(&json!([]), speakers), json!([0, 0, 1, 1]));
    f.script(&json!([]), "return await pm.media.assignSpeaker(\"k\" as MediaId, [1, 2], 0);");
    assert_eq!(f.script(&json!([]), speakers), json!([0, 0, 0, 1]));
}

/// w238: pm.progress lines reach the call's client while the script runs:
/// the session hands them to its sink, and the stdio server writes each as
/// an MCP progress notification under the client's progressToken.
#[test]
fn script_progress_reaches_the_client_as_notifications() {
    use pm_mcp::transport::{Rpc, ToolConnection};
    let f = Fixture::new();
    let mut s = f.session();
    let lines = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen = lines.clone();
    s.set_progress(Some(Box::new(move |p| seen.lock().unwrap().push(p))));
    let out = ok(s.call("run_script", json!({"script": "pm.progress(\"Reel 1 of 2\", 0, 2); pm.progress(\"Reel 2 of 2\", 1, 2); return 1;"})));
    assert_eq!(out["ok"], true, "{out}");
    let got = lines.lock().unwrap().clone();
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[1]["message"], "Reel 2 of 2", "{got:?}");
    assert_eq!(got[1]["total"], 2, "{got:?}");

    /// A connection whose call reports two progress lines.
    struct Talky;
    impl ToolConnection for Talky {
        fn list(&mut self) -> pm_mcp::Result<Value> {
            Ok(json!([]))
        }
        fn invoke(&mut self, _: &str, _: Value) -> pm_mcp::Result<Value> {
            Ok(json!({"content":[]}))
        }
        fn invoke_progress(&mut self, n: &str, a: Value, on: &mut dyn FnMut(Value)) -> pm_mcp::Result<Value> {
            on(json!({"message":"one"}));
            on(json!({"message":"two"}));
            self.invoke(n, a)
        }
        fn disconnect(&mut self) -> pm_mcp::Result<()> {
            Ok(())
        }
    }
    let mut rpc = Rpc::new(Talky);
    rpc.handle(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}));
    let mut sent = vec![];
    let reply = rpc.handle_with(
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run_script","arguments":{},"_meta":{"progressToken":"t1"}}}),
        &mut |n| sent.push(n),
    );
    assert_eq!(reply.unwrap()["id"], 1);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[0]["method"], "notifications/progress");
    assert_eq!(sent[0]["params"]["progressToken"], "t1");
    assert_eq!(sent[1]["params"]["progress"], 2);
    assert_eq!(sent[1]["params"]["message"], "two");
    // Without a token, no notifications.
    let mut none = vec![];
    rpc.handle_with(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_script","arguments":{}}}), &mut |n| none.push(n));
    assert!(none.is_empty());
}

/// w237: a held option applies whatever cuts came since: only the part of
/// its range that still plays is cut (`cutSource`), one nothing of which
/// plays settles with nothing cut (`already`), and one that is a whole piece
/// between two joins is cut as one with the cuts either side.
#[test]
fn a_held_option_cuts_only_what_still_plays() {
    let f = Fixture::new();
    let r = f.script(
        &json!([]),
        "const clip = pm.ids.layer(\"clip\"), asset = pm.ids.media(\"a\");\n\
         await pm.timeline.cut(clip, [{ start: 2.0, end: 3.0, kind: \"pause\", reason: \"air\", exact: true }]);\n\
         const part = await pm.cuts.apply({ take: \"uh only\", source: [3.0, 4.0], exact: true, asset, kind: \"filler\", reason: \"uh\" });\n\
         const gone = await pm.cuts.apply({ take: \"uh only\", source: [2.6, 3.4], exact: true, asset, kind: \"filler\", reason: \"uh\" });\n\
         await pm.cuts.apply({ take: \"air\", source: [4.5, 5.0], exact: true, asset, kind: \"pause\", reason: \"air\" });\n\
         const whole = await pm.cuts.apply({ take: \"all\", source: [3.9, 4.6], exact: true, asset, kind: \"filler\", reason: \"uh\" });\n\
         const cuts = await pm.cuts.list();\n\
         return { part, gone, whole, cuts: cuts.map((c) => c.source), clips: (await pm.layers.list({ type: \"video\" })).length } as unknown as Json;",
    );
    assert_eq!(r["part"]["applied"], true, "{r}");
    let cs = &r["part"]["cutSource"][0];
    assert!((num(&cs[0]) - 3.5).abs() < 0.04 && (num(&cs[1]) - 4.0).abs() < 0.04, "{r}");
    assert_eq!(r["gone"]["already"], true, "{r}");
    assert_eq!(r["whole"]["applied"], true, "{r}");
    let cuts = r["cuts"].as_array().unwrap();
    assert_eq!(cuts.len(), 1, "one cut where the piece was: {r}");
    assert!((num(&cuts[0][0]) - 2.5).abs() < 0.04 && (num(&cuts[0][1]) - 5.0).abs() < 0.04, "{r}");
    assert_eq!(r["clips"], 2, "{r}");
}

/// w237: `joined: "take"` never takes a conjunction that carries the
/// sentence ("simple, but um it changed"): the filler goes back to review
/// with "but" kept (`joinedKept`) unless a cut names it.
#[test]
fn a_joined_take_keeps_the_conjunction() {
    let words = json!([{"text":"It","start":1.0,"end":1.2},{"text":"is","start":1.25,"end":1.4},{"text":"simple,","start":1.45,"end":1.9},
        {"text":"but","start":2.0,"end":2.15},{"text":"um","start":2.15,"end":2.4},{"text":"it","start":2.6,"end":2.7},{"text":"changed.","start":2.75,"end":3.2}]);
    let f = measured(Heard { voice: vec![(1.0, 1.4, -20.), (1.45, 1.9, -20.), (2.0, 2.4, -20.), (2.6, 3.2, -20.)] });
    let r = tighten(&f, &words, ", deadAir: false, minPiece: false, joined: \"take\", cuts: [{ from: 4, to: 4, kind: \"filler\", reason: \"um\" }]");
    assert_eq!(r["joinedTaken"], json!([]), "{r}");
    assert_eq!(r["joinedKept"][0]["text"], "but", "{r}");
    assert!(r["summary"].as_str().unwrap().contains("joinedKept"), "{r}");
}

/// w237: the transcript reads what plays. A same-word join names "that"
/// once and takes the first delivery: the second still reads. A word a cut
/// names that plays whole with no sound at speaking level (its sound went
/// with the cut) doesn't.
#[test]
fn the_transcript_keeps_a_same_word_join_and_drops_a_silent_named_word() {
    let f = measured(Heard { voice: vec![(1.0, 1.8, -20.), (1.85, 2.15, -20.), (2.2, 2.8, -20.), (3.0, 3.5, -20.), (4.3, 4.8, -20.)] });
    read234(&f, vec![("I'm", 1.0, 1.3), ("a", 1.32, 1.36), ("believer", 1.38, 1.8), ("that", 1.85, 2.0), ("that", 2.0, 2.15), ("you", 2.2, 2.4), ("do.", 2.45, 2.8),
        ("Crazy.", 3.0, 3.5), ("Um", 3.5, 3.56), ("anyways", 4.3, 4.8)], vec!["x"]);
    f.sounding();
    let r = f.script(
        &json!([]),
        "const clip = pm.ids.layer(\"clip\");\n\
         await pm.timeline.cut(clip, [{ start: 3.06, end: 3.7, kind: \"filler\", reason: \"Um\", words: \"Um\", exact: true }]);\n\
         await pm.timeline.cut(clip, [{ start: 1.35, end: 1.53, kind: \"retake\", reason: \"that that\", words: \"that\", exact: true }]);\n\
         const tr = await pm.timeline.transcript();\n\
         return { text: tr.text, words: tr.words.map((w) => w.text).join(\" \") } as unknown as Json;",
    );
    let text = r["text"].as_str().unwrap();
    assert!(text.contains("believer that you"), "{r}");
    assert!(!text.contains("Um"), "{r}");
    // w241: words read as text does (agents join them): no "Um".
    assert_eq!(r["words"], r["text"], "{r}");
}

/// w237: assembled takes start and run whole frames (a reel rebuilt from
/// source ranges ran 124.975 frames a piece).
#[test]
fn assembled_takes_sit_on_whole_frames() {
    let f = Fixture::new();
    let r = f.script(
        &json!([]),
        "const a = pm.ids.media(\"a\");\n\
         const ids = await pm.timeline.assemble([{ media: a, in: 20.0, out: 21.17 }, { media: a, in: 30, out: 31.013 }], { at: 12 });\n\
         const fps = (await pm.project.state()).composition.fps;\n\
         return { fps, clips: (await pm.layers.list()).filter((l) => ids.includes(l.id)).map((l) => [l.start, l.duration]) } as unknown as Json;",
    );
    let fps = num(&r["fps"]);
    for c in r["clips"].as_array().unwrap() {
        for v in [num(&c[0]), num(&c[1])] {
            assert!((v * fps - (v * fps).round()).abs() < 1e-3, "{r}");
        }
    }
}

/// w237: review re-hears only the joins asked (`joins`: cut ids), and an id
/// that isn't a cut here says so.
#[test]
fn review_joins_takes_cut_ids() {
    let f = Fixture::new();
    let r = f.script(
        &json!([]),
        "let bad = \"\"; try { await pm.review({ joins: [\"cutnope\"] }); } catch (e) { bad = String(e); }\n\
         return { bad };",
    );
    assert!(r["bad"].as_str().unwrap().contains("No cut \"cutnope\""), "{r}");
}

/// w237: putting back two cuts beside one piece leaves one clip, even when
/// the first restore put its piece on whole frames (its far end moved under
/// half a frame): "Could not reconnect the two adjacent edits".
#[test]
fn restoring_neighbouring_cuts_leaves_one_clip() {
    let f = Fixture::new();
    let r = f.script(
        &json!([]),
        "const clip = pm.ids.layer(\"clip\");\n\
         await pm.timeline.cut(clip, [{ start: 2.013, end: 2.5, kind: \"pause\", reason: \"a\", exact: true }, { start: 2.6, end: 3.111, kind: \"pause\", reason: \"b\", exact: true }]);\n\
         const cuts = await pm.cuts.list();\n\
         for (const c of cuts) await pm.cuts.restore(c.id);\n\
         return { left: (await pm.cuts.list()).length, clips: (await pm.layers.list({ type: \"video\" })).map((l) => [l.sourceIn, l.sourceOut]) } as unknown as Json;",
    );
    assert_eq!(r["left"], 0, "{r}");
    assert_eq!(r["clips"].as_array().unwrap().len(), 1, "{r}");
}

/// w237: an adjusted cut keeps its words and reason, in pm.cuts.list and in
/// what adjust returns.
#[test]
fn an_adjusted_cut_keeps_its_words_and_reason() {
    let f = Fixture::new();
    let r = f.script(
        &talk(),
        "await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, punchIn: false, audio: false, cuts: [{ from: 9, to: 9, kind: \"filler\", reason: \"asking, said twice\" }] });\n\
         const [c] = await pm.cuts.list();\n\
         const adj = await pm.cuts.adjust(c.id, { inEdge: 0.02, exact: true });\n\
         const [after] = await pm.cuts.list();\n\
         return { before: [c.words, c.reason], adj: [adj.words ?? null, adj.reason ?? null], after: [after.words, after.reason, after.id === c.id] } as unknown as Json;",
    );
    assert_eq!(r["after"][0], r["before"][0], "{r}");
    assert_eq!(r["after"][1], "asking, said twice", "{r}");
    assert_eq!(r["after"][2], true, "{r}");
    assert_eq!(r["adj"][1], "asking, said twice", "{r}");
}

/// w241: held cuts carry their composition. Read from a reel while Main is
/// open, three options applied in a row (earliest first, so each later one
/// must map through the cuts before it) cut the reel's clip exactly where
/// their source ranges say, Main is untouched, and dismiss settles a held id
/// in the composition that holds it.
#[test]
fn held_cuts_apply_and_dismiss_in_their_own_composition() {
    let f = Fixture::new();
    let reel = f.script(
        &json!([]),
        "const id = await pm.compositions.add({ name: \"Reel\", width: 1080, height: 1920, duration: 30 });\n\
         const clips = await pm.compositions.with(id, (p) => p.timeline.assemble([{ media: pm.ids.media(\"a\"), in: 10, out: 40 }]));\n\
         return { id, clip: clips[0] } as unknown as Json;",
    );
    let (comp, clip) = (reel["id"].as_str().unwrap().to_owned(), reel["clip"].as_str().unwrap().to_owned());
    let item = |a: f64, b: f64, w: &str| {
        json!({"kind":"filler","reason":w,"text":w,"words":null,"source":[a,b],"why":"held for the test",
            "options":[{"take":format!("{w} only"),"source":[a,b],"exact":true,"asset":"a","kind":"filler","reason":w}]})
    };
    let mut s = f.session();
    let held = ok(s.call("edit_video", json!({"operation":"hold","compositionId":comp,"layerId":clip,
        "items":[item(12.0, 12.4, "uh"), item(15.0, 15.6, "um"), item(20.0, 20.3, "like"), item(25.0, 25.2, "er")]})));
    ok(s.call("finish_session", json!({"commit":true})));
    assert_eq!(held["clip"]["held"].as_array().map(Vec::len), Some(4), "{held}");
    // Main is the open composition throughout.
    let r = f.script(
        &json!([]),
        &format!(
            "const reel = pm.ids.composition({comp:?});\n\
             const items = await pm.cuts.held(reel);\n\
             const applied = [];\n\
             for (const h of items.slice(0, 3)) applied.push(await pm.cuts.apply(h.options![0]));\n\
             const dismissed = await pm.cuts.dismiss(items[3].id);\n\
             const cuts = await pm.compositions.with(reel, (p) => p.cuts.list());\n\
             return {{ items, applied, dismissed, cuts: cuts.map((c) => c.source), main: (await pm.cuts.list()).length, left: (await pm.cuts.held(reel)).length }} as unknown as Json;"
        ),
    );
    assert!(r["items"].as_array().unwrap().iter().all(|h| h["composition"] == comp.as_str() && h["options"][0]["composition"] == comp.as_str()), "{r}");
    for (k, x) in r["applied"].as_array().unwrap().iter().enumerate() {
        assert_eq!(x["applied"], true, "{k}: {r}");
        assert_eq!(x["composition"], comp.as_str(), "{k}: {r}");
    }
    let want = [(12.0, 12.4), (15.0, 15.6), (20.0, 20.3)];
    let cuts = r["cuts"].as_array().unwrap();
    assert_eq!(cuts.len(), 3, "{r}");
    for (c, (a, b)) in cuts.iter().zip(want) {
        // Exactly where asked, to the frame (cuts sit on whole frames).
        assert!((num(&c[0]) - a).abs() <= 0.5 / 30. + 1e-3 && (num(&c[1]) - b).abs() <= 0.5 / 30. + 1e-3, "{c} vs {a}–{b}: {r}");
    }
    assert_eq!(r["main"], 0, "Main untouched: {r}");
    assert_eq!(r["dismissed"]["dismissed"].as_array().map(Vec::len), Some(1), "{r}");
    assert_eq!(r["left"], 0, "{r}");
}

/// w241: a kept word's release is measured on the sound. "trick." is timed
/// to 2.00 s, its voice runs to 2.03, its "k" closes until 2.08 and bursts
/// to 2.12: the pause after it starts past the burst (the edge used to sit
/// in the closure's quiet and cut the "k"), and the sentences keep air
/// between them (at least 0.09 s left, w244).
#[test]
fn a_pause_never_cuts_a_words_release_and_sentences_keep_their_air() {
    let words = json!([{"text":"That's","start":1.0,"end":1.3},{"text":"the","start":1.32,"end":1.45},{"text":"whole","start":1.47,"end":1.7},
        {"text":"trick.","start":1.72,"end":2.0},{"text":"And","start":4.4,"end":4.6},{"text":"I","start":4.65,"end":4.75},{"text":"know.","start":4.8,"end":5.2}]);
    let f = measured(Heard { voice: vec![(1.0, 1.3, -20.), (1.32, 1.45, -20.), (1.47, 1.7, -20.), (1.72, 2.03, -20.), (2.08, 2.12, -28.), (4.4, 4.6, -20.), (4.65, 4.75, -20.), (4.8, 5.2, -20.)] });
    let r = f.script(&words, "return await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, punchIn: false, minPiece: false });");
    let pause = ranges(&r).into_iter().find(|x| x["kind"] == "pause" && num(&x["source"][0]) > 1.9 && num(&x["source"][1]) < 4.5).unwrap_or_else(|| panic!("{r}"));
    assert!(num(&pause["source"][0]) >= 2.12, "the cut starts past the burst: {pause}");
    // w244: the floor is under the band (heard air runs past the leave:
    // round 10 heard 0.19–0.26 s with a 0.15 s floor), never none.
    assert!(num(&pause["left"]) >= 0.08 && num(&pause["leave"]) >= 0.09, "air between the sentences (about 0.1 s left, on frames): {pause}");
}

/// A picture with no face in it (a ceiling): it changes by `change` across
/// every cut and slides not at all.
struct NoFace {
    change: f64,
}
impl pm_mcp::EngineHook for NoFace {
    fn capture(&self, _: &pm_mcp::CaptureRequest) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn resolve_media(&self, r: &pm_mcp::services::MediaRequest) -> pm_mcp::Result<pm_mcp::media_tools::MediaSource> {
        Picture { change: self.change }.resolve_media(r)
    }
    fn probe(&self, r: &pm_mcp::services::MediaRequest, m: &pm_mcp::media_tools::MediaSource) -> pm_mcp::Result<pm_mcp::media_tools::Probe> {
        Picture { change: self.change }.probe(r, m)
    }
    fn compare_frames(&self, r: &pm_mcp::media_tools::CompareRequest) -> pm_mcp::Result<Vec<f64>> {
        Ok(r.pairs.iter().map(|_| self.change).collect())
    }
    fn compare_pictures(&self, r: &pm_mcp::media_tools::CompareRequest) -> pm_mcp::Result<Vec<pm_mcp::media_tools::PictureCompare>> {
        Ok(r.pairs.iter().map(|_| pm_mcp::media_tools::PictureCompare { change: self.change, shift: Some(0.), faces: [vec![], vec![]] }).collect())
    }
}

/// w241: with no face in the picture (IMG_6254's ceiling), tighten never
/// punches in: each join dissolves (or stays a cut) and says why; an adjust
/// afterwards adds no punch-ins (it keeps the framing each piece had); and
/// review counts a dissolve as hiding the jump.
#[test]
fn no_face_means_no_punch_in_and_adjust_adds_none() {
    let f = Fixture::new();
    f.host.lock().unwrap().engine = Some(Arc::new(NoFace { change: 0.021 }));
    let r = f.script(
        &talk(),
        "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: 0.85, audio: false });\n\
         const c = (await pm.cuts.list())[0];\n\
         const a = await pm.cuts.adjust(c.id, { outEdge: 0.04 });\n\
         const clips = (await pm.layers.list()).filter((l) => l.type === \"video\");\n\
         const pieces = await Promise.all(clips.map((x) => pm.layers.get(x.id)));\n\
         const rv = await pm.review({ frames: false, transcript: false });\n\
         return { t, a, scales: pieces.map((p) => p.properties.find((x) => x.path === 'scale.x')!.value), jumps: rv.findings.filter((f) => f.kind === 'jump-cut').map((f) => f.time) } as unknown as Json;",
    );
    let joins = r["t"]["joins"].as_array().unwrap();
    assert!(!joins.is_empty() && joins.iter().all(|j| j["did"] != "punch-in" && j["did"] != "punch-out" && j["noFace"] == true && j["why"].as_str().unwrap().contains("no face")), "{r}");
    assert_eq!(r["t"]["punchedIn"], json!([]), "{r}");
    assert_eq!(r["a"]["adjusted"], true, "{r}");
    let base = num(&r["scales"][0]);
    assert!(r["scales"].as_array().unwrap().iter().all(|s| num(s) == base), "adjust added no punch-in: {r}");
    assert!(joins.iter().any(|j| j["did"] == "dissolve"), "{r}");
    assert_eq!(r["jumps"], json!([]), "a dissolve hides the jump: {r}");
}

/// w241: `snap: "dip"` stays inside the air asked. Deeper lows wait just
/// outside it (later than the out edge asked, earlier than the in edge):
/// the out edge snaps only earlier and the in edge only later, so the join
/// never comes out with more air than asked (0.49 s for 0.3 asked).
#[test]
fn a_dip_snap_stays_inside_the_air_asked() {
    let mut voice: Vec<(f64, f64, f32)> = talk().as_array().unwrap().iter().map(|w| (num(&w["start"]), num(&w["end"]), -20.)).collect();
    voice.extend([(2.5, 2.66, -55.), (2.66, 2.67, -62.), (2.67, 2.72, -55.), (2.72, 2.75, -75.), (2.75, 3.75, -55.), (3.75, 3.78, -75.), (3.78, 3.83, -55.), (3.83, 3.84, -62.), (3.84, 4.0, -55.)]);
    let f = measured(Heard { voice });
    let r = f.script(
        &talk(),
        "await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: 0.85, punchIn: false, minPiece: false });\n\
         const all = await pm.cuts.list();\n\
         const c = all.find((x) => x.source[0] > 2.4 && x.source[1] < 4.2);\n\
         if (!c) return all.map((x) => x.source) as unknown as Json;\n\
         return await pm.cuts.adjust(c.id, { outAt: 2.7, inAt: 3.8, snap: \"dip\" }) as unknown as Json;",
    );
    let dips = r["dips"].as_array().unwrap_or_else(|| panic!("{r}"));
    let out = dips.iter().find(|d| d["edge"] == "out").unwrap();
    let inn = dips.iter().find(|d| d["edge"] == "in").unwrap();
    assert!(num(&out["at"]) <= 2.7 + 1e-6 && num(&out["at"]) >= 2.64, "out snaps earlier: {r}");
    assert!(num(&inn["at"]) >= 3.8 - 1e-6 && num(&inn["at"]) <= 3.86, "in snaps later: {r}");
}

/// w261: `adjust({ inAt, snap: "dip" })` asked the in edge earlier; the only
/// quiet within reach was back at the old edge, the snap went there, the
/// out edge moved a frame unasked, and the result said adjusted with no
/// miss. A snap never undoes the move asked (the edge is placed as asked,
/// `undone` says where the quiet was), the edge not asked about stays
/// exactly, and `adjusted` counts only the edges asked about.
#[test]
fn a_dip_snap_never_undoes_the_move_and_the_other_edge_stays() {
    let mut voice: Vec<(f64, f64, f32)> = talk().as_array().unwrap().iter().map(|w| (num(&w["start"]), num(&w["end"]), -20.)).collect();
    voice.extend([(2.5, 2.7, -75.), (2.7, 3.84, -50.), (3.84, 3.9, -75.), (3.9, 4.0, -50.)]);
    let f = measured(Heard { voice });
    let r = f.script(
        &talk(),
        "await pm.timeline.cut(pm.ids.layer(\"clip\"), [{ start: 2.1, end: 3.35, kind: \"pause\", reason: \"pause\", exact: true }]);\n\
         const c = (await pm.cuts.list()).find((x) => x.source[0] > 2.4 && x.source[1] < 4.2);\n\
         if (!c) return (await pm.cuts.list()).map((x) => x.source) as unknown as Json;\n\
         const placed = { source: c.source };\n\
         const asked = await pm.cuts.adjust(c.id, { inAt: 3.8, snap: \"dip\" });\n\
         return { placed, asked } as unknown as Json;",
    );
    let (placed, asked) = (&r["placed"], &r["asked"]);
    let was = placed["source"].as_array().unwrap_or_else(|| panic!("{r}")).iter().map(num).collect::<Vec<_>>();
    let now = asked["source"].as_array().unwrap_or_else(|| panic!("{r}")).iter().map(num).collect::<Vec<_>>();
    // The in edge moved the way asked (earlier), never back onto the quiet at the old edge.
    assert!(now[1] < was[1] - 0.03, "the in edge stayed at {}: {r}", now[1]);
    let dip = asked["dips"].as_array().unwrap().iter().find(|d| d["edge"] == "in").unwrap();
    assert!(dip["undone"].is_number(), "{r}");
    // The out edge, not asked about, stayed exactly.
    assert!((now[0] - was[0]).abs() < 1e-3, "the out edge moved {} -> {}: {r}", was[0], now[0]);
    assert!(asked.get("unasked").is_none(), "{r}");
    assert_eq!(asked["adjusted"], true, "{r}");
}

/// w261: breath advice is a media time placed exactly (`inAt`/`outAt`), so
/// following it takes the breath and the gate can't pull the edge back.
#[test]
fn breath_advice_is_an_exact_media_edge() {
    let js = include_str!("../src/script/api.js");
    assert!(js.contains("before ? { outAt: src } : { inAt: src }"), "breath advice names an exact media edge");
}

/// w261: `types` takes any declared type by name (CaptionStyle and
/// PropertyPath come from the registry) and more than eight topics; a name
/// not found is listed in `missing` while the others still come back.
#[test]
fn types_take_type_names_and_many_topics() {
    let f = Fixture::new();
    let mut s = f.session();
    let topics = ["CaptionStyle", "PropertyPath", "TightenOptions", "cuts", "review", "timeline", "captions", "media", "audio", "NoSuchThing"];
    let r = ok(s.call("run_script", json!({"types": topics})));
    let text = r["declarations"].as_str().unwrap_or_else(|| panic!("{r}"));
    assert!(text.contains("interface CaptionStyle"), "{r}");
    assert!(text.contains("type PropertyPath"), "{r}");
    assert!(text.contains("TightenOptions"), "{r}");
    assert_eq!(r["missing"].as_array().map(Vec::len), Some(1), "{r}");
    assert!(r["missing"][0].as_str().unwrap().contains("NoSuchThing"), "{r}");
}

/// A join audit with three joins the ear hears clean or a breath cut (or,
/// `clipped`, the first heard clipped), each with static problems.
struct RankedJoins {
    clipped: bool,
}
impl pm_mcp::services::Speech for RankedJoins {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        let tuples: Vec<Value> = talk().as_array().unwrap().iter().map(|w| json!([w["text"], w["start"], w["end"]])).collect();
        let join = |at: f64, edge: Value, problems: Value, verdict: &str| json!({"at": at, "outLayer": "clip", "inLayer": "clip", "pause": 0.1, "airAfter": 0.05, "airBefore": 0.05,
            "outWords": "it is", "inWords": "simple", "edgeInWord": {"out": edge, "in": null}, "voiceIn": null, "doubled": null, "problems": problems, "audio": null,
            "listen": {"verdict": verdict, "confidence": 0.8, "heard": "it is simple", "expected": "it is simple", "window": [0.0, 2.0]}});
        Ok(match args["perceive"].as_str() {
            Some("joins") => json!({"joins": [
                join(2.0, json!("is"), json!(["the out edge cuts into “is” while it sounds"]), if self.clipped { "clipped:is" } else { "clean" }),
                join(4.0, Value::Null, json!(["the cut splits a breath", "the room tone steps 9.4 dB up at the cut"]), "clean"),
                join(6.0, Value::Null, json!(["heard: a breath plays cut off at the cut"]), "breath-cut"),
            ], "listened": {"joins": 3, "verdicts": {"clean": 2, "breath-cut": 1}}}),
            Some("dialogue") => json!({"words": tuples, "gaps": []}),
            _ => json!({"status":"done","language":"en","segments":[{"start":0.0,"end":12.0,"text":"talk","words":tuples}]}),
        })
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
}

/// w241: one verdict. Each join's problems are ranked; the ear's clean
/// verdict settles a static edge-in-word flag (no cut-in-word finding); a
/// breath cut by ear is worth a listen, not blocking; `ok` means nothing
/// blocking. A join heard clipped blocks.
#[test]
fn review_ranks_join_problems_and_ok_means_nothing_blocking() {
    let run = |clipped: bool| {
        let (_, heard) = rough();
        let f = measured(heard);
        f.host.lock().unwrap().speech = Some(Arc::new(RankedJoins { clipped }));
        let mut s = f.session();
        ok(s.call("apply_commands", json!({"commands":[{"type":"set_content","target":"clip","patch":{"embeddedAudio":true}}]})));
        ok(s.call("finish_session", json!({"commit":true})));
        f.script(
            &json!([]),
            "await pm.timeline.cut(pm.ids.layer(\"clip\"), [{ start: 2.0, end: 2.4, kind: \"pause\", reason: \"air\", exact: true }]);\n\
             return await pm.review({ listen: true, frames: false, loudness: false, compact: false, rubric: { jumpCuts: false } }) as unknown as Json;",
        )
    };
    let r = run(false);
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["blocking"], 0, "{r}");
    assert!(r["findings"].as_array().unwrap().iter().all(|f| f["kind"] != "cut-in-word" && f["rank"] == "listen"), "{r}");
    let joins = r["joins"].as_array().unwrap();
    assert_eq!(joins[0]["rank"], "info", "{r}");
    assert!(joins[0]["settled"].is_string(), "{r}");
    assert_eq!(joins[1]["rank"], "listen", "{r}");
    assert_eq!(joins[2]["rank"], "listen", "{r}");
    assert!(r["verdict"].as_str().unwrap().starts_with("nothing blocking"), "{r}");
    let r = run(true);
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["joins"][0]["rank"], "blocking", "{r}");
    assert!(r["findings"].as_array().unwrap().iter().any(|f| f["kind"] == "cut-in-word" && f["rank"] == "blocking"), "{r}");
}

/// A dialogue read of talk() and a join audit that hears a 9.4 dB voice
/// step at the first join between the open composition's pieces (the voice
/// trails off before it and comes in loud after), none at the second; each
/// piece's voice on average sits at the clip's level.
struct StepJoins;
impl pm_mcp::services::Speech for StepJoins {
    fn transcribe(&self, f: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        let tuples: Vec<Value> = talk().as_array().unwrap().iter().map(|w| json!([w["text"], w["start"], w["end"]])).collect();
        Ok(match args["perceive"].as_str() {
            Some("joins") => {
                let mut pieces: Vec<&Value> = f.project["layers"].as_array().into_iter().flatten().filter(|l| l["type"] == "video").collect();
                pieces.sort_by(|a, b| a["from"].as_f64().unwrap_or(0.).total_cmp(&b["from"].as_f64().unwrap_or(0.)));
                let joins: Vec<Value> = pieces.windows(2).enumerate().map(|(k, p)| {
                    let step = if k == 0 { 9.4 } else { 0. };
                    json!({"at": p[1]["from"], "outLayer": p[0]["id"], "inLayer": p[1]["id"], "problems": [], "edgeInWord": {"out": null, "in": null},
                        "audio": {"levelJumpDb": step, "speechDb": if k == 0 { json!({"out": -27.0, "in": -17.6}) } else { json!({"out": -36.0, "in": -36.0}) }}})
                }).collect();
                json!({"joins": joins})
            }
            Some("dialogue") => json!({"words": tuples, "gaps": []}),
            _ => json!({"status":"done","language":"en","segments":[{"start":0.0,"end":12.0,"text":"talk","words":tuples}]}),
        })
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
}

/// w241: a voice step at one join that per-piece gain leaves (both pieces
/// at the clip's level) is eased there: the quieter side up and the louder
/// down next to the join, half each, back to unity away from it.
#[test]
fn a_voice_step_at_one_join_is_eased_there() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(StepJoins));
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[{"type":"set_content","target":"clip","patch":{"embeddedAudio":true}}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    let r = f.script(
        &json!([]),
        "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: 0.85, punchIn: false, minPiece: false });\n\
         const pieces = await Promise.all(t.clips.map((id) => pm.layers.get(id)));\n\
         return { sound: t.sound ?? null, summary: t.summary, keys: pieces.map((p) => p.properties.find((x) => x.path === 'c.audioGain')?.keyframes.map((k) => k.value) ?? null) } as unknown as Json;",
    );
    let keys = r["keys"].as_array().unwrap();
    let first: Vec<f64> = keys[0].as_array().unwrap_or_else(|| panic!("{r}")).iter().map(num).collect();
    let second: Vec<f64> = keys[1].as_array().unwrap_or_else(|| panic!("{r}")).iter().map(num).collect();
    // (9.4 - 4) / 2 = 2.7 dB each side: ×1.365 on the tail before, ×0.733 on the head after.
    assert!((first.last().unwrap() - 1.365).abs() < 0.01 && (first[0] - 1.).abs() < 1e-6, "{r}");
    assert!((second[0] - 0.733).abs() < 0.01 && (second.last().unwrap() - 1.).abs() < 1e-6, "{r}");
    assert!(r["summary"].as_str().unwrap().contains("voice step"), "{r}");
}


/// w245: reels.make cuts the read's restarts that no cut names (the first
/// "That" of "That that"), says so in `restarts`, and returns compact by
/// default; a low-confidence repeat stays, and `restarts: false` cuts none.
#[test]
fn a_reel_cuts_the_reads_restarts_no_cut_names() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(RestartEar { held: vec![], verdicts: Mutex::new(vec![]), retakes: json!([
        {"kind": "repeat", "phrase": "That", "confidence": "high", "deliveries": [{"fromWord": 6, "toWord": 6, "start": 4.5, "end": 4.7, "text": "That"}, {"fromWord": 7, "toWord": 7, "start": 4.72, "end": 4.9, "text": "that"}]},
        {"kind": "repeat", "phrase": "you can", "confidence": "low", "deliveries": [{"fromWord": 8, "toWord": 9, "text": "you can"}, {"fromWord": 8, "toWord": 9, "text": "you can"}]}
    ]) }));
    let r = f.script(
        &json!([]),
        "const reels = await pm.reels.make(pm.ids.media(\"a\"), [{ start: 4.2, end: 6.2, snap: false, name: \"on\" }, { start: 4.2, end: 6.2, snap: false, restarts: false, name: \"off\" }], { fill: false, captions: false, loudness: false, evenSpeakers: false, frames: false });\n\
         return reels;",
    );
    assert_eq!(r[0]["restarts"], json!([{"words": [6, 6], "text": "That", "source": [4.5, 4.7], "kind": "repeat"}]), "{r}");
    assert!(num(&r[0]["cut"]["cuts"]) >= 1., "{r}");
    assert!(r[0]["cut"]["ranges"].as_array().unwrap().iter().any(|x| x["kind"] == "retake"), "{r}");
    assert!(r[1]["restarts"].is_null(), "{r}");
    assert!(r[1]["cut"]["ranges"].as_array().unwrap().iter().all(|x| x["kind"] != "retake"), "{r}");
    // Compact by default: each join keeps what an agent acts on.
    assert!(r[0]["compact"].is_string(), "{r}");
    for j in r[0]["cut"]["joins"].as_array().unwrap() {
        assert!(j.get("faceJump").is_none(), "{r}");
    }
}

/// A gate that holds every range but an exact one, offering the dip it
/// measured (4.2 dB under the speech).
struct HoldsWithDip;
impl pm_mcp::services::Speech for HoldsWithDip {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        match args["perceive"].as_str() {
            Some("joins") => Ok(json!({"joins": args["at"].as_array().into_iter().flatten().map(|t| json!({"at": t, "problems": [], "listen": {"verdict": "clean", "heard": "it is"}})).collect::<Vec<_>>()})),
            _ => Err(pm_mcp::Error::invalid("no transcription in this test")),
        }
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        let (mut kept, mut held) = (vec![], vec![]);
        for (i, r) in args["ranges"].as_array()?.iter().enumerate() {
            let a = r[0].as_f64()?;
            if args["exact"] == true || args["notes"][i]["exact"] == true {
                kept.push(r.clone());
            } else {
                held.push(json!({"range": r, "edge": "start", "at": a, "sounding": "“It” and “is” where they run together", "db": -21.0,
                    "quietBefore": a - 0.3, "quietAfter": null, "dip": {"at": a + 0.01, "db": -31.0, "belowDb": 4.2}, "note": "held for the test"}));
            }
        }
        Some(json!({"ranges": kept, "snapped": [], "held": held}))
    }
}

/// w245: a reel settles its own held cut when an option needs no choice of
/// words (the exact cut at the measured dip), listens to it, and says so;
/// nothing is left held. settle: false leaves it for the agent.
#[test]
fn a_reel_settles_its_own_held_cut_at_the_measured_dip() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(HoldsWithDip));
    let r = f.script(
        &talk(),
        "const reels = await pm.reels.make(pm.ids.media(\"a\"), [{ start: 0.8, end: 7.4, snap: false, cuts: [{ from: 12, to: 12, kind: \"filler\", reason: \"is\" }] }], { fill: false, tighten: { transcript: { words }, deadAir: false }, captions: false, loudness: false, evenSpeakers: false, frames: false });\n\
         const left = await pm.cuts.held(reels[0].composition);\n\
         const kept = await pm.reels.make(pm.ids.media(\"a\"), [{ start: 0.8, end: 7.4, snap: false, cuts: [{ from: 12, to: 12, kind: \"filler\", reason: \"is\" }] }], { fill: false, tighten: { transcript: { words }, deadAir: false }, captions: false, loudness: false, evenSpeakers: false, frames: false, settle: false });\n\
         return { reel: reels[0], left: left.length, kept: kept[0], keptLeft: (await pm.cuts.held(kept[0].composition)).length };",
    );
    let settled = r["reel"]["settled"].as_array().unwrap();
    assert_eq!(settled.len(), 1, "{r}");
    assert!(settled[0]["take"].as_str().unwrap().contains("lowest point"), "{r}");
    assert_eq!(settled[0]["heard"], "clean", "{r}");
    assert_eq!(r["left"], 0, "{r}");
    assert!(r["reel"]["held"].is_null(), "{r}");
    assert!(r["kept"]["settled"].is_null(), "{r}");
    assert_eq!(r["keptLeft"], 1, "{r}");
}

/// w245: a looser pace asked of a reel is brought to the reels' own, and said.
#[test]
fn a_reel_keeps_a_reels_pace() {
    let f = measured(Heard { voice: talk_tuples().iter().map(|(_, a, b)| (*a, *b, -20.)).collect() });
    let r = f.script(
        &talk(),
        "const reels = await pm.reels.make(pm.ids.media(\"a\"), [{ start: 0.8, end: 7.4, snap: false }], { fill: false, tighten: { transcript: { words }, deadAir: 0.36, minPiece: 1.1 }, captions: false, loudness: false, evenSpeakers: false, frames: false });\n\
         return reels[0];",
    );
    let capped = r["paceCapped"].as_str().unwrap();
    assert!(capped.contains("deadAir 0.36 → 0.2") && capped.contains("minPiece 1.1 → 0.6"), "{r}");
}

/// w245: with lock, the band goes to the clear stretch between the faces
/// of every piece (a low face in one piece, a high one in the other), not
/// the least-covered band that still crosses one; a band asked onto a face
/// goes to the nearest clear place and says so.
#[test]
fn a_locked_band_sits_clear_of_every_face() {
    let f = Fixture::new();
    f.host.lock().unwrap().engine = Some(Arc::new(FaceOverInset));
    let r = f.script(
        &talk(),
        "await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, minPiece: false, punchIn: false, audio: false, cuts: [{ from: 6, to: 8, kind: \"retake\", reason: \"retake\" }] });\n\
         const pieces = await pm.layers.list({ type: \"video\" });\n\
         const late = pieces.find((p) => p.sourceIn > 4)!;\n\
         const cap = await pm.captions.add([{ start: 0.6, end: 1.5, text: \"Do you know\" }, { start: late.start + 0.2, end: late.start + 1, text: \"asking people.\" }], { style: \"pop\" });\n\
         const placed = await pm.captions.place(cap, { lock: true });\n\
         const asked = await pm.captions.place(cap, { lock: true, band: { y: 0.62 } });\n\
         return { placed, asked };",
    );
    // In composition pixels (the 16:9 picture fits 420–1500 px): the face
    // 474–636, the inset from 1338.
    for k in ["placed", "asked"] {
        let b = &r[k]["band"];
        let (y0, y1) = (num(&b[0]), num(&b[1]));
        assert!(y0 >= 636. && y1 <= 1338., "{k} band {y0}–{y1} crosses the face or the inset: {r}");
        assert_eq!(r[k]["clear"], true, "{r}");
    }
    assert!(r["asked"]["askedMoved"].is_string(), "{r}");
}

/// A face high in the frame and a guest's inset low across the caption column (16:9 footage).
struct FaceOverInset;
impl pm_mcp::EngineHook for FaceOverInset {
    fn capture(&self, _: &pm_mcp::CaptureRequest) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn resolve_media(&self, r: &pm_mcp::services::MediaRequest) -> pm_mcp::Result<pm_mcp::media_tools::MediaSource> {
        PieceFaces.resolve_media(r)
    }
    fn probe(&self, r: &pm_mcp::services::MediaRequest, m: &pm_mcp::media_tools::MediaSource) -> pm_mcp::Result<pm_mcp::media_tools::Probe> {
        PieceFaces.probe(r, m)
    }
    fn insets(&self, _: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        Ok(vec![[0.55, 0.85, 0.95, 0.98]])
    }
    fn faces(&self, _: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        Ok(vec![[0.25, 0.05, 0.75, 0.2]])
    }
}

/// w245: with `voice: true` (reels' default) a pause is measured between
/// the voices: the read timed "So" and "then" touching, but the voice of
/// "So" ends 0.35 s before "then" starts, so that air comes down to the
/// leave like any pause.
#[test]
fn a_pause_is_measured_between_the_voices() {
    let words = vec![("So", 1.0, 1.4), ("then", 1.42, 2.0), ("we", 2.02, 2.3), ("went.", 2.32, 2.8), ("Fine.", 3.0, 3.5)];
    let f = measured(Heard { voice: vec![(1.0, 1.25, -20.), (1.6, 2.0, -20.), (2.02, 2.3, -20.), (2.32, 2.8, -20.), (3.0, 3.5, -20.)] });
    read234(&f, words, vec!["x"]);
    let r = f.script(&json!([]), "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: 0.2, minPiece: false, voice: true, punchIn: false });\nconst plain = 0;\nreturn t;");
    let ranges = r["ranges"].as_array().unwrap();
    assert!(ranges.iter().any(|x| x["reason"].as_str().unwrap_or("").contains("between the voices")), "{r}");
}

/// pm.media.locate as a model calls it, through run_script and the tool's
/// own argument check (w246: the host refused `perceive: "locate"` on every
/// call in round 11 although the unit tests passed): the speech service
/// gets the asset and the word, and the script gets its answer.
struct Locates;
impl pm_mcp::services::Speech for Locates {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        assert_eq!(args["perceive"], "locate", "{args}");
        Ok(json!({"word": args["word"], "asset": args["assetId"], "onset": 69.31, "offset": 69.83, "confidence": 0.8}))
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
}
#[test]
fn locate_runs_through_run_script() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Locates));
    let r = f.script(
        &json!([]),
        "const [a, b] = await Promise.all([202, 7].map((w) => pm.media.locate(pm.ids.media(\"a\"), w)));\n\
         return { a, b };",
    );
    assert_eq!(r["a"]["word"], 202, "{r}");
    assert_eq!(r["a"]["asset"], "a", "{r}");
    assert_eq!(r["b"]["offset"], 69.83, "{r}");
}

/// The energy guard (w246): a word timed before it sounds ("Okay" at 2.0–2.2
/// while its voice is at 2.55–2.70) leaves speaking-level sound in the gap
/// after its time. The pause cut there never takes that sound: it trims the
/// quiet on one side of it and says the sound stays.
#[test]
fn a_pause_cut_never_takes_speaking_level_sound() {
    let w = [("guess.", 1.0, 1.9), ("Okay,", 2.0, 2.2), ("bye.", 3.6, 3.9)];
    let voice = vec![(1.0, 1.9, -20.), (2.0, 2.2, -22.), (2.55, 2.70, -18.), (3.6, 3.9, -20.)];
    let words = json!(w.iter().map(|(t, s, e)| json!({"text":t,"start":s,"end":e})).collect::<Vec<_>>());
    let f = measured(Heard { voice });
    let r = tighten(&f, &words, ", deadAir: 0.3");
    let cut = ranges(&r);
    for x in &cut {
        let (a, b) = (num(&x["source"][0]), num(&x["source"][1]));
        assert!(b <= 2.55 || a >= 2.70, "a pause cut takes the sound at 2.55–2.70: {x}");
    }
    let beside: Vec<&Value> = cut.iter().filter(|x| num(&x["source"][0]) >= 2.2 && num(&x["source"][1]) <= 3.6).collect();
    assert_eq!(beside.len(), 1, "{r}");
    assert!(beside[0]["reason"].as_str().unwrap().contains("which stays"), "{r}");
}

/// w247: a reel's speech as heard: talk()'s words read, every range the
/// gate is given kept as asked (`hold`: held instead, with no dip to cut
/// at), joins from the composition's pieces, and listening that calls the
/// first join `left:is` while its out edge is past 6.56 s, where the sound
/// of "is" starts (without `hold`). pm.media.locate finds "is" joined to "simple" with no dip and no
/// hiss, the spectrum turning at 6.78 s; the second ear hears each side as
/// `second` says.
struct SelfCheck {
    hold: bool,
    /// The second ear on each side of the join: "whole", "part" or "missing".
    second: [&'static str; 2],
}
impl pm_mcp::services::Speech for SelfCheck {
    fn transcribe(&self, f: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        let tuples: Vec<Value> = talk().as_array().unwrap().iter().map(|w| json!([w["text"], w["start"], w["end"]])).collect();
        Ok(match args["perceive"].as_str() {
            Some("joins") => {
                // The open composition's layers sit at the root, the others under comps.
                let comp = match args["compositionId"].as_str() {
                    Some(c) if f.project["compId"] != c => &f.project["comps"][c]["layers"],
                    _ => &f.project["layers"],
                };
                let mut pieces: Vec<&Value> = comp.as_array().into_iter().flatten().filter(|l| l["type"] == "video").collect();
                pieces.sort_by(|a, b| a["from"].as_f64().unwrap_or(0.).total_cmp(&b["from"].as_f64().unwrap_or(0.)));
                let mut joins: Vec<Value> = pieces.windows(2).enumerate().map(|(k, p)| {
                    let from = |l: &Value| l["from"].as_f64().unwrap_or(0.);
                    let d = |k: &str| p[0]["d"][k]["v"].as_f64().or(p[0]["d"][k].as_f64());
                    let out = d("trim").unwrap_or(0.) + (from(p[1]) - from(p[0])) * d("speed").unwrap_or(1.);
                    // "is" sounds from 6.56 s, 0.04 s before its word time.
                    let verdict = if k == 0 && !self.hold && out > 6.56 + 1e-6 { "left:is" } else { "clean" };
                    let mut j = json!({"at": p[1]["from"], "outLayer": p[0]["id"], "inLayer": p[1]["id"], "problems": [], "edgeInWord": {"out": null, "in": null},
                        "outWords": "it", "inWords": "simple", "audio": null});
                    if args["listen"] == true {
                        j["listen"] = json!({"verdict": verdict, "confidence": 0.8, "heard": "it is simple", "expected": "it simple", "window": [0.0, 2.0],
                            "secondEar": {"out": {"word": "It", "verdict": self.second[0]}, "in": {"word": "simple.", "verdict": self.second[1]}}, "words": {}});
                        if verdict != "clean" {
                            j["problems"] = json!(["heard: “is” still plays at the cut, a word the cut removes"]);
                        }
                    }
                    j
                }).collect();
                if let Some(want) = args["at"].as_array() {
                    let want: Vec<f64> = want.iter().filter_map(Value::as_f64).collect();
                    joins.retain(|j| j["at"].as_f64().is_some_and(|at| want.iter().any(|t| (at - t).abs() < 0.04)));
                }
                json!({"joins": joins})
            }
            Some("locate") => json!({"asset": "a", "word": args["word"], "text": "is", "start": 6.6, "end": 6.75, "by": "energy",
                "after": {"word": "simple.", "joined": true, "boundary": null, "spectral": {"at": 6.78, "by": "spectrum", "strength": 5.2},
                    "turns": [{"at": 6.78, "by": "spectrum", "strength": 5.2}, {"at": 6.72, "by": "spectrum", "strength": 4.1}]},
                "before": {"word": "It", "joined": false, "gap": [6.55, 6.6]}}),
            Some("dialogue") => json!({"words": tuples, "gaps": []}),
            _ => json!({"status":"done","language":"en","segments":[{"start":0.0,"end":12.0,"text":"talk","words":tuples}]}),
        })
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
    fn gate_cut(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> Option<Value> {
        let (mut kept, mut held) = (vec![], vec![]);
        for (i, r) in args["ranges"].as_array()?.iter().enumerate() {
            if !self.hold || args["exact"] == true || args["notes"][i]["exact"] == true {
                kept.push(r.clone());
            } else {
                let b = r[1].as_f64()?;
                held.push(json!({"range": r, "edge": "end", "at": b, "sounding": "“is” and “simple” where they run together", "db": -22.0,
                    "quietBefore": null, "quietAfter": null, "note": "held for the test: no quiet, no dip"}));
            }
        }
        Some(json!({"ranges": kept, "snapped": [], "held": held}))
    }
}
/// The synthetic talk as the app knows it: 60 s with sound, so reels play it.
struct Sounding;
impl pm_mcp::media::MediaRegistry for Sounding {
    fn state(&self, _: &str, _: &str) -> pm_mcp::media::MediaState {
        pm_mcp::media::MediaState { available: true, duration: Some(60.), has_audio: true, ..Default::default() }
    }
}
fn self_check(hold: bool, second: [&'static str; 2]) -> Fixture {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(SelfCheck { hold, second }));
    f.host.lock().unwrap().media_registry = Some(Arc::new(Sounding));
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[{"type":"set_content","target":"clip","patch":{"embeddedAudio":true}}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    f
}

/// w247: reels.make ends by reviewing the reel with listening: a join heard
/// still playing a word the cut removes gets its edge moved, is heard again
/// and stays fixed (`fixed`), and the reel's `review` says what is left as
/// a later pm.review would: here nothing blocking.
#[test]
fn reels_make_reviews_itself_and_fixes_a_join_it_hears_wrong() {
    let f = self_check(false, ["whole", "whole"]);
    let r = f.script(
        &talk(),
        "const reels = await pm.reels.make(pm.ids.media(\"a\"), [{ start: 0.8, end: 7.4, snap: false, cuts: [{ from: 12, to: 12, kind: \"filler\", reason: \"is\" }] }], { fill: false, tighten: { transcript: { words }, deadAir: false }, captions: false, loudness: false, evenSpeakers: false, frames: false, settle: false });\n\
         const after = await pm.compositions.with(reels[0].composition, (p) => p.review({ listen: true, frames: false, loudness: false, compact: true }));\n\
         return { reel: reels[0], after: { ok: after.ok, verdict: after.verdict } };",
    );
    let reel = &r["reel"];
    let fixed = reel["fixed"].as_array().unwrap_or_else(|| panic!("{r}"));
    assert_eq!(fixed.len(), 1, "{r}");
    assert_eq!(fixed[0]["was"], "left:is", "{r}");
    // Earlier, onto where "is" starts to sound (6.56 s; 0.05 s lands on the
    // frame at 6.567, still in it, so 0.1 s is what it keeps).
    assert!(fixed[0]["did"].as_str().unwrap().contains("outEdge -0.1"), "{r}");
    assert_eq!(reel["review"]["ok"], true, "{r}");
    assert_eq!(r["after"]["ok"], true, "reels.make and a later review agree: {r}");
    assert_eq!(reel["review"]["verdict"], r["after"]["verdict"], "{r}");
}

/// w247: a range can start at a word: the reel starts just before "rich"
/// (word 8), and the sentence snap, which would take it back to "I got",
/// keeps it there.
#[test]
fn a_reel_starts_at_a_word_the_snap_keeps() {
    let f = self_check(false, ["whole", "whole"]);
    let r = f.script(
        &talk(),
        "const reels = await pm.reels.make(pm.ids.media(\"a\"), [{ start: { word: 8 }, end: 7.4 }, { start: 4.4, end: 7.4 }], { fill: false, tighten: false, captions: false, loudness: false, evenSpeakers: false, frames: false });\n\
         return reels;",
    );
    let at = &r[0];
    assert!((num(&at["source"][0]) - 4.375).abs() < 1e-3, "{r}");
    assert_eq!(at["atWords"]["start"]["text"], "rich", "{r}");
    // Without it, the snap takes the start back to the sentence's.
    assert!(num(&r[1]["source"][0]) < 4.0, "{r}");
}

/// w247: a held filler said in one breath with the word it keeps, over a
/// noisy room (no dip, no hiss): pm.cuts.held offers a crossfaded cut where
/// the spectrum turns, and apply keeps it only when both ears hear the kept
/// word whole; the second ear missing part of the kept word puts it back.
#[test]
fn a_noisy_rooms_held_filler_is_cut_where_the_spectrum_turns_if_both_ears_agree() {
    // The kept word ("simple.", after the cut) decides; the other side's
    // word, which the cut doesn't touch, doesn't.
    for (second, applied) in [(["whole", "whole"], true), (["part", "whole"], true), (["whole", "part"], false)] {
        let f = self_check(true, second);
        let r = f.script(
            &talk(),
            "await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, punchIn: false, minPiece: false, cuts: [{ from: 12, to: 12, kind: \"filler\", reason: \"is\" }] });\n\
             const held = await pm.cuts.held();\n\
             const turns = held[0].options.filter((o) => o.twoEars);\n\
             const opt = turns[0];\n\
             const a = await pm.cuts.apply(opt);\n\
             return { opt, turns: turns.map((o) => o.source?.[1]), froms: turns.map((o) => o.source?.[0]), a, left: (await pm.cuts.held()).length };",
        );
        assert_eq!(r["opt"]["boundary"]["by"], "spectrum", "{r}");
        // Each turn is its own option, strongest first; then the gap before
        // "is" (apart from "It", no quiet between), cut from its middle.
        assert_eq!(r["turns"], json!([6.78, 6.72, num(&r["turns"][2])]), "{r}");
        assert_eq!(r["froms"][2], 6.575, "{r}");
        assert_eq!(r["opt"]["source"][1], 6.78, "{r}");
        assert_eq!(r["opt"]["fadeEdge"], "end", "{r}");
        assert_eq!(r["a"]["applied"], applied, "{second:?}: {r}");
        if applied {
            assert_eq!(r["left"], 0, "{r}");
        } else {
            assert!(r["a"]["heard"].as_str().unwrap().starts_with("second-ear:"), "{r}");
            assert_eq!(r["left"], 1, "{r}");
        }
    }
}

/// A join heard as a breath cut off, with the breath 0–0.18 s after the cut
/// (`in`), over a room `speech_over` dB under the speech.
struct BreathJoin {
    speech_over: f64,
}
impl pm_mcp::services::Speech for BreathJoin {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        let tuples: Vec<Value> = talk().as_array().unwrap().iter().map(|w| json!([w["text"], w["start"], w["end"]])).collect();
        Ok(match args["perceive"].as_str() {
            Some("joins") => json!({"joins": [{"at": 2.0, "outLayer": "clip", "inLayer": "clip", "pause": 0.1, "airAfter": 0.05, "airBefore": 0.2,
                "outWords": "it is", "inWords": "simple", "edgeInWord": {"out": null, "in": null}, "voiceIn": null, "doubled": null,
                "problems": ["the cut splits a breath", "heard: a breath plays cut off at the cut"],
                "audio": {"breaths": [{"side": "in", "start": 0.0, "end": 0.18, "touchesCut": true}], "clicks": [], "room": {"db": -40.0, "speechDb": -40.0 + self.speech_over}},
                "listen": {"verdict": "breath-cut", "confidence": 0.6, "heard": "it is simple", "expected": "it is simple", "window": [1.0, 3.0]}}],
                "listened": {"joins": 1, "verdicts": {"breath-cut": 1}}}),
            Some("dialogue") => json!({"words": tuples, "gaps": []}),
            _ => json!({"status":"done","language":"en","segments":[{"start":0.0,"end":12.0,"text":"talk","words":tuples}]}),
        })
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
}

/// w247: a breath-cut verdict says where the breath is and which edge to
/// move by how much (the in edge 0.2 s later, past its end), on the join
/// (`breath`) and in the finding; worth a listen, never blocking; over a
/// noisy room it says the call may be the room's.
#[test]
fn a_breath_cut_says_where_the_breath_is_and_which_edge_to_move() {
    for speech_over in [30., 15.] {
        let (_, heard) = rough();
        let f = measured(heard);
        f.host.lock().unwrap().speech = Some(Arc::new(BreathJoin { speech_over }));
        let mut s = f.session();
        ok(s.call("apply_commands", json!({"commands":[{"type":"set_content","target":"clip","patch":{"embeddedAudio":true}}]})));
        ok(s.call("finish_session", json!({"commit":true})));
        let r = f.script(
            &json!([]),
            "await pm.timeline.cut(pm.ids.layer(\"clip\"), [{ start: 2.0, end: 2.4, kind: \"pause\", reason: \"air\", exact: true }]);\n\
             return await pm.review({ listen: true, frames: false, loudness: false, compact: true, rubric: { jumpCuts: false } }) as unknown as Json;",
        );
        assert_eq!(r["ok"], true, "{r}");
        let f0 = r["findings"].as_array().unwrap().iter().find(|f| f["kind"] == "heard-join").unwrap_or_else(|| panic!("{r}")).clone();
        assert_eq!(f0["rank"], "listen", "{r}");
        let m = f0["message"].as_str().unwrap();
        assert!(m.contains("2–2.18 s") && m.contains("in edge 0.2 s later") && m.contains("inEdge: 0.2"), "{m}");
        let j = &r["joins"][0];
        assert_eq!(j["breath"]["edge"]["inEdge"], 0.2, "{r}");
        assert_eq!(j["breath"]["side"], "after", "{r}");
        assert_eq!(m.contains("noisy"), speech_over < 24., "{m}");
        assert_eq!(j["breath"]["noisy"].is_string(), speech_over < 24., "{r}");
    }
}

/// Vertical footage of a speaker who walks up to the camera: the face high
/// in the early piece and large and low in the late one, a guest's inset in
/// the lower right throughout.
struct WalkingUp;
impl pm_mcp::EngineHook for WalkingUp {
    fn capture(&self, _: &pm_mcp::CaptureRequest) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn resolve_media(&self, r: &pm_mcp::services::MediaRequest) -> pm_mcp::Result<pm_mcp::media_tools::MediaSource> {
        PieceFaces.resolve_media(r)
    }
    fn probe(&self, r: &pm_mcp::services::MediaRequest, m: &pm_mcp::media_tools::MediaSource) -> pm_mcp::Result<pm_mcp::media_tools::Probe> {
        PieceFaces.probe(r, m)
    }
    fn insets(&self, _: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        Ok(vec![[0.55, 0.7, 0.95, 0.95]])
    }
    fn faces(&self, r: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        let late = r.frames.first().is_some_and(|f| f.source > 4.3);
        Ok(vec![if late { [0.25, 0.45, 0.75, 0.62] } else { [0.25, 0.05, 0.75, 0.2] }])
    }
}

/// w247: no stretch of the safe zone clears every face and inset (the face
/// comes down into the lower band in one short piece), so the captions keep
/// the lower band that is clear for most of them; the cue over the low face
/// never hops above the head into the upper half.
#[test]
fn captions_keep_the_lower_band_clear_for_most_of_the_reel() {
    let f = Fixture::new();
    f.host.lock().unwrap().engine = Some(Arc::new(WalkingUp));
    let r = f.script(
        &talk(),
        "await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, minPiece: false, punchIn: false, audio: false, cuts: [{ from: 6, to: 8, kind: \"retake\", reason: \"retake\" }] });\n\
         const pieces = await pm.layers.list({ type: \"video\" });\n\
         const late = pieces.find((p) => p.sourceIn > 4)!;\n\
         const cap = await pm.captions.add([{ start: 0.6, end: 3.0, text: \"Do you know\" }, { start: late.start + 0.2, end: late.start + 1, text: \"asking people.\" }], { style: \"pop\" });\n\
         return await pm.captions.place(cap) as unknown as Json;",
    );
    let (y0, y1) = (num(&r["band"][0]), num(&r["band"][1]));
    assert!(r["lowerBand"]["clearFor"].as_f64().unwrap_or(0.) >= 0.6, "{r}");
    // The safe zone is 12–80% of 1920 px: its lower half from 883 px.
    assert!((y0 + y1) / 2. >= 883., "the lower half: {r}");
    // In composition pixels (the 16:9 picture fits 420–1500 px): clear of
    // the early face (to 636) and the inset (from 1176).
    assert!(y0 >= 636. && y1 <= 1176., "{r}");
    for m in r["movedCues"].as_array().unwrap() {
        assert!(num(&m["by"]) + (y0 + y1) / 2. >= 883., "a cue moved over the head: {r}");
    }
}

/// w247: an applied cut that would leave a sliver of a piece (under 4
/// frames, no word in it) between itself and the cut beside it takes the
/// sliver along and is cut as one with that cut: no flash frame.
#[test]
fn an_applied_cut_takes_a_wordless_sliver_beside_another_cut() {
    let f = self_check(false, ["whole", "whole"]);
    let r = f.script(
        &talk(),
        "await pm.timeline.cut(pm.ids.layer(\"clip\"), [{ start: 2.0, end: 2.4, kind: \"pause\", reason: \"air\", exact: true }]);\n\
         const a = await pm.cuts.apply({ source: [2.95, 3.3], exact: true, asset: pm.ids.media(\"a\"), kind: \"pause\", reason: \"more air\", take: \"air\" });\n\
         const pieces = (await pm.layers.list({ type: \"video\" })).map((x) => ({ start: x.start, end: x.end }));\n\
         return { a, pieces, cuts: (await pm.cuts.list()).map((c) => c.source) };",
    );
    assert_eq!(r["a"]["applied"], true, "{r}");
    for p in r["pieces"].as_array().unwrap() {
        assert!(num(&p["end"]) - num(&p["start"]) >= 3. / 30. - 1e-6, "a flash piece is left: {r}");
    }
    let cuts = r["cuts"].as_array().unwrap();
    assert_eq!(cuts.len(), 1, "one cut where the two meet: {r}");
    assert!((num(&cuts[0][0]) - 2.5).abs() < 0.02 && (num(&cuts[0][1]) - 3.3).abs() < 0.02, "{r}");
}

/// A speaker whose face sits low (under it, only the inset): the one
/// stretch clear of every face and inset is above the head, while the band
/// under the chin is clear for most of the captions.
struct LowFace;
impl pm_mcp::EngineHook for LowFace {
    fn capture(&self, _: &pm_mcp::CaptureRequest) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn resolve_media(&self, r: &pm_mcp::services::MediaRequest) -> pm_mcp::Result<pm_mcp::media_tools::MediaSource> {
        PieceFaces.resolve_media(r)
    }
    fn probe(&self, r: &pm_mcp::services::MediaRequest, m: &pm_mcp::media_tools::MediaSource) -> pm_mcp::Result<pm_mcp::media_tools::Probe> {
        PieceFaces.probe(r, m)
    }
    fn insets(&self, _: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        Ok(vec![[0.55, 0.7, 0.95, 0.95]])
    }
    fn faces(&self, r: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        let late = r.frames.first().is_some_and(|f| f.source > 4.3);
        Ok(vec![if late { [0.25, 0.42, 0.75, 0.6] } else { [0.25, 0.05, 0.75, 0.25] }])
    }
}

/// w247 (Sol's round-11 reel 3): a stretch clear of every face and inset
/// above the head loses to the lower band clear for most of the captions.
#[test]
fn a_lower_band_clear_for_most_beats_a_clear_band_over_the_head() {
    let f = Fixture::new();
    f.host.lock().unwrap().engine = Some(Arc::new(LowFace));
    let r = f.script(
        &talk(),
        "await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: false, minPiece: false, punchIn: false, audio: false, cuts: [{ from: 6, to: 8, kind: \"retake\", reason: \"retake\" }] });\n\
         const pieces = await pm.layers.list({ type: \"video\" });\n\
         const late = pieces.find((p) => p.sourceIn > 4)!;\n\
         const cap = await pm.captions.add([{ start: 0.6, end: 3.0, text: \"Do you\" }, { start: late.start + 0.2, end: late.start + 1, text: \"asking\" }], { style: { preset: \"pop\", maxLines: 1 } });\n\
         return await pm.captions.place(cap) as unknown as Json;",
    );
    let (y0, y1) = (num(&r["band"][0]), num(&r["band"][1]));
    assert!((y0 + y1) / 2. >= 883., "the band went over the head: {r}");
    assert!(r["lowerBand"]["clearFor"].as_f64().unwrap_or(0.) >= 0.6, "{r}");
    // Clear of the early face (to 0.25 of the 16:9 picture: 690 px) and the inset (from 1176).
    assert!(y0 >= 690. && y1 <= 1176., "{r}");
}

/// w252: 16:9 interview footage with burnt-in subtitles across the bottom,
/// a graphic in the top right and a camera change at source 6 s (the face
/// at x 0.42–0.52 before it, 0.62–0.70 after).
struct Burnt;
impl Burnt {
    fn face(t: f64) -> [f64; 4] {
        if t < 6. { [0.42, 0.15, 0.52, 0.40] } else { [0.62, 0.20, 0.70, 0.42] }
    }
}
impl pm_mcp::EngineHook for Burnt {
    fn capture(&self, _: &pm_mcp::CaptureRequest) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn resolve_media(&self, _: &pm_mcp::services::MediaRequest) -> pm_mcp::Result<pm_mcp::media_tools::MediaSource> {
        Ok(pm_mcp::media_tools::MediaSource { asset: json!({"id":"a","name":"Synthetic talk","kind":"video"}), duration: Some(60.), proxy: false, layer: None })
    }
    fn probe(&self, _: &pm_mcp::services::MediaRequest, _: &pm_mcp::media_tools::MediaSource) -> pm_mcp::Result<pm_mcp::media_tools::Probe> {
        Ok(pm_mcp::media_tools::Probe { format: Some("mov/mp4".into()), duration: Some(60.), start: 0., bitrate_kbps: None,
            video: vec![json!({"index":0,"codec":"h264","width":1920,"height":1080,"fps":25})], audio: vec![], other_streams: 0 })
    }
    fn compare_frames(&self, r: &pm_mcp::media_tools::CompareRequest) -> pm_mcp::Result<Vec<f64>> {
        Ok(r.pairs.iter().map(|&(a, b)| if a < 6. - 1e-6 && b >= 6. - 1e-6 { 0.6 } else { 0.01 }).collect())
    }
    fn insets(&self, _: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        Ok(vec![])
    }
    fn faces(&self, r: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        Ok(vec![Self::face(r.frames.first().map_or(0., |f| f.source))])
    }
    fn layout(&self, r: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<pm_mcp::media_tools::Layout> {
        Ok(pm_mcp::media_tools::Layout {
            frames: r.frames.iter().map(|f| pm_mcp::media_tools::FrameLayout {
                faces: vec![Self::face(f.source)],
                text: vec![[0.2, 0.82, 0.8, 0.875], [0.27, 0.885, 0.73, 0.935]],
                ..Default::default()
            }).collect(),
            graphics: vec![[0.88, 0.04, 0.97, 0.10]],
        })
    }
}

/// A 16:9 clip of the Burnt footage in the 9:16 composition, letterboxed
/// as an insert places it (source = composition + 0.5).
fn burnt() -> Fixture {
    let f = Fixture::new();
    f.host.lock().unwrap().engine = Some(Arc::new(Burnt));
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"set_layer","target":"clip","patch":{"name":"Talk"}},
        {"type":"set_property","target":"clip","path":"c.fit","value":"contain","mode":"static"}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    f
}

/// Each piece's window on its source (fractions of the frame) from its
/// transform: the 1920×1080 picture contained in the clip's own box.
fn window(layer: &Value) -> [f64; 4] {
    let v = |path: &str| layer["p"][path]["v"].as_f64().or_else(|| layer["p"][path].as_f64()).unwrap();
    let (s, px, py) = (v("scale.x") / 100., v("position.x"), v("position.y"));
    let box_ = |k: &str| layer["d"][k].as_f64().or_else(|| layer["content"][k].as_f64()).unwrap_or(if k == "w" { 1080. } else { 1920. });
    let k = (box_("w") / 1920.).min(box_("h") / 1080.);
    let (vw, vh) = (1920. * k * s, 1080. * k * s);
    let (cw, ch) = (1080. / vw, 1920. / vh);
    let (cu, cv) = (0.5 - (px - 540.) / vw, 0.5 - (py - 960.) / vh);
    [cu - cw / 2., cv - ch / 2., cu + cw / 2., cv + ch / 2.]
}
fn whole_or_out(b: [f64; 4], w: [f64; 4]) -> bool {
    let inside = b[0] >= w[0] - 1e-6 && b[2] <= w[2] + 1e-6 && b[1] >= w[1] - 1e-6 && b[3] <= w[3] + 1e-6;
    let out = b[2] <= w[0] + 1e-6 || b[0] >= w[2] - 1e-6 || b[3] <= w[1] + 1e-6 || b[1] >= w[3] - 1e-6;
    inside || out
}

/// w252: reframing a 16:9 clip into 9:16 splits it at the camera change,
/// frames each shot on its face and keeps the burnt-in subtitles and the
/// graphic wholly in frame or wholly out, never cut.
#[test]
fn reframe_frames_each_shot_and_keeps_burnt_in_text_whole_or_out() {
    let f = burnt();
    let r = f.script(&talk(), "return await pm.reframe.clips();");
    assert_eq!(r["shots"], json!(2), "{r}");
    assert_eq!(r["split"].as_array().map(Vec::len), Some(1), "split at the camera change: {r}");
    assert!((num(&r["split"][0]["at"]) - 5.5).abs() < 0.07, "within a frame or two of source 6 s: {r}");
    let mut pieces: Vec<Value> = f.layers().into_iter().filter(|l| l["type"] == "video").collect();
    pieces.sort_by(|a, b| a["from"].as_f64().unwrap().total_cmp(&b["from"].as_f64().unwrap()));
    assert_eq!(pieces.len(), 2, "{r}");
    for (k, l) in pieces.iter().enumerate() {
        let w = window(l);
        assert!(w[0] >= -1e-6 && w[2] <= 1. + 1e-6 && w[1] >= -1e-6 && w[3] <= 1. + 1e-6, "the frame stays covered: {w:?} {} {}", l["d"], l["p"]);
        for b in [[0.2, 0.82, 0.8, 0.875], [0.27, 0.885, 0.73, 0.935], [0.88, 0.04, 0.97, 0.10]] {
            assert!(whole_or_out(b, w), "piece {k}: {b:?} cut by the window {w:?}: {r}");
        }
        let face = Burnt::face(if k == 0 { 1. } else { 8. });
        let (fx, cu) = ((face[0] + face[2]) / 2., (w[0] + w[2]) / 2.);
        assert!((fx - cu).abs() < 0.12 * (w[2] - w[0]), "piece {k}: the face is placed in the middle: face {fx}, window {w:?}");
        assert!(face[1] >= w[1] && face[3] <= w[3], "piece {k}: the whole face in frame: {w:?}");
        // The subtitles go out of frame by zooming past the fill, not off a face.
        assert!(w[3] <= 0.82 + 1e-6, "piece {k}: the subtitles are out: {w:?}");
    }
    assert!(r["summary"].as_str().unwrap().contains("kept out"), "{r}");
}

/// A cut in a composition whose shots are fitted over blurred copies cuts
/// the shots, and the copies follow: it picked the copy, left its shot where
/// it was and was refused as doubled audio.
#[test]
fn a_cut_across_a_fitted_shot_cuts_the_shot_and_its_fill_follows() {
    let f = burnt();
    let r = f.script(
        &talk(),
        "await pm.reframe.clips(undefined, { layout: \"fit\" });\n\
         const spans = async (fill: boolean) => (await pm.layers.list({ type: \"video\" })).filter((l) => /blurred fill/.test(l.name) === fill).map((l) => [l.start, l.duration]).sort((a, b) => a[0] - b[0]);\n\
         const before = await spans(false);\n\
         const cut = await pm.timeline.cut([{ start: 2, end: 3, kind: \"other\", reason: \"aside\" }], { exact: true });\n\
         return { before, removed: cut.removed, shots: await spans(false), fills: await spans(true) };",
    );
    assert!((num(&r["removed"]) - 1.).abs() < 0.05, "{r}");
    let total = |of: &Value| of.as_array().unwrap().iter().map(|x| num(&x[1])).sum::<f64>();
    assert!((total(&r["before"]) - total(&r["shots"]) - 1.).abs() < 0.05, "{r}");
    assert_eq!(r["shots"], r["fills"], "each copy lies under its shot: {r}");
}

/// w252: reels.make frames each reel per shot, and the dissolves it laid
/// between pieces whose framing then differs become cuts.
#[test]
fn reels_frame_per_shot_and_no_dissolve_spans_a_framing_change() {
    let f = burnt();
    let r = f.script(
        &talk(),
        "await pm.compositions.set({ duration: 20 });\n\
         const [reel] = await pm.reels.make(pm.ids.media(\"a\"), [{ start: 0.8, end: 11.5 }], { tighten: { transcript: { words }, audio: false }, captions: false, loudness: false, evenSpeakers: false, quick: true, snap: false });\n\
         const ls = await pm.compositions.with(reel.composition, async (p) => p.layers.get((await p.layers.list({ type: \"video\" })).map((x) => x.id)));\n\
         return { framing: reel.framing, layers: (ls as any[]).map((d) => ({ id: d.id, start: d.start, transitions: d.transitions ?? null, content: { w: d.content?.w?.v ?? d.content?.w, h: d.content?.h?.v ?? d.content?.h }, p: Object.fromEntries(d.properties.filter((q: any) => /^(scale|position)\\.[xy]$/.test(q.path)).map((q: any) => [q.path, { v: q.value }])) })) };",
    );
    assert!(r["framing"]["summary"].is_string(), "{r}");
    assert_eq!(r["framing"]["shots"], json!(2), "{r}");
    let layers = r["layers"].as_array().unwrap();
    for l in layers {
        let w = window(l);
        for b in [[0.2, 0.82, 0.8, 0.875], [0.27, 0.885, 0.73, 0.935]] {
            assert!(whole_or_out(b, w), "{b:?} cut by {w:?}: {r}");
        }
    }
    let mut sorted: Vec<&Value> = layers.iter().collect();
    sorted.sort_by(|a, b| num(&a["start"]).total_cmp(&num(&b["start"])));
    for pair in sorted.windows(2) {
        let differ = ["scale.x", "position.x", "position.y"].iter().any(|k| (num(&pair[0]["p"][k]["v"]) - num(&pair[1]["p"][k]["v"])).abs() > 0.5);
        if differ {
            assert!(pair[0]["transitions"]["out"].is_null(), "a dissolve across a framing change: {r}");
        }
    }
}

/// w252: keyframes.set takes composition times: the keys land at the
/// layer's own times (composition − start), and keep their composition
/// times through a split and a head trim of the piece holding them.
#[test]
fn keyframes_land_at_composition_times_through_split_and_trim() {
    let f = Fixture::new();
    let r = f.script(
        &talk(),
        "const tail = await pm.timeline.split(pm.ids.layer(\"clip\"), 3);\n\
         await pm.keyframes.set(tail, \"position.x\", [{ time: 4, value: 0 }, { time: 10, value: 1080 }]);\n\
         await pm.keyframes.set(tail, \"scale.x\", [{ time: 4, value: 100 }, { time: 10, value: 150 }]);\n\
         const read = async () => ((await pm.layers.get(tail)) as any).properties.filter((q: any) => q.path === \"position.x\" || q.path === \"scale.x\").map((q: any) => q.keyframes.map((k: any) => k.time));\n\
         const set = await read();\n\
         const back = await pm.timeline.split(tail, 7);\n\
         const split = await read();\n\
         await pm.timeline.trim(tail, { start: 3.6 });\n\
         const trimmed = await read();\n\
         return { tail, set, split, trimmed, back };",
    );
    let doc = f.layers();
    let tail = doc.iter().find(|l| l["id"] == r["tail"]).unwrap();
    let from = tail["from"].as_f64().unwrap();
    assert!((from - 3.6).abs() < 0.04, "{r}");
    let local: Vec<f64> = tail["p"]["position.x"]["kf"].as_array().unwrap().iter().map(|k| k["t"].as_f64().unwrap()).collect();
    assert!((local[0] + from - 4.).abs() < 1e-3 && (local[1] + from - 10.).abs() < 1e-3, "keys at composition 4 and 10 s: local {local:?} from {from}: {r}");
    for k in ["set", "split", "trimmed"] {
        assert_eq!(r[k], json!([[4, 10], [4, 10]]), "{k}: {r}");
    }
    let back = doc.iter().find(|l| l["id"] == r["back"]).unwrap();
    let bl: Vec<f64> = back["p"]["position.x"]["kf"].as_array().unwrap().iter().map(|k| k["t"].as_f64().unwrap() + back["from"].as_f64().unwrap()).collect();
    assert!((bl[0] - 4.).abs() < 1e-3 && (bl[1] - 10.).abs() < 1e-3, "the split-off piece keeps them too: {bl:?}");
}

/// w252: after a split, a ripple delete, a move and a trim by hand, every
/// recorded cut still says where its join is, joins the pieces either side
/// of it, and can be put back.
#[test]
fn cut_records_stay_true_through_hand_edits() {
    let f = Fixture::new();
    let r = f.script(
        &talk(),
        "const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, deadAir: 0.85, leave: {}, audio: false, punchIn: false, jumpCuts: false });\n\
         const pieces = (await pm.layers.list({ type: \"video\" })).sort((a, b) => a.start - b.start);\n\
         // Split the second piece in its middle: the join before it is still one record.\n\
         const p1 = pieces[1];\n\
         const at = Math.round(((p1.start + p1.end) / 2) * 30) / 30;\n\
         await pm.timeline.split(p1.id, at);\n\
         const listed = await pm.cuts.list();\n\
         const layers = (await pm.layers.list({ type: \"video\" })).map((l) => ({ id: l.id, start: l.start, end: l.end }));\n\
         const restored = await pm.cuts.restore(listed[0].id);\n\
         return { at, cuts: t.cuts, listed: listed.map((c) => ({ id: c.id, at: c.at, joins: c.joins })), layers, restored: restored.restored };",
    );
    let listed = r["listed"].as_array().unwrap();
    assert!(!listed.is_empty(), "{r}");
    let layers = r["layers"].as_array().unwrap();
    for c in listed {
        let at = num(&c["at"]);
        // No record at the split (it leaves nothing out).
        assert!((at - num(&r["at"])).abs() > 1e-3, "{c} is listed at the split: {r}");
        let side = |k: &str| layers.iter().find(|l| l["id"] == c["joins"][k]);
        let (inn, out) = (side("in"), side("out"));
        assert!(inn.is_some() || out.is_some(), "{c} joins no piece: {r}");
        if let Some(l) = inn {
            assert!((num(&l["start"]) - at).abs() < 1e-3, "{c} isn't where its later piece begins: {r}");
        }
        if let Some(l) = out {
            assert!((num(&l["end"]) - at).abs() < 1e-3, "{c} isn't where its earlier piece ends: {r}");
        }
        // A side with no piece is the composition's end (a cut of the tail).
        if inn.is_none() {
            assert!(layers.iter().all(|l| num(&l["end"]) <= at + 1e-3), "{c} lost the piece after it: {r}");
        }
    }
    assert_eq!(r["restored"], r["listed"][0]["id"], "{r}");
}

/// w252: a move past the composition's end grows it (unless extend: false),
/// and a ripple trim closes up what it takes out.
#[test]
fn moves_past_the_end_grow_the_composition_and_ripple_trims_close_up() {
    let f = Fixture::new();
    let r = f.script(
        &talk(),
        "const tail = await pm.timeline.split(pm.ids.layer(\"clip\"), 6);\n\
         const moved = await pm.timeline.move(tail, { delta: 2 });\n\
         const grown = (await pm.project.state()).composition.duration;\n\
         let refused = null;\n\
         try { await pm.timeline.move(tail, { delta: 2, extend: false }); } catch (e) { refused = String(e); }\n\
         await pm.timeline.move(tail, { delta: -2 });\n\
         const before = (await pm.project.state()).composition.duration;\n\
         const trimmed = await pm.timeline.trim(pm.ids.layer(\"clip\"), { end: 5 }, { ripple: true, reason: \"tighter ending\" });\n\
         const after = (await pm.project.state()).composition.duration;\n\
         const tailNow = (await pm.layers.list({ type: \"video\" })).find((l) => l.id === tail)!;\n\
         return { moved, grown, refused, before, after, tailStart: tailNow.start, trimmed, cuts: (await pm.cuts.list()).map((c) => c.kind) };",
    );
    assert!((num(&r["grown"]) - 13.5).abs() < 0.05, "{r}");
    assert!(r["moved"]["extended"].is_object(), "{r}");
    assert!(r["refused"].as_str().is_some_and(|e| e.contains("extend: false")), "{r}");
    assert!((num(&r["tailStart"]) - 5.).abs() < 0.04, "the clip after closes up: {r}");
    assert!((num(&r["before"]) - num(&r["after"]) - 1.).abs() < 0.05, "{r}");
    assert_eq!(r["cuts"], json!(["other"]), "the ripple trim is recorded: {r}");
}


/// The source spans the clip's pieces play, in order.
fn played(f: &Fixture) -> Vec<(f64, f64)> {
    let v = |x: &Value| x["v"].as_f64().or(x.as_f64()).unwrap_or(0.);
    let mut out: Vec<(f64, f64)> = f
        .layers()
        .iter()
        .filter(|l| l["type"] == "video")
        .map(|l| {
            let a = v(&l["d"]["trim"]);
            let sp = l["d"]["speed"]["v"].as_f64().or(l["d"]["speed"].as_f64()).unwrap_or(1.);
            (a, a + num(&l["dur"]) * sp)
        })
        .collect();
    out.sort_by(|x, y| x.0.total_cmp(&y.0));
    out
}
fn plays(f: &Fixture, a: f64, b: f64) -> bool {
    played(f).iter().any(|(x, y)| *x <= a + 1e-3 && *y >= b - 1e-3)
}
/// A line, a 5.7 s stretch with a title card in it (source 3.0–7.0), the
/// next line; the voice where the words are.
fn carded() -> (Value, Heard) {
    let w = [("So", 1.00, 1.20), ("today", 1.25, 1.60), ("we", 1.65, 1.80), ("talk.", 1.85, 2.30), ("Next", 8.00, 8.30), ("one.", 8.35, 8.80), ("Done.", 9.20, 9.70)];
    let voice = w.iter().map(|(_, a, b)| (*a, *b, -20.)).collect();
    (json!(w.iter().map(|(t, s, e)| json!({"text":t,"start":s,"end":e})).collect::<Vec<_>>()), Heard { voice })
}

/// protect: [[s, e]] keeps a section whole through a cleanup's deadAir 0.3:
/// only the dead air either side of it goes, to its edges; without it the
/// card comes down like any pause.
#[test]
fn a_protected_section_is_kept_whole_and_only_the_air_beside_it_goes() {
    let (words, heard) = carded();
    let f = measured(heard);
    let r = tighten(&f, &words, ", deadAir: 0.3, protect: [[3.0, 7.0]]");
    assert!(plays(&f, 3.0, 7.0), "{:?} {r}", played(&f));
    let kept = &r["protected"];
    assert_eq!(kept.as_array().map(Vec::len), Some(1), "{r}");
    // The air before the card (2.3 → 3.0) and after it (7.0 → 8.0) is trimmed.
    let cut: Vec<(f64, f64)> = ranges(&r).iter().map(|x| (num(&x["source"][0]), num(&x["source"][1]))).collect();
    assert!(cut.iter().any(|(a, b)| (*b - 3.0).abs() < 0.02 && *a < 2.6), "{cut:?}");
    assert!(cut.iter().any(|(a, b)| (*a - 7.0).abs() < 0.02 && *b > 7.7), "{cut:?}");
    // Without protection the card's stretch is dead air.
    let (words, heard) = carded();
    let f = measured(heard);
    tighten(&f, &words, ", deadAir: 0.3, protect: false");
    assert!(!plays(&f, 3.0, 7.0), "{:?}", played(&f));
}

/// A word cut beside a protected section stops at its edge.
#[test]
fn a_word_cut_beside_a_protected_section_stops_at_its_edge() {
    let (words, heard) = carded();
    let f = measured(heard);
    // "Next" (4) cut as a filler: its range would run back over the card.
    tighten(&f, &words, ", deadAir: false, protect: [[3.0, 7.0]], cuts: [{ from: 4, to: 4, kind: \"filler\", reason: \"test\" }]");
    assert!(plays(&f, 3.0, 7.0), "{:?}", played(&f));
    assert!(!played(&f).iter().any(|(a, b)| *a < 8.15 && *b > 8.15), "{:?}", played(&f));
}

/// pauses.leave over 2 s is refused where no programme section is, and a
/// pause marked exact keeps its air beside the filler cut next to it.
#[test]
fn a_long_leave_needs_a_section_and_an_exact_pause_keeps_its_air() {
    let (words, heard) = carded();
    let f = measured(heard);
    let r = f.script(
        &words,
        "try { await pm.timeline.tighten(pm.ids.layer(\"clip\"), { transcript: { words }, structure: false, pauses: [{ after: 5, leave: 3 }] }); return \"cut\"; } catch (e) { return String(e); }",
    );
    assert!(r.as_str().unwrap().contains("programme section"), "{r}");
    // "is" … 1.0 s … "um" "really": a 0.8 s exact pause after "is" and the filler cut.
    let w = [("It", 1.00, 1.20), ("is", 1.25, 1.50), ("um", 2.50, 2.80), ("really", 2.90, 3.30), ("simple.", 3.35, 3.90)];
    let words = json!(w.iter().map(|(t, s, e)| json!({"text":t,"start":s,"end":e})).collect::<Vec<_>>());
    let f = measured(Heard { voice: w.iter().map(|(_, a, b)| (*a, *b, -20.)).collect() });
    let r = tighten(&f, &words, ", deadAir: false, pauses: [{ after: 1, leave: 0.8, exact: true }], cuts: [{ from: 2, to: 2, kind: \"filler\", reason: \"um\" }]");
    let cut = ranges(&r);
    assert_eq!(cut.len(), 1, "{r}");
    assert!((num(&cut[0]["left"]) - 0.8).abs() < 0.05, "{r}");
    assert!((num(&cut[0]["source"][0]) - 2.3).abs() < 0.04, "{r}");
}

/// Edits at the composition's tail: a tail cut's out edge moves later, and
/// a trim that extends the last clip past the end grows the composition
/// that ended on it (never refused and rolled back).
#[test]
fn edits_at_the_tail_adjust_and_extend() {
    let (words, heard) = carded();
    let f = measured(heard);
    // The clip runs to source 12.0: 2.3 s of tail air after "Done." goes.
    let r = tighten(&f, &words, ", deadAir: 0.3, protect: [[3.0, 7.0]]");
    let tail = ranges(&r).into_iter().find(|x| num(&x["source"][1]) > 11.9).expect("a tail cut");
    let id = tail["id"].as_str().map(str::to_owned).or_else(|| r["cutIds"].as_array().and_then(|c| c.last()).and_then(|v| v.as_str().map(str::to_owned))).unwrap();
    let a = f.script(
        &json!([]),
        &format!("const c = (await pm.cuts.list()).find((x) => x.source[1] > 11.9)!; return await pm.cuts.adjust(c.id, {{ outAt: 10.5, exact: true }});"),
    );
    assert_eq!(a["adjusted"], true, "{a} {id}");
    assert!(plays(&f, 9.7, 10.49), "{:?}", played(&f));
    let t = f.script(
        &json!([]),
        "const ls = await pm.layers.list({ type: \"video\" }); const last = ls.reduce((x, y) => (x.end > y.end ? x : y));\n\
         const r = await pm.timeline.trim(last.id, { end: last.end + 1 });\n\
         return { r, duration: (await pm.compositions.list())[0].duration, end: last.end + 1 };",
    );
    assert!((num(&t["r"]["end"]) - num(&t["end"])).abs() < 0.04, "{t}");
    assert!(num(&t["duration"]) >= num(&t["end"]) - 0.04, "{t}");
}

/// w251: frames pm.show leaves out (past the 16 a script hands back) are
/// said in the script's result, not only in pm.show's own return.
#[test]
fn frames_past_what_a_script_shows_are_said_in_its_result() {
    let (_, heard) = rough();
    let f = measured(heard);
    f.host.lock().unwrap().speech = Some(Arc::new(HeardJoins));
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[{"type":"set_content","target":"clip","patch":{"embeddedAudio":true}}]})));
    let out = s.call("run_script", json!({"script": "const card = await pm.look.join(1.1, { listen: false });\npm.show(...Array.from({ length: 18 }, () => card));\nreturn \"done\";"}));
    let images = out["content"].as_array().unwrap().iter().filter(|c| c["type"] == "image").count();
    assert_eq!(images, 16, "{out}");
    let text: Value = serde_json::from_str(out["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text["notShown"]["frames"], 2, "{text}");
}

/// w251: a review of some joins counts only those joins; what it finds
/// elsewhere is listed apart (outside), never in its totals.
#[test]
fn a_scoped_review_counts_only_the_joins_asked() {
    let f = Fixture::new();
    let r = f.script(
        &json!([]),
        "const clip = pm.ids.layer(\"clip\");\n\
         await pm.timeline.cut(clip, [{ start: 2.0, end: 2.5, kind: \"pause\", reason: \"a\", exact: true }, { start: 6.0, end: 6.4, kind: \"pause\", reason: \"b\", exact: true }]);\n\
         const [first] = await pm.cuts.list();\n\
         const rev = await pm.review({ joins: [first.id], frames: false });\n\
         return { scope: rev.scope, blocking: rev.blocking, ranks: rev.joinRanks ?? null, verdict: rev.verdict, at: first.at, findings: rev.findings.map((x) => x.time ?? null) } as unknown as Json;",
    );
    assert_eq!(r["scope"]["joins"], 1, "{r}");
    assert!(r["verdict"].as_str().unwrap().contains("in the 1 join asked"), "{r}");
    let at = num(&r["at"]);
    for t in r["findings"].as_array().unwrap() {
        assert!((num(t) - at).abs() < 1e-3, "{r}");
    }
    // Here no join is heard (no listener): what is found at the asked join
    // still counts, and the total is that alone. The blocking findings
    // elsewhere are listed apart.
    assert_eq!(r["scope"]["heard"], 0, "{r}");
    assert_eq!(r["findings"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(r["blocking"], 1, "{r}");
    assert!(r["scope"]["outsideBlocking"].as_u64().unwrap_or(0) >= 1, "{r}");
}

/// The picture as an app reads it: a speaker shot, a title card (text, no
/// face; in on a cut, out on a dissolve), the speaker again.
struct Pictured(Heard);
impl pm_mcp::EngineHook for Pictured {
    fn capture(&self, r: &pm_mcp::CaptureRequest) -> pm_mcp::Result<Value> {
        pm_mcp::EngineHook::capture(&self.0, r)
    }
    fn resolve_media(&self, r: &pm_mcp::services::MediaRequest) -> pm_mcp::Result<pm_mcp::media_tools::MediaSource> {
        pm_mcp::EngineHook::resolve_media(&self.0, r)
    }
    fn probe(&self, r: &pm_mcp::services::MediaRequest, s: &pm_mcp::media_tools::MediaSource) -> pm_mcp::Result<pm_mcp::media_tools::Probe> {
        pm_mcp::EngineHook::probe(&self.0, r, s)
    }
    fn mix_loudness(&self, r: &pm_mcp::media_tools::MixLoudnessRequest) -> pm_mcp::Result<pm_mcp::media_tools::MixLoudness> {
        pm_mcp::EngineHook::mix_loudness(&self.0, r)
    }
    fn waveform(&self, r: &pm_mcp::media_tools::WaveformRequest) -> pm_mcp::Result<pm_mcp::media_tools::Waveform> {
        pm_mcp::EngineHook::waveform(&self.0, r)
    }
    fn structure(&self, _: &pm_mcp::media_tools::StructureRequest) -> pm_mcp::Result<pm_mcp::media_tools::Structure> {
        use pm_mcp::structure::{Boundary, Shot, Transition};
        let cut = Boundary { kind: Transition::Cut, start: 2.567, end: 2.6 };
        let dissolve = Boundary { kind: Transition::Dissolve, start: 7.5, end: 7.9 };
        let shot = |start: f64, end: f64, opened: Option<Boundary>, closed: Option<Boundary>| Shot { start, end, opened, closed, motion: 0.01, luma: 0.4, black: false };
        let face = vec![[0.4, 0.2, 0.6, 0.5]];
        Ok(pm_mcp::media_tools::Structure {
            step: 0.25,
            boundaries: vec![cut.clone(), dissolve.clone()],
            shots: vec![
                pm_mcp::media_tools::StructureShot { shot: shot(0., 2.567, None, Some(cut.clone())), faces: Some(face.clone()), text: Some(vec![]) },
                pm_mcp::media_tools::StructureShot { shot: shot(2.6, 7.5, Some(cut), Some(dissolve.clone())), faces: Some(vec![]), text: Some(vec![[0.2, 0.4, 0.8, 0.55]]) },
                pm_mcp::media_tools::StructureShot { shot: shot(7.9, 60., Some(dissolve), None), faces: Some(face), text: Some(vec![]) },
            ],
        })
    }
}
/// A dialogue read with a music bed under the card.
struct Scored(Value);
impl pm_mcp::services::Speech for Scored {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        let tuples: Vec<Value> = self.0.as_array().unwrap().iter().map(|w| json!([w["text"], w["start"], w["end"]])).collect();
        Ok(match args["perceive"].as_str() {
            Some("joins") => json!({"joins": []}),
            Some("dialogue") => json!({"words": tuples, "gaps": [], "music": [{"start": 2.9, "end": 7.3, "confidence": 0.8, "overNoiseDb": 15.0}]}),
            _ => json!({"status":"done","language":"en","segments":[{"start":0.0,"end":12.0,"text":"talk","words":tuples}]}),
        })
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
}

/// pm.media.structure reads the card from the picture and the music from
/// the sound as one section, its dissolve out included; a cleanup keeps it
/// whole with no protect asked, and pm.media.shots fills in faces.
#[test]
fn a_title_card_is_found_and_kept_whole_through_a_cleanup() {
    let (words, heard) = carded();
    let f = Fixture::new();
    f.host.lock().unwrap().engine = Some(Arc::new(Pictured(heard)));
    f.host.lock().unwrap().speech = Some(Arc::new(Scored(words)));
    let r = f.script(
        &json!([]),
        "const st = await pm.media.structure(pm.ids.media(\"a\"));\n\
         const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: 0.3, punchIn: false, rhythm: \"even\" });\n\
         return { st, protected: t.protected ?? null, summary: t.summary } as unknown as Json;",
    );
    let sections = r["st"]["sections"].as_array().unwrap();
    let card = sections.iter().find(|s| s["kind"] == "card").unwrap_or_else(|| panic!("{r}"));
    assert_eq!(card["protect"], true, "{r}");
    assert_eq!(card["music"], true, "{r}");
    assert!((num(&card["start"]) - 2.6).abs() < 0.06, "{r}");
    assert!(num(&card["end"]) >= 7.9, "{r}");
    assert_eq!(card["transitions"]["out"], "dissolve", "{r}");
    // The speaker's shots hold speech: no section.
    assert!(sections.iter().all(|s| num(&s["start"]) > 2.0), "{r}");
    assert!(plays(&f, 2.6, 7.9), "{:?} {r}", played(&f));
    assert_eq!(r["protected"].as_array().map(Vec::len), Some(1), "{r}");
}

/// A card the transcript heard a word in (the music misheard as "mean.",
/// stretched over 2.9 s): the talking is on camera and the card shows no
/// face, so it is still programme, kept whole, its word never cut.
#[test]
fn a_card_with_a_misheard_word_in_it_is_still_kept_whole() {
    let (words, heard) = carded();
    let mut w = words.as_array().unwrap().clone();
    w.insert(4, json!({"text":"mean.","start":4.0,"end":6.9}));
    let words = json!(w);
    let f = Fixture::new();
    f.host.lock().unwrap().engine = Some(Arc::new(Pictured(heard)));
    f.host.lock().unwrap().speech = Some(Arc::new(Scored(words)));
    let r = f.script(
        &json!([]),
        "const st = await pm.media.structure(pm.ids.media(\"a\"));\n\
         const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: 0.3, punchIn: false, rhythm: \"even\", cuts: [{ from: 4, to: 4, kind: \"filler\", reason: \"test\" }] });\n\
         return { st, review: t.review.map((x) => x.why) } as unknown as Json;",
    );
    let card = r["st"]["sections"].as_array().unwrap().iter().find(|s| s["kind"] == "card").cloned().unwrap_or_else(|| panic!("{r}"));
    assert_eq!(card["wordsInside"], 1, "{r}");
    assert!(plays(&f, 2.6, 7.9), "{:?} {r}", played(&f));
    assert!(r["review"].as_array().unwrap().iter().any(|x| x.as_str().unwrap().contains("protected")), "{r}");
}

/// The rough take's dialogue read, with listening that records each join
/// it is asked to hear and hears it clean.
struct RoughHeard {
    asked: Mutex<Vec<Value>>,
}
impl pm_mcp::services::Speech for RoughHeard {
    fn transcribe(&self, _: &pm_mcp::services::FrozenProject, args: &Value) -> pm_mcp::Result<Value> {
        match args["perceive"].as_str() {
            Some("dialogue") => Ok(json!({"words": rough().0.as_array().unwrap().iter().map(|w| json!([w["text"], w["start"], w["end"]])).collect::<Vec<_>>(), "gaps": []})),
            Some("joins") => {
                let at: Vec<Value> = args["at"].as_array().cloned().unwrap_or_default();
                if args["listen"] == true {
                    self.asked.lock().unwrap().extend(at.iter().cloned());
                }
                Ok(json!({"joins": at.iter().map(|t| json!({"at": t, "problems": [], "listen": {"verdict": "clean", "heard": "talk"}})).collect::<Vec<_>>()}))
            }
            _ => Err(pm_mcp::Error::invalid("no transcription in this test")),
        }
    }
    fn captions(&self, _: &pm_mcp::services::FrozenProject, _: &Value, _: u32) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &pm_mcp::services::FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        None
    }
}

/// w255: "cut out the dead space" is one call. roughCut trims the same
/// dead air tighten does, leaves the joins as plain cuts (no punch-in or
/// dissolve is measured or set) and hears only the joins whose edges sit
/// near the voice; a join with quiet either side is left as the gate
/// placed it, and the summary says how many.
#[test]
fn a_rough_cut_trims_dead_air_as_plain_cuts_and_hears_only_joins_near_speech() {
    let run = |call: &str| {
        let (_, heard) = rough();
        let f = measured(heard);
        let speech = Arc::new(RoughHeard { asked: Mutex::new(vec![]) });
        f.host.lock().unwrap().speech = Some(speech.clone());
        let r = f.script(&json!([]), &format!("return await pm.timeline.{call};"));
        let asked = speech.asked.lock().unwrap().len();
        (r, asked)
    };
    let (full, full_heard) = run("tighten(pm.ids.layer(\"clip\"), { deadAir: 0.5, jumpCuts: false })");
    let (rough_cut, rough_heard) = run("roughCut(pm.ids.layer(\"clip\"))");
    assert_eq!(rough_cut["roughCut"], true, "{rough_cut}");
    // The same dead air goes.
    let spans = |r: &Value| ranges(r).iter().map(|c| (c["source"][0].as_f64().unwrap(), c["source"][1].as_f64().unwrap())).collect::<Vec<_>>();
    assert!(!spans(&rough_cut).is_empty(), "{rough_cut}");
    assert!(ranges(&rough_cut).iter().all(|c| c["kind"] == "pause"), "{rough_cut}");
    assert_eq!(spans(&rough_cut), spans(&full), "{rough_cut}\n{full}");
    // Every join was heard by tighten; the rough cut heard fewer, and says
    // how many it left unheard.
    assert_eq!(full_heard, ranges(&full).len(), "{full}");
    assert!(rough_heard < full_heard, "{rough_heard} of {full_heard}: {rough_cut}");
    let quiet = rough_cut["listened"]["quiet"].as_u64().unwrap_or(ranges(&rough_cut).len() as u64) as usize;
    assert_eq!(quiet + rough_heard, ranges(&rough_cut).len(), "{rough_cut}");
    let summary = rough_cut["summary"].as_str().unwrap();
    assert!(summary.starts_with("Rough cut: "), "{summary}");
    if rough_heard > 0 {
        assert!(summary.contains("near speech"), "{summary}");
    }
    // Plain cuts: nothing measured for punch-ins or dissolves.
    assert_eq!(rough_cut["joins"], json!([]), "{rough_cut}");
    assert_eq!(rough_cut["punchedIn"], json!([]), "{rough_cut}");
    assert_eq!(rough_cut["dissolved"], json!([]), "{rough_cut}");
    // Word cuts are tighten's: roughCut refuses them by name.
    let (_, heard) = rough();
    let f = measured(heard);
    let mut s = f.session();
    let refused = s.call(
        "run_script",
        json!({"script": "return await pm.timeline.roughCut(pm.ids.layer(\"clip\"), { cuts: [] } as any);"}),
    );
    let text = refused.to_string();
    assert!(text.contains("pm.timeline.roughCut takes") && text.contains("tighten"), "{refused}");
}

/// A selfie with the face box the app's face finder reads on a real roof
/// deck clip (x 0.357–0.768, y 0.363–0.586 of the
/// vertical frame): under it, less room than two lines of large captions
/// need; above it, a clear stretch on the hat and forehead.
struct DeckSelfie([f64; 4]);
impl pm_mcp::EngineHook for DeckSelfie {
    fn capture(&self, _: &pm_mcp::CaptureRequest) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn resolve_media(
        &self,
        r: &pm_mcp::services::MediaRequest,
    ) -> pm_mcp::Result<pm_mcp::media_tools::MediaSource> {
        PieceFaces.resolve_media(r)
    }
    fn probe(
        &self,
        r: &pm_mcp::services::MediaRequest,
        m: &pm_mcp::media_tools::MediaSource,
    ) -> pm_mcp::Result<pm_mcp::media_tools::Probe> {
        PieceFaces.probe(r, m)
    }
    fn insets(&self, _: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        Ok(vec![])
    }
    fn faces(&self, _: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        Ok(vec![self.0])
    }
}

/// w260: `captions.place(layer, { band: "lower", lock: true })`
/// put the captions at 14–30% of the height, on the forehead, because two
/// lines didn't fit under the face and the planner took the clear stretch
/// above it. An asked lower band stays under the face: the captions are made
/// to fit the room there (one line, or a smaller size), and say so.
#[test]
fn an_asked_lower_band_stays_under_the_face_when_two_lines_do_not_fit() {
    let f = Fixture::new();
    // The landscape test clip sits letterboxed in the vertical composition:
    // this box lands on 697–1202 px, where the deck's face sits.
    f.host.lock().unwrap().engine = Some(Arc::new(DeckSelfie([0.357, 0.256, 0.768, 0.724])));
    let r = f.script(
        &talk(),
        "const cap = await pm.captions.add([{ start: 0.6, end: 1.6, text: \"Learn editing\" }, { start: 1.8, end: 3.0, text: \"five tips.\" }], { style: { preset: \"pop\", size: 120 } });\n\
         const placed = await pm.captions.place(cap, { band: \"lower\", lock: true });\n\
         const plain = await pm.captions.place(cap);\n\
         return { placed, plain } as unknown as Json;",
    );
    // Locked: under the face (to 1202 px) and inside the safe zone (to 80%:
    // 1536 px), the captions fitted to the room.
    let band = |k: &str| (num(&r[k]["band"][0]), num(&r[k]["band"][1]));
    let (y0, y1) = band("placed");
    assert!(y0 >= 1202. && y1 <= 1536. + 1., "{r}");
    assert_eq!(r["placed"]["locked"], true, "{r}");
    // Unlocked: never over the head; a cue meeting the face glides instead.
    let (y0, y1) = band("plain");
    assert!((y0 + y1) / 2. >= (0.12 + 0.8) / 2. * 1920., "{r}");
    assert!(
        r["placed"]["fitted"]["note"]
            .as_str()
            .is_some_and(|n| n.contains("didn't fit")),
        "{r}"
    );
}

/// A close-up leaves no room under the chin: the captions cross it, under
/// the mouth, big enough to read, however they are made.
#[test]
fn captions_on_a_close_up_stay_under_the_mouth() {
    let f = Fixture::new();
    // 636–1467 px: brow to mouth ends at 1317 px.
    f.host.lock().unwrap().engine = Some(Arc::new(DeckSelfie([0.3, 0.2, 0.7, 0.97])));
    let r = f.script(
        &talk(),
        "const cap = await pm.captions.add([{ start: 0.6, end: 1.6, text: \"Learn editing\" }, { start: 1.8, end: 3.0, text: \"five tips.\" }], { style: { preset: \"pop\", size: 120 } });\n\
         return await pm.captions.place(cap) as unknown as Json;",
    );
    let (y0, y1) = (num(&r["band"][0]), num(&r["band"][1]));
    assert!(y0 >= 1317. && y1 <= 1537., "{r}");
    assert!(y1 - y0 > 90., "readable: {r}");
    assert_eq!(r["movedCues"], json!([]), "{r}");
}

/// Captions of a close-up stay big and over its chin, whatever pixel the chin
/// ends on: a rounding miss once left them at 58 px.
#[test]
fn captions_of_a_close_up_use_the_room_over_its_chin() {
    for bottom in [0.93, 0.94, 0.95, 0.96, 0.97] {
        let f = Fixture::new();
        f.host.lock().unwrap().engine = Some(Arc::new(DeckSelfie([0.3, 0.2, 0.7, bottom])));
        f.host.lock().unwrap().speech = Some(Arc::new(Captioner { asked: Mutex::new(vec![]) }));
        let r = f.script(
            &talk(),
            "return await pm.captions.generate([], { fromEdit: true, style: \"pop\", size: 104, maxWords: 3 }) as unknown as Json;",
        );
        assert!(num(&r["fit"]["size"]) >= 75., "{bottom}: {r}");
        assert!(num(&r["band"][0]) >= 1250., "{bottom}: {r}");
    }
}

/// The picture under the captions, as the app reads it on real frames
/// (app `backdrop` tests, the cinematic band): `[lo, hi, mean, spread]`.
struct Under([f64; 4]);
impl pm_mcp::EngineHook for Under {
    fn capture(&self, _: &pm_mcp::CaptureRequest) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn resolve_media(
        &self,
        r: &pm_mcp::services::MediaRequest,
    ) -> pm_mcp::Result<pm_mcp::media_tools::MediaSource> {
        PieceFaces.resolve_media(r)
    }
    fn probe(
        &self,
        r: &pm_mcp::services::MediaRequest,
        m: &pm_mcp::media_tools::MediaSource,
    ) -> pm_mcp::Result<pm_mcp::media_tools::Probe> {
        PieceFaces.probe(r, m)
    }
    fn insets(&self, _: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        Ok(vec![])
    }
    fn luma(
        &self,
        r: &pm_mcp::media_tools::FrameRequest,
        regions: &[[f64; 4]],
    ) -> pm_mcp::Result<Vec<Vec<[f64; 4]>>> {
        Ok(r.frames
            .iter()
            .map(|_| regions.iter().map(|_| self.0).collect())
            .collect())
    }
}

/// w260: cinematic captions were faint over a grey jacket. Every
/// preset over a dark room, a grey jacket, a white spacesuit and a busy
/// sunlit tarmac (real frames): a shadow or a plate only where the words
/// would not read, none over the dark room or on a boxed style, and a
/// shadow the agent set is kept. The landscape test clip is scaled to fill
/// the vertical frame, so the picture is under every preset's band.
#[test]
fn captions_get_a_shadow_or_a_plate_only_where_the_picture_needs_one() {
    let backgrounds = [
        ("dark room", [0.023, 0.105, 0.065, 0.031]),
        ("grey jacket", [0.005, 0.228, 0.102, 0.087]),
        ("white spacesuit", [0.008, 0.41, 0.146, 0.158]),
        ("busy tarmac", [0.021, 0.431, 0.184, 0.176]),
    ];
    let presets = [
        "classic",
        "boxed",
        "whisper",
        "spotlight",
        "pop",
        "cinematic",
        "documentary",
        "paper",
    ];
    let mut got = std::collections::BTreeMap::new();
    for (name, stats) in backgrounds {
        let f = Fixture::new();
        f.host.lock().unwrap().engine = Some(Arc::new(Under(stats)));
        let r = f.script(
            &talk(),
            &format!(
                "for (const k of [\"scale.x\", \"scale.y\"] as const) await pm.properties.set(pm.ids.layer(\"clip\"), k, 177.78);\n\
                 const cap = await pm.captions.add([{{ start: 0.6, end: 2.6, text: \"Learn editing\" }}], {{ style: {{ preset: \"classic\" }} }});\n\
                 const out: Record<string, unknown> = {{}};\n\
                 for (const p of {presets:?} as const) {{\n\
                   const r = await pm.captions.style(cap, p);\n\
                   const st = ((await pm.layers.get(cap)).content.style ?? {{}}) as Record<string, Json>;\n\
                   const v = (k: string) => (typeof st[k] === \"number\" ? st[k] : 0);\n\
                   out[p] = {{ shadow: v(\"shadow\"), backplate: v(\"backplate\"), protection: r?.protection ?? null }};\n\
                 }}\n\
                 await pm.captions.style(cap, {{ preset: \"cinematic\", shadow: 3 }});\n\
                 out.own = await pm.captions.protect(cap);\n\
                 return out as unknown as Json;"
            ),
        );
        got.insert(name, r);
    }
    let kind = |bg: &str, p: &str| {
        let r = &got[bg][p];
        match (num(&r["shadow"]), num(&r["backplate"])) {
            (s, b) if b > 0. => format!("plate {b}{}", if s > 0. { " + shadow" } else { "" }),
            (s, _) if s > 0. => "shadow".to_owned(),
            _ => "none".to_owned(),
        }
    };
    for p in presets {
        // A dark picture needs nothing; a boxed style is its own background.
        assert_eq!(kind("dark room", p), "none", "{p}: {}", got["dark room"]);
        if p == "boxed" || p == "paper" {
            for bg in ["grey jacket", "white spacesuit", "busy tarmac"] {
                assert_eq!(kind(bg, p), "none", "{p} over {bg}");
            }
        }
    }
    // Bold words with a solid outline read over all of them.
    for p in ["classic", "spotlight", "pop"] {
        for bg in ["grey jacket", "white spacesuit", "busy tarmac"] {
            assert_eq!(kind(bg, p), "none", "{p} over {bg}: {}", got[bg]);
        }
    }
    // Thin cinematic words: a shadow over the jacket, a plate over white.
    assert_eq!(
        kind("grey jacket", "cinematic"),
        "shadow",
        "{}",
        got["grey jacket"]
    );
    for bg in ["white spacesuit", "busy tarmac"] {
        assert!(
            kind(bg, "cinematic").starts_with("plate"),
            "{bg}: {}",
            got[bg]
        );
        // Small words with a faint outline: a shadow over a light picture.
        for p in ["whisper", "documentary"] {
            assert_eq!(kind(bg, p), "shadow", "{p} over {bg}: {}", got[bg]);
        }
    }
    let note = got["grey jacket"]["cinematic"]["protection"]["note"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(note.contains("shadow") && note.contains(":1"), "{note}");
    // A shadow the agent set stays as set.
    for (bg, r) in &got {
        assert!(
            r["own"]["kept"]
                .as_str()
                .is_some_and(|k| k.contains("shadow")),
            "{bg}: {r}"
        );
    }
}

/// w260: the interview footage of `Burnt` (16:9, 25 fps) with a big picture
/// change at source `at`. `banner: false`: a camera change there (the face
/// at x 0.42–0.52 before, 0.62–0.70 after). `banner: true`: the same camera
/// throughout, and a name banner (x 0.1–0.5, y 0.62–0.8) that wipes in over
/// the 0.3 s before `at`: the text reader finds it only from `at`, and the
/// picture under it darkens from 0.5 to 0.1 across the wipe.
struct Cameras {
    at: f64,
    banner: bool,
}
const BANNER: [f64; 4] = [0.1, 0.62, 0.5, 0.8];
impl Cameras {
    fn face(&self, t: f64) -> [f64; 4] {
        if self.banner || t < self.at { [0.42, 0.15, 0.52, 0.40] } else { [0.62, 0.20, 0.70, 0.42] }
    }
    fn under(&self, t: f64) -> f64 {
        let w = self.at - 0.3;
        if !self.banner || t < w { 0.5 } else if t < self.at { 0.5 - 0.4 * (t - w) / 0.3 } else { 0.1 }
    }
}
impl pm_mcp::EngineHook for Cameras {
    fn capture(&self, _: &pm_mcp::CaptureRequest) -> pm_mcp::Result<Value> {
        unreachable!()
    }
    fn resolve_media(&self, r: &pm_mcp::services::MediaRequest) -> pm_mcp::Result<pm_mcp::media_tools::MediaSource> {
        Burnt.resolve_media(r)
    }
    fn probe(&self, r: &pm_mcp::services::MediaRequest, m: &pm_mcp::media_tools::MediaSource) -> pm_mcp::Result<pm_mcp::media_tools::Probe> {
        Burnt.probe(r, m)
    }
    fn compare_frames(&self, r: &pm_mcp::media_tools::CompareRequest) -> pm_mcp::Result<Vec<f64>> {
        Ok(r.pairs.iter().map(|&(a, b)| if a < self.at - 1e-6 && b >= self.at - 1e-6 { 0.6 } else { 0.01 }).collect())
    }
    fn insets(&self, _: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        Ok(vec![])
    }
    fn faces(&self, r: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<Vec<[f64; 4]>> {
        Ok(vec![self.face(r.frames.first().map_or(0., |f| f.source))])
    }
    fn layout(&self, r: &pm_mcp::media_tools::FrameRequest) -> pm_mcp::Result<pm_mcp::media_tools::Layout> {
        Ok(pm_mcp::media_tools::Layout {
            frames: r.frames.iter().map(|f| pm_mcp::media_tools::FrameLayout {
                faces: vec![self.face(f.source)],
                text: if self.banner && f.source >= self.at { vec![BANNER] } else { vec![] },
                ..Default::default()
            }).collect(),
            graphics: vec![],
        })
    }
    fn luma(&self, r: &pm_mcp::media_tools::FrameRequest, regions: &[[f64; 4]]) -> pm_mcp::Result<Vec<Vec<[f64; 4]>>> {
        Ok(r.frames.iter().map(|f| {
            let v = self.under(f.source);
            regions.iter().map(|_| [v - 0.05, v + 0.05, v, 0.05]).collect()
        }).collect())
    }
}
fn cameras(at: f64, banner: bool) -> Fixture {
    let f = Fixture::new();
    f.host.lock().unwrap().engine = Some(Arc::new(Cameras { at, banner }));
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"set_property","target":"clip","path":"c.fit","value":"contain","mode":"static"}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    f
}
fn video_layers(f: &Fixture) -> Vec<Value> {
    let mut pieces: Vec<Value> = f.layers().into_iter().filter(|l| l["type"] == "video").collect();
    pieces.sort_by(|a, b| a["from"].as_f64().unwrap().total_cmp(&b["from"].as_f64().unwrap()));
    pieces
}

/// w260: a cut across a camera change put
/// back joined the pieces either side into one clip at the later shot's
/// framing, and the speaker's whole shot played half out of frame. The
/// restored clip is split at the camera change and each shot keeps its own
/// framing, the face in the middle.
#[test]
fn a_restored_cut_across_a_camera_change_keeps_each_shots_framing() {
    // The camera changes at source 6.6 s: composition 6.1 s, in the pause
    // between "people." and "It".
    let f = cameras(6.6, false);
    let r = f.script(
        &talk(),
        "await pm.timeline.cut(pm.ids.layer(\"clip\"), [[5.95, 6.35]]);\n\
         const framed = await pm.reframe.clips();\n\
         const [cut] = await pm.cuts.list();\n\
         const restored = await pm.cuts.restore(cut.id);\n\
         return { framed, restored } as unknown as Json;",
    );
    assert_eq!(r["framed"]["split"].as_array().map_or(0, Vec::len), 0, "nothing crossed the camera change before the restore: {r}");
    assert!(r["restored"]["joined"] == true, "{r}");
    let split = r["restored"]["reframed"]["split"].as_array().unwrap_or_else(|| panic!("{r}"));
    assert_eq!(split.len(), 1, "{r}");
    assert!((num(&split[0]) - 6.6).abs() < 0.09, "split at the camera change: {r}");
    let pieces = video_layers(&f);
    assert_eq!(pieces.len(), 2, "{r}");
    let cam = Cameras { at: 6.6, banner: false };
    for (k, l) in pieces.iter().enumerate() {
        let w = window(l);
        let face = cam.face(if k == 0 { 1. } else { 8. });
        let (fx, cu) = ((face[0] + face[2]) / 2., (w[0] + w[2]) / 2.);
        assert!((fx - cu).abs() < 0.12 * (w[2] - w[0]), "piece {k}: the face in the middle: face {fx}, window {w:?}: {r}");
    }
}

/// w260: a name banner wiping in over the
/// same camera read as a shot change where it finished, so its 0.3 s wipe
/// played at the framing before and showed half the banner cut at the
/// frame's edge. The change moves to where the banner starts coming on: no
/// frame shows it cut.
#[test]
fn a_banner_wiping_in_is_framed_out_from_its_first_frame() {
    let f = cameras(8., true);
    let r = f.script(&talk(), "return await pm.reframe.clips();");
    let split = r["split"].as_array().unwrap_or_else(|| panic!("{r}"));
    assert_eq!(split.len(), 1, "{r}");
    // The wipe starts at 7.7 s: on the frame (25 fps) it starts in.
    let at = num(&split[0]["source"]);
    assert!(at <= 7.7 + 1e-3 && at >= 7.7 - 0.041, "the framing changes where the banner starts coming on: {r}");
    let pieces = video_layers(&f);
    assert_eq!(pieces.len(), 2, "{r}");
    // From the change on, the banner is wholly in frame or wholly out.
    let w = window(&pieces[1]);
    assert!(whole_or_out(BANNER, w), "the banner cut by {w:?}: {r}");
}

/// pm.timeline.duplicate answers with the copy's id (w263: the strips
/// planner's answer rides under `strips`, and every duplicate, the blurred
/// fill behind a fitted shot among them, failed for want of it).
#[test]
fn a_duplicate_returns_its_copy() {
    let f = Fixture::new();
    let out = f.script(
        &json!([]),
        "const [copy] = await pm.timeline.duplicate([pm.ids.layer(\"clip\")], { at: 0 });\nconst l = (await pm.layers.list()).find((x) => x.id === copy);\nreturn { copy, start: l?.start ?? null, type: l?.type ?? null };",
    );
    let copy = out["copy"].as_str().unwrap_or_default();
    assert!(copy.starts_with('L') && copy != "clip", "{out}");
    assert_eq!(out["type"], "video", "{out}");
    assert_eq!(num(&out["start"]), 0., "{out}");
    assert_eq!(f.layers().len(), 2);
}
