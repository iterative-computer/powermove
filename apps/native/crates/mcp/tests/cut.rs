//! edit_video cut: several ranges of one clip removed in one write, the
//! gaps closed, one Undo.
use pm_kernel::{Command as KernelCommand, MediaCommand, Origin};
use pm_mcp::services::{FrozenProject, Speech};
use pm_mcp::{Automation, McpSession, Result};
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
    fn new() -> Self {
        let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-cut"));
        let mut host = Automation::new(root.clone(), root.join("exports")).unwrap();
        let id = host
            .create_project(&json!({"name":"Synthetic cut","duration":20}))
            .unwrap()["projectId"]
            .as_str()
            .unwrap()
            .into();
        let fixture = Self {
            root,
            host: Arc::new(Mutex::new(host)),
            id,
        };
        fixture.commands(vec![MediaCommand::AddAsset{asset_id:"a".into(),asset:pm_model::json::parse(r#"{"id":"a","name":"Synthetic talk","kind":"video","dur":30,"w":640,"h":360,"persisted":true,"sourcePath":"/synthetic/talk.mp4"}"#).unwrap()}.into()]);
        fixture
    }
    fn commands(&self, commands: Vec<KernelCommand>) {
        let mut h = self.host.lock().unwrap();
        let r = h.revision(&self.id).unwrap();
        h.apply_commands(&self.id, commands, "Synthetic fixture", Origin::Mcp, r, 1)
            .unwrap();
    }
    fn session(&self) -> McpSession {
        let mut s = McpSession::new(self.host.clone());
        ok(s.call("start_session", json!({"prompt":"Synthetic cut"})));
        s
    }
    fn read(&self) -> Value {
        self.host.lock().unwrap().read_document(&self.id).unwrap()
    }
    fn layer(&self, id: &str) -> Value {
        self.read()["layers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("no layer {id}"))
    }
    fn clip(&self, s: &mut McpSession, from: f64, duration: f64) {
        ok(s.call("apply_commands", json!({"commands":[
            {"type":"add_layer","id":"clip","layerType":"video","name":"Talk","from":from,"duration":duration,
             "content":{"asset":"a","trim":1,"speed":1,"embeddedAudio":false}}]})));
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
fn timing(l: &Value) -> (f64, f64, f64) {
    let r = |v: f64| (v * 1000.).round() / 1000.;
    (
        r(l["from"].as_f64().unwrap()),
        r(l["dur"].as_f64().unwrap()),
        r(l["d"]["trim"]["v"].as_f64().unwrap()),
    )
}

/// Three ranges, two of them under a frame apart: two cuts, three kept
/// pieces closed up, later layers moved back by the time cut before them,
/// a layer spanning the cut left alone, keyframes kept on their frames;
/// one Undo restores all of it.
#[test]
fn a_cut_ripples_the_clip_and_later_layers_in_one_undo() {
    let f = Fixture::new();
    let mut s = f.session();
    f.clip(&mut s, 0., 10.);
    ok(s.call(
        "apply_commands",
        json!({"commands":[
        {"type":"add_layer","id":"title","layerType":"solid","from":6,"duration":2},
        {"type":"add_layer","id":"late","layerType":"solid","from":9,"duration":3},
        {"type":"add_layer","id":"bed","layerType":"solid","from":0,"duration":20},
        {"type":"replace_keyframes","target":"clip","path":"opacity",
         "keyframes":[{"time":5,"value":40},{"time":5.5,"value":60}]}]}),
    ));
    ok(s.call("finish_session", json!({"commit":true})));
    let before = f.read();

    let mut s = f.session();
    let result = ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[2,3],[3.02,4],[7,7.5]]}),
    ));
    let clip = &result["clip"];
    assert_eq!(clip["cut"], json!([[2, 4], [7, 7.5]]), "{result}");
    assert_eq!(clip["removedSeconds"], 2.5);
    assert_eq!(clip["compositionDuration"], 20.0);
    let pieces: Vec<String> = clip["pieceIds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(pieces[0], "clip");
    let kept: Vec<_> = pieces.iter().map(|id| timing(&f.layer(id))).collect();
    assert_eq!(kept, vec![(0., 2., 1.), (2., 3., 5.), (5., 2.5, 8.5)]);
    // The timeline reads each piece's own source range (it read 0 for
    // every piece: the still trim channel was evaluated, not read).
    let strips = ok(s.call("get_timeline", json!({})))["strips"].clone();
    let source: Vec<(f64, f64)> = pieces
        .iter()
        .map(|id| {
            let strip = strips
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["id"] == id.as_str())
                .unwrap();
            (
                strip["sourceIn"].as_f64().unwrap(),
                strip["sourceOut"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(source, vec![(1., 3.), (5., 8.), (8.5, 11.)]);
    // The opacity keys at clip time 5 and 5.5 (composition 5, 5.5) play in
    // the second piece, which now starts at 2 and shows source from 4.
    let keys: Vec<f64> = f.layer(&pieces[1])["p"]["opacity"]["kf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["t"].as_f64().unwrap())
        .collect();
    assert_eq!(keys, vec![1., 1.5]);
    // Each piece says what it was cut from, as a split does.
    assert!(f.layer("clip").get("cutFrom").is_none());
    for (piece, at) in [(&pieces[1], 4.), (&pieces[2], 7.5)] {
        let from = f.layer(piece)["cutFrom"].clone();
        assert_eq!((&from["layer"], from["at"].as_f64()), (&json!("clip"), Some(at)));
    }
    assert_eq!(f.layer("title")["from"], 4.0);
    assert_eq!(f.layer("late")["from"], 6.5);
    assert_eq!(f.layer("bed")["from"], 0.0);
    ok(s.call("finish_session", json!({"commit":true})));

    f.host
        .lock()
        .unwrap()
        .undo(&f.id, Origin::Interface, 0)
        .unwrap();
    let after = f.read();
    assert_eq!(after["layers"], before["layers"]);
    assert_eq!(after["dur"], before["dur"]);
}

/// A clip that ran to the composition's end leaves it shorter by the cut;
/// a range outside the clip is refused and nothing changes.
#[test]
fn a_cut_at_the_end_shortens_the_composition_and_outside_ranges_are_refused() {
    let f = Fixture::new();
    let mut s = f.session();
    f.clip(&mut s, 10., 10.);
    let before = f.read();
    let refused = s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[12,13],[19,21]]}),
    );
    assert_eq!(refused["isError"], true, "{refused}");
    let message = refused["content"][0]["text"].as_str().unwrap();
    assert!(message.contains("outside the clip"), "{message}");
    assert_eq!(f.read(), before);

    let result = ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[12,14]]}),
    ));
    assert_eq!(result["clip"]["compositionDuration"], 18.0, "{result}");
    let doc = f.read();
    assert_eq!(doc["dur"], 18.0);
    assert!(doc["work"][1].as_f64().unwrap() <= 18.0, "{}", doc["work"]);
    assert_eq!(timing(&f.layer("clip")), (10., 2., 1.));
}

