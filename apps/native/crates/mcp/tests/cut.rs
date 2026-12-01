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
    // The opacity keys at clip time 5 and 5.5 (composition 5, 5.5) play in
    // the second piece, which now starts at 2 and shows source from 4.
    let keys: Vec<f64> = f.layer(&pieces[1])["p"]["opacity"]["kf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["t"].as_f64().unwrap())
        .collect();
    assert_eq!(keys, vec![1., 1.5]);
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

/// A speech service with a finished, word-timed transcript of the clip.
struct Heard;
impl Speech for Heard {
    fn transcribe(&self, _: &FrozenProject, _: &Value) -> Result<Value> {
        unreachable!()
    }
    fn captions(&self, _: &FrozenProject, _: &Value, _: u32) -> Result<Value> {
        unreachable!()
    }
    fn words(&self, _: &FrozenProject, layer: &str) -> Option<Vec<(f64, f64)>> {
        (layer == "clip").then(|| vec![(1.9, 2.3), (3.2, 3.6)])
    }
}

/// With a finished transcript of the clip, a cut whose edges fall inside
/// words keeps or takes each word whole, on whole frames; given words take
/// its place.
#[test]
fn a_transcript_keeps_cut_edges_off_words() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Heard));
    let mut s = f.session();
    f.clip(&mut s, 0., 10.);
    let result = ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[2.0,3.3]]}),
    ));
    assert_eq!(result["clip"]["wordsChecked"], 2, "{result}");
    assert_eq!(result["clip"]["movedOffWords"], 2);
    assert_eq!(result["clip"]["cut"], json!([[1.9, 3.2]]));

    let given = ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[0.5,1.0]],
               "words":[["so", 0.4, 0.6]]}),
    ));
    assert_eq!(given["clip"]["wordsChecked"], 1, "{given}");
    // A tie takes the word.
    assert_eq!(given["clip"]["cut"], json!([[0.4, 1]]));
}
