//! w258: edits that can never break a track or silently do nothing, end to
//! end through `run_script`.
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
        let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-integrity"));
        let mut host = Automation::new(root.clone(), root.join("exports")).unwrap();
        let id = host
            .create_project(&json!({"name":"Synthetic integrity","duration":30,"fps":25}))
            .unwrap()["projectId"]
            .as_str()
            .unwrap()
            .into();
        let fixture = Self {
            root,
            host: Arc::new(Mutex::new(host)),
            id,
        };
        fixture.commands(vec![MediaCommand::AddAsset{asset_id:"a".into(),asset:pm_model::json::parse(r#"{"id":"a","name":"Synthetic talk","kind":"video","dur":60,"w":640,"h":360,"persisted":true,"sourcePath":"/synthetic/talk.mp4"}"#).unwrap()}.into()]);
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
        ok(s.call("start_session", json!({"prompt":"Synthetic integrity"})));
        s
    }
    fn read(&self) -> Value {
        self.host.lock().unwrap().read_document(&self.id).unwrap()
    }
    fn fps(&self) -> f64 {
        self.read()["fps"].as_f64().unwrap_or(30.)
    }
    /// Clips of the talk as [id, from, dur, sourceIn], all with sound.
    fn clips(&self, clips: &[(&str, f64, f64, f64)]) {
        let mut s = self.session();
        let commands: Vec<Value> = clips
            .iter()
            .map(|(id, from, dur, trim)| json!({"type":"add_layer","id":id,"layerType":"video","name":"Talk","from":from,"duration":dur,
                "content":{"asset":"a","trim":trim,"speed":1,"embeddedAudio":true}}))
            .collect();
        ok(s.call("apply_commands", json!({ "commands": commands })));
        ok(s.call("finish_session", json!({"commit":true})));
    }
    /// The talk's clips as (from, end, id), in time order.
    fn timeline(&self) -> Vec<(f64, f64, String)> {
        let mut v: Vec<(f64, f64, String)> = self.read()["layers"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["type"] == "video")
            .map(|l| {
                let from = l["from"].as_f64().unwrap();
                (from, from + l["dur"].as_f64().unwrap(), l["id"].as_str().unwrap().to_owned())
            })
            .collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v
    }
    fn script(&self, body: &str) -> Value {
        let mut s = self.session();
        let out = s.call("run_script", json!({ "script": body }));
        ok(s.call("finish_session", json!({"commit":true})));
        out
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
fn text(v: &Value) -> String {
    v["content"][0]["text"].as_str().unwrap_or("").to_owned()
}
#[test]
fn custom_ease_reaches_scale_and_source_time_from_the_typed_api() {
    let f = Fixture::new();
    f.clips(&[("clip", 2., 4., 0.)]);
    let result = ok(f.script(
        r#"
        const clip = pm.ids.layer("clip");
        const ease = [0.0734, 0.9938, 0.9279, 0.9828] as const;
        await pm.keyframes.set(clip, "scale.x", [
            { time: 2, value: 180, ease }, { time: 3.2, value: 154.5 }
        ]);
        await pm.timeline.remap(clip, [
            { time: 2, source: 0, ease }, { time: 3.2, source: 2 },
        ]);
        "#,
    ));
    assert_eq!(result["ok"], true, "{result}");
    let doc = f.read();
    let clip = &doc["layers"][0];
    for keys in [&clip["p"]["scale.x"]["kf"], &clip["d"]["sourceTime"]["kf"]] {
        assert_eq!(keys[0]["t"].as_f64(), Some(0.), "{keys}");
        assert_eq!(keys[1]["t"].as_f64(), Some(1.2));
        assert_eq!(keys[0]["outInterp"], "bezier");
        assert_eq!(keys[1]["inInterp"], "bezier");
        assert!((keys[0]["outEase"]["influence"].as_f64().unwrap() - 7.34).abs() < 1e-6);
        assert!((keys[1]["inEase"]["influence"].as_f64().unwrap() - 7.21).abs() < 1e-6);
    }
}

/// Every clip meets the next exactly: no gap, no overlap.
fn butted(f: &Fixture, what: &str) {
    let t = f.timeline();
    let frame = 1. / f.fps();
    for w in t.windows(2) {
        let d = w[1].0 - w[0].1;
        assert!(d.abs() < frame / 2., "{what}: {} ends {} but {} starts {} ({d:+.3} s): {t:?}", w[0].2, w[0].1, w[1].2, w[1].0);
    }
}

/// The iskander corruption (round 13): a range across the tail of one clip,
/// the whole next one and the head of the third, where the first ran a frame
/// into the second (left by an earlier edit). The ripple used to leave the
/// third clip behind: a 1.32 s gap and 1.36 s of the speech doubled.
#[test]
fn a_cut_across_three_clips_after_a_one_frame_overlap_closes_up_exactly() {
    let f = Fixture::new();
    let frame = 1. / f.fps();
    // Source runs on from clip to clip; "b" starts a frame before "a" ends.
    f.clips(&[
        ("a", 0., 5.76, 1.),
        ("b", 5.76 - frame, 4.76 + frame, 6.76 - frame),
        ("c", 10.52, 4.52, 11.6),
        ("d", 15.04, 5.12, 16.3),
    ]);
    let out = f.script(
        "return await pm.timeline.cut([{ start: 4.4, end: 11.2, kind: \"aside\", reason: \"drop the aside\", exact: true }]);",
    );
    let v = ok(out.clone());
    assert_eq!(v["ok"], true, "{out}");
    let t = f.timeline();
    assert_eq!(t.len(), 3, "b is gone whole: {t:?}");
    // a's kept head, then c's kept tail right after it, then d: every later
    // clip moved by the time cut before it, keeping a's frame into c.
    let removed = v["value"]["removed"].as_f64().unwrap();
    assert!((removed - 6.8).abs() < 2. * frame, "{v}");
    // c closes up onto a keeping the frame a ran into the clip after it,
    // and d meets c exactly.
    assert_eq!(t[1].2, "c", "{t:?}");
    assert!((t[1].0 - (4.4 - frame)).abs() < 1e-6, "c closes up onto a: {t:?}");
    assert!((t[2].0 - t[1].1).abs() < 1e-6, "d meets c: {t:?}");
    // Nothing plays twice.
    let review = ok(f.script("return await pm.review({ frames: false, transcript: false, loudness: false, listen: false, rubric: { jumpCuts: false } });"));
    let found = review["value"]["findings"].to_string();
    assert!(!found.contains("doubled-audio") && !found.contains("\"gap\""), "{found}");
}

/// A ripple that would leave a clip behind is refused with what broke, and
/// the script rolls back: a locked clip after the cut can't close up.
#[test]
fn an_edit_that_would_open_a_gap_is_refused_and_rolled_back() {
    let f = Fixture::new();
    f.clips(&[("a", 0., 4., 1.), ("b", 4., 4., 5.)]);
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[{"type":"set_layer","target":"b","patch":{"locked":true}}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    let before = f.timeline();
    let out = f.script(
        "return await pm.timeline.cut(pm.ids.layer(\"a\"), [{ start: 1, end: 2, kind: \"pause\", reason: \"air\", exact: true }]);",
    );
    let said = text(&out);
    assert!(said.contains("break the timeline") && said.contains("gap"), "{out}");
    assert_eq!(f.timeline(), before, "rolled back");
}

/// Review reports a gap, and two clips of one recording at once, as
/// blocking.
#[test]
fn review_blocks_gaps_and_doubled_audio() {
    let f = Fixture::new();
    f.clips(&[("a", 0., 4., 1.), ("b", 5., 4., 6.), ("c", 8., 3., 11.)]);
    let review = ok(f.script("return await pm.review({ frames: false, transcript: false, loudness: false, listen: false, rubric: { jumpCuts: false } });"));
    let findings = review["value"]["findings"].as_array().unwrap().clone();
    let of = |kind: &str| findings.iter().find(|x| x["kind"] == kind).cloned();
    let gap = of("gap").unwrap_or_else(|| panic!("{findings:?}"));
    assert_eq!(gap["rank"], "blocking");
    assert_eq!(gap["measured"], 1.0);
    let doubled = of("doubled-audio").unwrap_or_else(|| panic!("{findings:?}"));
    assert_eq!(doubled["rank"], "blocking");
    assert_eq!(review["value"]["ok"], false, "{review}");
}

/// No silent no-ops: a one-frame ripple trim at a clip's head and a
/// one-frame exact cut there both take the frame; a trim to where the clip
/// already is and a one-frame cut inside a clip fail with the reason.
#[test]
fn edits_do_what_they_were_asked_or_say_why_not() {
    let f = Fixture::new();
    let frame = 1. / f.fps();
    // "c" plays to the media's very end.
    f.clips(&[("a", 0., 4., 1.), ("b", 4., 4., 5.), ("c", 8., 4., 56.)]);
    // trim({ start: one frame }, { ripple: true })
    let out = f.script(&format!("return await pm.timeline.trim(pm.ids.layer(\"a\"), {{ start: {frame} }}, {{ ripple: true }});"));
    assert_eq!(ok(out.clone())["ok"], true, "{out}");
    let t = f.timeline();
    assert!((t[0].1 - (4. - frame)).abs() < 1e-6, "{t:?}");
    butted(&f, "ripple trim");
    // cut([0, one frame], { exact: true })
    let out = f.script(&format!("return await pm.timeline.cut([{{ start: 0, end: {frame}, kind: \"other\", reason: \"stray frame\", exact: true }}]);"));
    let v = ok(out.clone());
    assert!((v["value"]["removed"].as_f64().unwrap() - frame).abs() < 1e-6, "{out}");
    butted(&f, "exact one-frame cut");
    // A trim to within half a frame of where it is: there already, and said.
    let t = f.timeline();
    let out = f.script(&format!("return await pm.timeline.trim(pm.ids.layer(\"a\"), {{ end: {} }}, {{ ripple: true }});", t[0].1 + 0.004));
    let v = ok(out.clone());
    assert_eq!(v["value"]["unchanged"], true, "{out}");
    assert!(v["value"]["note"].as_str().unwrap().contains("already plays"), "{out}");
    // A plain trim the media can't honour (past its end) changes nothing:
    // refused, saying so.
    let mut s = f.session();
    let r = s.call("edit_video", json!({"operation":"trim","layerId":"c","start":t[2].0,"end":t[2].1 + 1.}));
    assert_eq!(r["isError"], true, "{r}");
    assert!(text(&r).contains("Nothing changed"), "{r}");
    // A one-frame cut inside a clip would flash: refused, saying so.
    let out = f.script(&format!("return await pm.timeline.cut([{{ start: 2, end: {}, kind: \"other\", reason: \"x\", exact: true }}]);", 2. + frame));
    let said = text(&out);
    assert!(said.contains("Nothing was cut") && said.contains("two frames"), "{out}");
    assert_eq!(ok(f.script("return 1;"))["ok"], true);
}

/// A gate that holds any edge inside a word unless the edge is pinned or
/// the range exact, as the real one does when no quiet is near.
struct Words;
const WORDS: [(f64, f64); 4] = [(1.0, 2.6), (2.9, 3.4), (5.8, 6.3), (7.6, 8.2)];
impl Speech for Words {
    fn transcribe(&self, _: &FrozenProject, _: &Value) -> Result<Value> {
        unreachable!()
    }
    fn captions(&self, _: &FrozenProject, _: &Value, _: u32) -> Result<Value> {
        unreachable!()
    }
    fn gate_cut(&self, _: &FrozenProject, args: &Value) -> Option<Value> {
        let inside = |t: f64| WORDS.iter().any(|(a, b)| t > a + 1e-3 && t < b - 1e-3);
        let (mut ranges, mut held, mut notes) = (vec![], vec![], vec![]);
        for (i, r) in args["ranges"].as_array()?.iter().enumerate() {
            let (a, b) = (r[0].as_f64()?, r[1].as_f64()?);
            let note = args["notes"].get(i).cloned().unwrap_or(json!({}));
            let free = |edge: usize| note["exact"] == true || note["pin"][edge] == true;
            let bad = [(!free(0) && inside(a)).then_some(a), (!free(1) && inside(b)).then_some(b)];
            if let Some(at) = bad.iter().flatten().next() {
                held.push(json!({"range":[a, b], "edge":"start", "at": at, "sounding":"“word”", "note":"in a word"}));
            } else {
                ranges.push(json!([a, b]));
                notes.push(note);
            }
        }
        Some(json!({"ranges": ranges, "held": held, "snapped": [], "notes": notes}))
    }
}

/// A cut across framing splits of one take (split inside words): the split
/// edges are no joins, so they are never held; only the range's own edges
/// meet the sound. It used to hold every split edge and commit removed: 0.
#[test]
fn a_cut_across_framing_splits_cuts_through_the_splits() {
    let f = Fixture::new();
    f.host.lock().unwrap().speech = Some(Arc::new(Words));
    // One take, split at 3.2 and 6.0 (both inside words).
    f.clips(&[("p1", 0., 3.2, 0.), ("p2", 3.2, 2.8, 3.2), ("p3", 6., 4., 6.)]);
    let out = f.script(
        "return await pm.timeline.cut([{ start: 2.7, end: 7.0, kind: \"aside\", reason: \"drop the aside\" }]);",
    );
    let v = ok(out.clone());
    assert_eq!(v["ok"], true, "{out}");
    let removed = v["value"]["removed"].as_f64().unwrap();
    assert!((removed - 4.3).abs() < 0.05, "{out}");
    assert_eq!(v["value"]["heldCount"], 0, "{out}");
    butted(&f, "after the cut across splits");
    // A range whose own edge sits in a word is still held, and a cut that
    // removes nothing fails with the reason instead of committing removed: 0.
    let out = f.script(
        "return await pm.timeline.cut([{ start: 2.0, end: 2.5, kind: \"aside\", reason: \"x\" }]);",
    );
    let said = text(&out);
    assert!(said.contains("Nothing was cut") && said.contains("held"), "{out}");
}

/// Five-tips: a cue edit that puts another word in ("1" → "150,000", the
/// number the transcript misheard) is that cue's alone, never a correction
/// that rewrites "1 million views" elsewhere; a true respelling of the same
/// word ("umbility" → "humility") is kept.
#[test]
fn a_cue_edit_with_another_word_is_no_correction() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"add_captions","id":"cap","from":0,"duration":10,"cues":[
            {"start":0,"end":2,"text":"1 views,"},{"start":2,"end":4,"text":"1 million views,"},{"start":4,"end":6,"text":"his umbility"}],"language":"en"}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    let out = ok(f.script(
        "const cues = await pm.captions.cues(pm.ids.layer(\"cap\"));\n\
         const a = await pm.captions.edit(pm.ids.layer(\"cap\"), { op: \"update\", cues: [{ id: cues[0].id, text: \"150,000 views,\" }] });\n\
         const b = await pm.captions.edit(pm.ids.layer(\"cap\"), { op: \"update\", cues: [{ id: cues[2].id, text: \"his humility\" }] });\n\
         return { a: a ?? null, b: b ?? null, corrections: await pm.captions.corrections(), cues: (await pm.captions.cues(pm.ids.layer(\"cap\"))).map((c) => c.text) };",
    ));
    let v = &out["value"];
    assert_eq!(v["a"], Value::Null, "{out}");
    assert_eq!(v["corrections"], json!({"umbility": "humility"}), "{out}");
    assert_eq!(v["cues"][1], "1 million views,", "{out}");
}