/// Less than a frame past the clip's end (a composition duration rounded
/// from 337.90457 to 337.905) is the end: the cut clamps it, and a trim to
/// a duration read from the media clamps the same way (PM-769, w221).
#[test]
fn sub_frame_overshoot_at_the_ends_is_clamped_for_cut_and_trim() {
    let f = Fixture::new();
    let mut s = f.session();
    f.clip(&mut s, 10., 10.);
    let cut = ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[18,20.0004]]}),
    ));
    assert_eq!(cut["clip"]["compositionDuration"], 18.0, "{cut}");
    // The clip shows source 0–8 now; the media lasts 30 s. Trim its end to
    // a hair past the composition's end.
    ok(s.call(
        "edit_video",
        json!({"operation":"trim","layerId":"clip","start":9.9998,"end":18.0003}),
    ));
    let (from, dur, _) = timing(&f.layer("clip"));
    assert!(
        (from - 10.).abs() < 1e-9 && (dur - 8.).abs() < 1e-9,
        "{from} {dur}"
    );
    // A whole frame past is still refused.
    let refused = s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[17,18.2]]}),
    );
    assert_eq!(refused["isError"], true, "{refused}");
}

/// w262: media whose picture ends a sliver before the composition frame it
/// fills (6444 frames at 30000/1001 end 0.2 ms before 6444 frames of a 29.97
/// composition) trims to that frame, not one short; a whole frame past the
/// media still stops at the media's last frame.
#[test]
fn a_trim_to_the_last_frame_of_media_a_sliver_short_keeps_the_frame() {
    let f = Fixture::new();
    f.commands(vec![MediaCommand::AddAsset{asset_id:"b".into(),asset:pm_model::json::parse(r#"{"id":"b","name":"Picture","kind":"video","dur":9.9998,"w":640,"h":360,"persisted":true,"sourcePath":"/synthetic/picture.mp4"}"#).unwrap()}.into()]);
    let mut s = f.session();
    let fps = ok(s.call("get_timeline", json!({"limit":1})))["fps"].as_f64().unwrap();
    let frames = (9.9998 * fps).round();
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"add_layer","id":"clip","layerType":"video","name":"Picture","from":0,"duration":9.9998,
         "content":{"asset":"b","trim":0,"speed":1,"embeddedAudio":false}}]})));
    ok(s.call("edit_video", json!({"operation":"trim","layerId":"clip","start":0,"end":frames / fps})));
    let (_, dur, _) = timing(&f.layer("clip"));
    assert!((dur - (frames / fps * 1000.).round() / 1000.).abs() < 1e-9, "{dur} vs {frames} frames at {fps}");
    // A whole frame more is past what the media holds: refused, saying so.
    let r = s.call("edit_video", json!({"operation":"trim","layerId":"clip","start":0,"end":(frames + 1.) / fps}));
    assert_eq!(r["isError"], true, "{r}");
    assert!(r.to_string().contains("already plays all of it"), "{r}");
}

/// A composition a sliver short of a whole frame keeps that frame on a trim
/// to its end (a length read from a 29.97 container).
#[test]
fn a_trim_to_a_composition_a_sliver_short_of_a_frame_keeps_it() {
    let f = Fixture::new();
    f.commands(vec![MediaCommand::AddAsset{asset_id:"b".into(),asset:pm_model::json::parse(r#"{"id":"b","name":"Picture","kind":"video","dur":20,"w":640,"h":360,"persisted":true,"sourcePath":"/synthetic/picture.mp4"}"#).unwrap()}.into()]);
    let mut s = f.session();
    let fps = ok(s.call("get_timeline", json!({"limit":1})))["fps"].as_f64().unwrap();
    let frames = (9.9998 * fps).round();
    let length = (frames - 0.01) / fps;
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"set_composition","patch":{"duration":length}},
        {"type":"add_layer","id":"clip","layerType":"video","name":"Picture","from":0,"duration":5,
         "content":{"asset":"b","trim":0,"speed":1,"embeddedAudio":false}}]})));
    ok(s.call("edit_video", json!({"operation":"trim","layerId":"clip","start":0,"end":frames / fps})));
    let (_, dur, _) = timing(&f.layer("clip"));
    assert!((dur * fps - frames).abs() < 0.05, "{dur} s is {} frames, not {frames}", dur * fps);
}

/// A speech service, as the app has (a headless host has none).
struct Heard;
impl Speech for Heard {
    fn transcribe(&self, _: &FrozenProject, _: &Value) -> Result<Value> {
        unreachable!()
    }
    fn captions(&self, _: &FrozenProject, _: &Value, _: u32) -> Result<Value> {
        unreachable!()
    }
}

/// A cut removes exactly the ranges it names, whatever transcript the host
/// holds (PM-768); words given with it are kept whole, the edges moving off
/// them.
#[test]
fn a_cut_is_exact_and_given_words_are_kept() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Heard));
    let mut s = f.session();
    f.clip(&mut s, 0., 10.);
    let result = ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[2.0,3.3]]}),
    ));
    assert_eq!(result["clip"]["wordsChecked"], 0, "{result}");
    assert_eq!(result["clip"]["cut"], json!([[2, 3.3]]));

    let given = ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[0.5,1.0]],
               "words":[["so", 0.4, 0.6]]}),
    ));
    assert_eq!(given["clip"]["wordsChecked"], 1, "{given}");
    assert_eq!(given["clip"]["movedOffWords"], 1);
    assert_eq!(given["clip"]["cut"], json!([[0.6, 1]]));
}

/// A speech service whose sound and words the cut gate measured: the
/// edge at 2.0 s sits in a sounding word with quiet 0.1 s on, and the range
/// starting at 5.0 s can't be placed.
struct Gated;
impl Speech for Gated {
    fn transcribe(&self, _: &FrozenProject, _: &Value) -> Result<Value> {
        unreachable!()
    }
    fn captions(&self, _: &FrozenProject, _: &Value, _: u32) -> Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &FrozenProject, _: Option<&str>, _: &str) -> Option<Vec<(f64, f64)>> {
        // The gate supersedes the transcript word guard.
        Some(vec![(2.4, 2.9)])
    }
    fn gate_cut(&self, _: &FrozenProject, args: &Value) -> Option<Value> {
        assert_eq!(args["ranges"], json!([[2.0, 3.0], [5.0, 6.0]]));
        Some(json!({"ranges": [[2.1, 3.0]],
            "snapped": [{"range": [2.0, 3.0], "edge": "start", "from": 2.0, "to": 2.1, "note": "start moved 0.10 s onto quiet"}],
            "held": [{"range": [5.0, 6.0], "edge": "start", "at": 5.0, "sounding": "“word”", "db": -18.0,
                      "quietBefore": 4.5, "quietAfter": null, "note": "held"}]}))
    }
}

/// The cut gate: a cut applies the ranges the gate placed (an edge moved
/// onto quiet), leaves out a held range and reports both; when every range
/// is held nothing is cut and the error carries the measurements.
#[test]
fn the_cut_gate_moves_edges_onto_quiet_and_holds_what_it_cannot_place() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Gated));
    let mut s = f.session();
    f.clip(&mut s, 0., 10.);
    let result = ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[2.0, 3.0], [5.0, 6.0]]}),
    ));
    assert_eq!(result["clip"]["cut"], json!([[2.1, 3]]), "{result}");
    assert_eq!(result["clip"]["wordsChecked"], 0, "{result}");
    assert_eq!(result["clip"]["snapped"][0]["to"], 2.1, "{result}");
    assert_eq!(
        result["clip"]["held"][0]["range"],
        json!([5, 6]),
        "{result}"
    );
}

/// A gate that put the end edge of the filler range at the lowest point
/// between words said in one breath (3.0105 s, between frames).
struct Tight;
impl Speech for Tight {
    fn transcribe(&self, _: &FrozenProject, _: &Value) -> Result<Value> {
        unreachable!()
    }
    fn captions(&self, _: &FrozenProject, _: &Value, _: u32) -> Result<Value> {
        unreachable!()
    }
    fn gate_cut(&self, _: &FrozenProject, _: &Value) -> Option<Value> {
        Some(json!({"ranges": [[2.0, 3.0105]],
            "snapped": [{"range": [2.0, 3.0], "edge": "end", "from": 3.0, "to": 3.0105, "crossfade": 0.008,
                         "dipDb": -38.2, "belowDb": 11.5, "note": "end moved"}],
            "held": [], "tight": [{"at": 3.0105, "crossfade": 0.008, "dipDb": -38.2, "belowDb": 11.5}]}))
    }
}

/// A tight join: the cut lands where the gate put it (between frames), the
/// piece before the join fades its sound out over half the crossfade and the
/// piece after fades in over the other half, and the cut's record keeps the
/// dip's measurement.
#[test]
fn a_tight_join_is_cut_at_its_dip_and_crossfaded() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Tight));
    let mut s = f.session();
    f.clip(&mut s, 0., 10.);
    let result = ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[2.0, 3.0]],
               "notes":[{"kind":"filler","reason":"um"}]}),
    ));
    assert_eq!(result["clip"]["cut"], json!([[2, 3.011]]), "{result}");
    assert_eq!(result["clip"]["snapped"][0]["crossfade"], 0.008, "{result}");
    let layers = f.read()["layers"].as_array().unwrap().clone();
    let fade = |l: &Value, key: &str| l["d"][key]["v"].as_f64().or(l["d"][key].as_f64());
    let before = layers.iter().find(|l| l["id"] == "clip").unwrap();
    let after = layers
        .iter()
        .find(|l| l["id"] != "clip" && l["type"] == "video")
        .unwrap();
    assert_eq!(fade(before, "audioFadeOut"), Some(0.004), "{before}");
    assert_eq!(fade(before, "audioFadeIn"), None, "{before}");
    assert_eq!(fade(after, "audioFadeIn"), Some(0.004), "{after}");
    assert_eq!(fade(after, "audioFadeOut"), None, "{after}");
    let record = &after["cuts"][0];
    assert_eq!(record["tight"]["dipDb"], -38.2, "{after}");
    assert_eq!(record["tight"]["crossfade"], 0.008, "{after}");
    assert!((after["d"]["trim"]["v"].as_f64().unwrap_or(after["d"]["trim"].as_f64().unwrap_or(0.)) - 4.0105).abs() < 1e-9, "{after}");
}

/// A gate that found the cut's edges in the recording's noise (w249): the
/// join is a blend of 40 ms.
struct Blend;
impl Speech for Blend {
    fn transcribe(&self, _: &FrozenProject, _: &Value) -> Result<Value> {
        unreachable!()
    }
    fn captions(&self, _: &FrozenProject, _: &Value, _: u32) -> Result<Value> {
        unreachable!()
    }
    fn gate_cut(&self, _: &FrozenProject, args: &Value) -> Option<Value> {
        let r = &args["ranges"][0];
        let (a, b) = (r[r.as_array()?.len() - 2].as_f64()?, r[r.as_array()?.len() - 1].as_f64()?);
        Some(json!({"ranges": [[a, b]], "snapped": [], "held": [],
            "tight": [{"at": b, "crossfade": 0.04, "dipDb": null, "belowDb": null, "blend": true}]}))
    }
}

/// A join in noise, cut through a script: the two pieces overlap their
/// sound by 40 ms with equal power (the piece before plays on 20 ms past
/// the join, the piece after starts 20 ms early: `audioOverlapOut` /
/// `audioOverlapIn`, which the mixer plays) instead of fading out and in,
/// the cut's record says so, and restoring the cut heals the clip with no
/// overlap left at the old join.
#[test]
fn a_join_in_noise_overlaps_its_sides_and_restore_heals_it() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Blend));
    let mut s = f.session();
    f.clip(&mut s, 0., 10.);
    let out = ok(s.call(
        "run_script",
        json!({"script": "return await pm.timeline.cut(pm.ids.layer(\"clip\"), [{ start: 2, end: 3, kind: \"pause\", reason: \"dead air\" }]);"}),
    ));
    assert_eq!(out["ok"], true, "{out}");
    ok(s.call("finish_session", json!({"commit":true})));
    let layers = f.read()["layers"].as_array().unwrap().clone();
    let num = |l: &Value, key: &str| l["d"][key]["v"].as_f64().or(l["d"][key].as_f64());
    let before = layers.iter().find(|l| l["id"] == "clip").unwrap();
    let after = layers.iter().find(|l| l["id"] != "clip" && l["type"] == "video").unwrap();
    assert_eq!(num(before, "audioOverlapOut"), Some(0.04), "{before}");
    assert_eq!(num(after, "audioOverlapIn"), Some(0.04), "{after}");
    for (l, key) in [(before, "audioFadeOut"), (after, "audioFadeIn"), (before, "audioOverlapIn"), (after, "audioOverlapOut")] {
        assert_eq!(num(l, key), None, "{key}: {l}");
    }
    assert_eq!(after["cuts"][0]["tight"]["blend"], true, "{after}");
    assert_eq!(after["cuts"][0]["tight"]["overlap"], 0.04, "{after}");
    let mut s = f.session();
    let listed = ok(s.call("run_script", json!({"script": "return (await pm.cuts.list())[0];"})));
    assert_eq!(listed["value"]["blend"], 0.04, "{listed}");
    let restored = ok(s.call(
        "run_script",
        json!({"script": "const c = (await pm.cuts.list())[0]; return await pm.cuts.restore(c.id);"}),
    ));
    assert_eq!(restored["ok"], true, "{restored}");
    ok(s.call("finish_session", json!({"commit":true})));
    let layers = f.read()["layers"].as_array().unwrap().clone();
    let videos: Vec<&Value> = layers.iter().filter(|l| l["type"] == "video").collect();
    assert_eq!(videos.len(), 1, "{layers:?}");
    assert_eq!(num(videos[0], "audioOverlapOut"), None, "{}", videos[0]);
    assert_eq!(num(videos[0], "audioOverlapIn"), None, "{}", videos[0]);
}

/// Every range held: nothing is cut, and the refusal says why.
struct AllHeld;
impl Speech for AllHeld {
    fn transcribe(&self, _: &FrozenProject, _: &Value) -> Result<Value> {
        unreachable!()
    }
    fn captions(&self, _: &FrozenProject, _: &Value, _: u32) -> Result<Value> {
        unreachable!()
    }
    fn gate_cut(&self, _: &FrozenProject, _: &Value) -> Option<Value> {
        Some(
            json!({"ranges": [], "snapped": [], "held": [{"range": [5.0, 6.0], "sounding": "“word”"}]}),
        )
    }
}
#[test]
fn a_cut_whose_every_range_is_held_cuts_nothing() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(AllHeld));
    let mut s = f.session();
    f.clip(&mut s, 0., 10.);
    let before = f.layer("clip");
    // Held is an outcome, not a failed call: the answer lists the range.
    let held = s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[5.0, 6.0]]}),
    );
    assert_eq!(held["isError"], false, "{held}");
    assert!(held.to_string().contains("Nothing was cut"), "{held}");
    assert!(
        held.to_string().contains("[5.0,6.0]") || held.to_string().contains("[5,6]"),
        "{held}"
    );
    assert_eq!(f.layer("clip"), before);
}

fn ids_of(f: &Fixture, kind: &str) -> Vec<Value> {
    f.read()["layers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["type"] == kind)
        .cloned()
        .collect()
}

/// A linked video and audio pair is cut as a pair: the audio loses the same
/// ranges, and every link still joins one video piece and one audio piece.
#[test]
fn a_cut_cuts_the_linked_audio_and_keeps_pairs() {
    let f = Fixture::new();
    let mut s = f.session();
    f.clip(&mut s, 0., 10.);
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"add_layer","id":"sound","layerType":"audio","name":"Talk audio","from":0,"duration":10,
         "content":{"asset":"a","trim":1}}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    f.commands(vec![
        pm_kernel::commands::ProLinkCommand::Link {
            video_id: "clip".into(),
            audio_id: "sound".into(),
            link_id: "pair".into(),
        }
        .into(),
    ]);
    let mut s = f.session();
    ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[2,4]]}),
    ));
    let spans = |kind: &str| {
        let mut v: Vec<_> = ids_of(&f, kind).iter().map(timing).collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v
    };
    assert_eq!(spans("video"), vec![(0., 2., 1.), (2., 6., 5.)]);
    assert_eq!(spans("audio"), vec![(0., 2., 1.), (2., 6., 5.)]);
    let mut links = std::collections::BTreeMap::<String, Vec<String>>::new();
    for l in ids_of(&f, "video").iter().chain(&ids_of(&f, "audio")) {
        let link = l["editLink"]["id"]
            .as_str()
            .expect("every piece stays linked");
        links
            .entry(link.into())
            .or_default()
            .push(l["type"].as_str().unwrap().into());
    }
    assert_eq!(links.len(), 2, "{links:?}");
    for members in links.values() {
        let mut members = members.clone();
        members.sort();
        assert_eq!(members, ["audio", "video"], "{links:?}");
    }
}

/// The composition never gets shorter than content the cut did not move: a
/// locked title at the end keeps its frames.
#[test]
fn a_cut_never_shortens_past_content_that_stays() {
    let f = Fixture::new();
    let mut s = f.session();
    f.clip(&mut s, 0., 20.);
    ok(s.call(
        "apply_commands",
        json!({"commands":[
        {"type":"add_layer","id":"title","layerType":"solid","from":18,"duration":2},
        {"type":"set_layer","target":"title","patch":{"locked":true}}]}),
    ));
    ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[2,6]]}),
    ));
    assert_eq!(f.read()["dur"], 20.0);
    assert_eq!(f.layer("title")["from"], 18.0);
}

/// Cutting the whole clip that fills the composition removes it and leaves
/// the composition as long as it was.
#[test]
fn cutting_a_whole_clip_that_fills_the_composition_removes_it() {
    let f = Fixture::new();
    let mut s = f.session();
    f.clip(&mut s, 0., 20.);
    ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[0,20]]}),
    ));
    assert!(ids_of(&f, "video").is_empty());
    assert_eq!(f.read()["dur"], 20.0);
}

/// A crossfade into the next clip stays paired with whichever piece now
/// ends the clip; when the cut takes that end, the neighbour's half goes.
#[test]
fn a_cut_keeps_crossfades_paired() {
    for (range, kept) in [(json!([[3, 4]]), true), (json!([[9, 10]]), false)] {
        let f = Fixture::new();
        let mut s = f.session();
        f.clip(&mut s, 0., 10.);
        ok(s.call("apply_commands", json!({"commands":[
            {"type":"add_layer","id":"next","layerType":"video","name":"Next","from":10,"duration":5,
             "content":{"asset":"a","trim":12,"speed":1,"embeddedAudio":false}}]})));
        ok(s.call("finish_session", json!({"commit":true})));
        {
            let mut host = f.host.lock().unwrap();
            let project = host.read_document(&f.id).unwrap();
            let raw = json!({"type":"set_transition","layer":"clip","edge":"out","pairedWith":"next",
                "transition":{"type":"crossfade","dur":0.5}});
            let cleaned = pm_mcp::commands::clean_commands(&[raw]).unwrap();
            let state = pm_kernel::state::StateSnapshot::seeded();
            let batch =
                pm_mcp::commands::plan_with_definitions(&project, &[], &cleaned, 0., Some(&state))
                    .unwrap();
            let revision = host.revision(&f.id).unwrap();
            host.apply_commands(&f.id, batch.commands, "Crossfade", Origin::Mcp, revision, 7)
                .unwrap();
        }
        assert_eq!(f.layer("next")["transitionIn"]["paired"], "clip");
        let mut s = f.session();
        let cut = ok(s.call(
            "edit_video",
            json!({"operation":"cut","layerId":"clip","ranges":range}),
        ));
        let last = cut["clip"]["pieceIds"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .clone();
        let next = f.layer("next");
        if kept {
            assert_eq!(
                f.layer(last.as_str().unwrap())["transitionOut"]["paired"],
                "next"
            );
            assert_eq!(next["transitionIn"]["paired"], last, "{next}");
        } else {
            assert!(next["transitionIn"].is_null(), "{next}");
        }
    }
}

/// A clip that ends a little before the composition (0.4 s here) still
/// leaves no dead space: the composition shortens by the time cut and keeps
/// its 0.4 s tail.
#[test]
fn a_cut_shortens_the_composition_when_the_clip_ended_last() {
    let f = Fixture::new();
    let mut s = f.session();
    f.clip(&mut s, 0., 19.6);
    let result = ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[2,4]]}),
    ));
    assert_eq!(result["clip"]["compositionDuration"], 18.0, "{result}");
    assert_eq!(f.read()["dur"], 18.0);
    let end = ids_of(&f, "video")
        .iter()
        .map(|l| {
            let (from, dur, _) = timing(l);
            from + dur
        })
        .fold(0., f64::max);
    assert!((end - 17.6).abs() < 1e-6, "{end}");
}

/// A silence cut under generated captions and a full-length grade layer
/// (w188): the cues after each cut move back with the speech, a cue inside
/// a cut goes, the grade layer loses the cut time, and the composition ends
/// where the picture now does instead of showing black.
#[test]
fn a_cut_closes_up_captions_and_a_grade_layer_over_it() {
    let f = Fixture::new();
    let mut s = f.session();
    f.clip(&mut s, 0., 20.);
    ok(s.call(
        "apply_commands",
        json!({"commands":[
        {"type":"add_layer","id":"grade","layerType":"adjustment","name":"Grade","from":0,"duration":20},
        {"type":"add_captions","id":"subs","cues":[
            {"start":1,"end":2,"text":"Before the pause."},
            {"start":4.2,"end":4.8,"text":"Um."},
            {"start":7,"end":8,"text":"After the pause."}]}]}),
    ));
    ok(s.call("finish_session", json!({"commit":true})));
    let mut s = f.session();
    let result = ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[3,6]]}),
    ));
    assert_eq!(result["clip"]["compositionDuration"], 17.0, "{result}");
    let cues: Vec<(f64, f64, String)> = f.layer("subs")["d"]["cues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["start"].as_f64().unwrap(),
                c["end"].as_f64().unwrap(),
                c["text"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        cues,
        vec![
            (1., 2., "Before the pause.".into()),
            (4., 5., "After the pause.".into())
        ]
    );
    assert_eq!(f.layer("grade")["dur"], 17.0);
    assert_eq!(f.read()["dur"], 17.0);
}

/// check_project counts a captions layer as picture only while a cue is up:
/// a full-length captions layer over a shorter clip leaves black frames,
/// and those are reported (w188: they read as "ok").
#[test]
fn a_captions_layer_with_no_cue_up_is_no_picture() {
    let f = Fixture::new();
    let mut s = f.session();
    f.clip(&mut s, 0., 10.);
    ok(s.call(
        "apply_commands",
        json!({"commands":[{"type":"set_composition","patch":{"duration":14}},
        {"type":"add_captions","id":"subs","cues":[{"start":1,"end":2,"text":"Hello."}]},
        {"type":"set_layer","target":"subs","patch":{"from":0,"duration":14}}]}),
    ));
    let check = ok(s.call("check_project", json!({})));
    let blank = check["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["code"] == "empty-frames")
        .unwrap_or_else(|| panic!("{check}"));
    assert_eq!(blank["ranges"], json!([[10, 14]]), "{check}");
}

/// A clip's own sound takes a gain and fades in place (w188: "Separate
/// embedded audio before adjusting gain" made raising a voice cut into ten
/// pieces twenty calls); the mixer plays its audioFadeIn/Out.
#[test]
fn a_clips_own_sound_takes_a_gain_in_place() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call(
        "apply_commands",
        json!({"commands":[
        {"type":"add_layer","id":"voice","layerType":"video","name":"Talk","from":0,"duration":10,
         "content":{"asset":"a","trim":0,"speed":1,"embeddedAudio":true}}]}),
    ));
    ok(s.call(
        "edit_video",
        json!({"operation":"audio","layerId":"voice","gain":3.5}),
    ));
    assert_eq!(f.layer("voice")["d"]["audioGain"]["v"], 3.5);
    ok(s.call(
        "edit_video",
        json!({"operation":"audio","layerId":"voice","fadeIn":0.5,"fadeOut":0.08}),
    ));
    let d = &f.layer("voice")["d"];
    assert_eq!(
        (
            d["audioFadeIn"]["v"].as_f64(),
            d["audioFadeOut"]["v"].as_f64()
        ),
        (Some(0.5), Some(0.08)),
        "{d}"
    );
    // Longer than the clip is still refused.
    let refused = s.call(
        "edit_video",
        json!({"operation":"audio","layerId":"voice","fadeIn":11}),
    );
    assert_eq!(refused["isError"], true);
}

/// A dissolve between two clips (w188): a `duration` key is refused with
/// the key it takes instead of being dropped, and get_project_state shows
/// what set_transition made, so an agent can check it.
#[test]
fn transitions_take_dur_and_show_in_the_state() {
    let f = Fixture::new();
    let mut s = f.session();
    f.clip(&mut s, 0., 5.);
    ok(s.call(
        "apply_commands",
        json!({"commands":[{"type":"add_layer","id":"next","layerType":"video","name":"Next","from":5,"duration":5,
            "content":{"asset":"a","trim":10,"speed":1,"embeddedAudio":false}}]}),
    ));
    let refused = s.call(
        "apply_commands",
        json!({"commands":[{"type":"set_transition","layer":"next","edge":"in",
            "transition":{"type":"crossfade","duration":0.5}}]}),
    );
    let text = refused["content"][0]["text"].as_str().unwrap();
    assert!(
        text.starts_with("set_transition's transition has no field duration. Did you mean dur?"),
        "{text}"
    );
    ok(s.call(
        "apply_commands",
        json!({"commands":[{"type":"set_transition","layer":"next","edge":"in","pairedWith":"clip",
            "transition":{"type":"crossfade","dur":0.5}}]}),
    ));
    let state = ok(s.call(
        "get_project_state",
        json!({"layerId":"next","propertyLimit":1}),
    ));
    let shown = &state["layers"][0]["transitions"]["in"];
    assert_eq!(shown["type"], "crossfade", "{state}");
    assert_eq!(shown["dur"], 0.5, "{state}");
}

/// A range to the media's own end, a few milliseconds past a clip that ends
/// on a frame, cuts to the clip's end.
#[test]
fn a_range_past_the_clip_by_under_a_frame_ends_at_the_clip() {
    let f = Fixture::new();
    let mut s = f.session();
    f.clip(&mut s, 0., 10.);
    let r = ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[9.0, 10.018]]}),
    ));
    assert_eq!(r["clip"]["removedSeconds"], 1.0, "{r}");
    let far = s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[5.0, 9.5]]}),
    );
    assert_eq!(far["isError"], true, "{far}");
}

/// A clip that ends between frames, cut at its tail and again before its
/// last piece: the composition ends where the picture does, with no
/// part-frame of black after it.
#[test]
fn a_clip_ending_between_frames_leaves_no_black_tail() {
    let f = Fixture::new();
    let mut s = f.session();
    // The clip on whole frames, the composition the media's length.
    f.clip(&mut s, 0., 10.);
    ok(s.call("apply_commands", json!({"commands":[{"type":"set_composition","patch":{"duration":10.018}}]})));
    ok(s.call("edit_video", json!({"operation":"cut","layerId":"clip","ranges":[[1.0, 2.0], [8.5, 9.0]]})));
    let last = |f: &Fixture| {
        ids_of(f, "video")
            .iter()
            .map(|l| l["from"].as_f64().unwrap() + l["dur"].as_f64().unwrap())
            .fold(0., f64::max)
    };
    let dur = f.read()["dur"].as_f64().unwrap();
    assert!((dur - last(&f)).abs() < 1e-6, "{dur} vs {}", last(&f));
    // A second cut in an earlier piece, by a range off the frame grid.
    let first = ids_of(&f, "video")
        .iter()
        .find(|l| l["from"].as_f64().unwrap() < 1e-6)
        .and_then(|l| l["id"].as_str().map(str::to_owned))
        .unwrap();
    ok(s.call("edit_video", json!({"operation":"cut","layerId":first,"ranges":[[0.2, 0.44]]})));
    let dur = f.read()["dur"].as_f64().unwrap();
    assert!((dur - last(&f)).abs() < 1e-6, "{dur} vs {}", last(&f));
}

/// Every layer on the composition's frames, and the pieces of one media
/// either butting exactly or a whole frame or more apart: no part-frame gap
/// or overlap (review hears and sees those as black flashes, w227).
fn assert_on_frames(f: &Fixture, after: &str) {
    let doc = f.read();
    let fps = doc["fps"].as_f64().unwrap_or(30.);
    let grid = |t: f64| ((t * fps) - (t * fps).round()).abs() < 1e-6;
    let mut clips: Vec<(f64, f64, String)> = vec![];
    for l in doc["layers"].as_array().unwrap() {
        let (from, dur) = (l["from"].as_f64().unwrap(), l["dur"].as_f64().unwrap());
        assert!(grid(from) && grid(from + dur), "after {after}: {} at {from}+{dur} is off the frame grid", l["id"]);
        if l["type"] == "video" {
            clips.push((from, from + dur, l["id"].as_str().unwrap().into()));
        }
    }
    clips.sort_by(|a, b| a.0.total_cmp(&b.0));
    for w in clips.windows(2) {
        let gap = w[1].0 - w[0].1;
        // Meeting is exact (w261: 0.2 µs apart, a frame fell between them).
        assert!(gap.abs() < 1e-9 || gap >= 1. / fps - 1e-6, "after {after}: {} to {} leaves {gap} s", w[0].2, w[1].2);
    }
}

/// w261: the ayers pieces had drifted 0.2 µs off their frames (a frame
/// fell between two of them, black in the export). A cut before such a
/// piece closes it up onto the frame the cut piece ends on, exactly.
#[test]
fn a_cut_closes_a_drifted_piece_up_onto_the_frame() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[{"type":"set_composition","patch":{"fps":29.97}}]})));
    let frames = |n: f64| n / 29.97;
    f.clip(&mut s, 0., frames(300.));
    ok(s.call("apply_commands", json!({"commands":[{"type":"add_layer","id":"after","layerType":"video","name":"Next","from":frames(300.) + 2.0086752883230474e-7,"duration":frames(30.),
        "content":{"asset":"a","trim":25,"speed":1,"embeddedAudio":false}}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    let mut s = f.session();
    ok(s.call("edit_video", json!({"operation":"cut","layerId":"clip","ranges":[[2.0123, 2.3194]]})));
    let end = ids_of(&f, "video").iter().filter(|l| l["id"] != "after").map(|l| l["from"].as_f64().unwrap() + l["dur"].as_f64().unwrap()).fold(0., f64::max);
    let after = f.layer("after")["from"].as_f64().unwrap();
    assert!((after - end).abs() < 1e-9, "the piece after starts {} s from the cut clip's end", after - end);
    assert!((after * 29.97 - (after * 29.97).round()).abs() < 1e-6, "{after} is off its frame");
    ok(s.call("finish_session", json!({"commit":true})));
}

/// w261: at 29.97 fps a frame is no exact number of seconds; cut after cut
/// placed pieces by summing seconds and left them 0.2 µs apart (a black
/// frame in the export). Every piece now starts on its frame number, and
/// the pieces meet exactly after each of many off-frame cuts.
#[test]
fn many_cuts_at_a_fractional_rate_leave_the_pieces_meeting_exactly() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[{"type":"set_composition","patch":{"fps":29.97}}]})));
    let frames = |n: f64| n / 29.97;
    f.clip(&mut s, 0., frames(570.));
    ok(s.call("apply_commands", json!({"commands":[{"type":"add_layer","id":"after","layerType":"video","name":"Next","from":frames(570.),"duration":frames(30.),
        "content":{"asset":"a","trim":25,"speed":1,"embeddedAudio":false}}]})));
    // Cut late to early, each a separate edit, by ranges off the grid.
    for k in (0..12).rev() {
        let at = 1.0 + k as f64 * 1.37 + 0.0123;
        let piece = ids_of(&f, "video")
            .into_iter()
            .find(|l| {
                let from = l["from"].as_f64().unwrap();
                from <= at && from + l["dur"].as_f64().unwrap() >= at + 0.31
            })
            .and_then(|l| l["id"].as_str().map(str::to_owned));
        let Some(piece) = piece else { continue };
        ok(s.call("edit_video", json!({"operation":"cut","layerId":piece,"ranges":[[at, at + 0.3071]]})));
        assert_on_frames(&f, &format!("cut {k}"));
    }
    // Put back every other cut, earliest first: the media comes back by its
    // record's (microsecond) length, the timeline by whole frames.
    let cuts = ok(s.call("get_timeline", json!({"limit":1,"cuts":true})))["cuts"].as_array().cloned().unwrap_or_default();
    assert!(cuts.len() >= 8, "{cuts:?}");
    for c in cuts.iter().step_by(2) {
        ok(s.call("edit_video", json!({"operation":"restore_cut","cutId":c["id"]})));
        assert_on_frames(&f, &format!("restore {}", c["id"]));
    }
    ok(s.call("finish_session", json!({"commit":true})));
}

/// w227: rippleDelete and trim at off-frame times, a cut over two clips, a
/// split and a move: after every edit each layer starts and ends on a frame
/// and the closed-up clips butt exactly.
#[test]
fn every_edit_lands_on_whole_frames_and_closes_butt_exactly() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"add_layer","id":"one","layerType":"video","name":"Talk","from":0,"duration":5,
         "content":{"asset":"a","trim":1,"speed":1,"embeddedAudio":false}},
        {"type":"add_layer","id":"two","layerType":"video","name":"Talk","from":5,"duration":5,
         "content":{"asset":"a","trim":8,"speed":1,"embeddedAudio":false}},
        {"type":"add_layer","id":"three","layerType":"video","name":"Talk","from":10,"duration":4,
         "content":{"asset":"a","trim":15,"speed":1,"embeddedAudio":false}}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    assert_on_frames(&f, "setup");
    let run = |body: &str, what: &str| {
        let mut s = f.session();
        let out = ok(s.call("run_script", json!({"script": body})));
        assert_eq!(out["ok"], true, "{what}: {out}");
        ok(s.call("finish_session", json!({"commit":true})));
        assert_on_frames(&f, what);
        out["value"].clone()
    };
    // Across the join of two clips, both ends between frames.
    run("return await pm.timeline.rippleDelete({ start: 4.0123, end: 5.4567, kind: \"other\", reason: \"test\" });", "a ripple delete over two clips");
    // Inside one clip, between frames.
    run("return await pm.timeline.rippleDelete({ start: 1.2345, end: 2.0011, kind: \"other\", reason: \"test\" });", "a ripple delete in one clip");
    run("return await pm.timeline.cut(pm.ids.layer(\"three\"), [[9.3337, 9.871], [10.4, 10.9999]], { kind: \"other\", reason: \"test\" });", "a cut with two ranges");
    run("return await pm.timeline.trim(pm.ids.layer(\"one\"), { end: 1.0 + 0.0137 });", "a trim at an off-frame time");
    run("const ls = (await pm.layers.list({ type: \"video\" })).sort((a, b) => a.start - b.start); return await pm.timeline.split(ls[ls.length - 1].id, ls[ls.length - 1].start + 0.517);", "a split");
    // Restoring a cut whose removed media was no whole number of frames.
    run("const c = (await pm.cuts.list())[0]; return await pm.cuts.restore(c.id);", "a restore");
    let mut s = f.session();
    ok(s.call("edit_video", json!({"operation":"move","layerId":"one","from":0.0123})));
    ok(s.call("finish_session", json!({"commit":true})));
    assert_on_frames(&f, "a move");
}
