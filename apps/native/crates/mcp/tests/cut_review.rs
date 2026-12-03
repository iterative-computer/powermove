//! Cut records: every cut carries its kind, reason, words and check; a person
//! keeps cuts or restores any one as its own Undo step.
use pm_kernel::{Command as KernelCommand, MediaCommand, Origin};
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
    fn new() -> Self {
        let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-cut-review"));
        let mut host = Automation::new(root.clone(), root.join("exports")).unwrap();
        let id = host
            .create_project(&json!({"name":"Synthetic review","duration":20}))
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
        ok(s.call("start_session", json!({"prompt":"Synthetic review"})));
        s
    }
    fn read(&self) -> Value {
        self.host.lock().unwrap().read_document(&self.id).unwrap()
    }
    fn undo(&self) {
        self.host
            .lock()
            .unwrap()
            .undo(&self.id, Origin::Interface, 0)
            .unwrap();
    }
    fn videos(&self) -> Vec<(f64, f64, f64)> {
        let mut v: Vec<_> = self.read()["layers"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["type"] == "video")
            .map(timing)
            .collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v
    }
    fn cuts(&self, s: &mut McpSession) -> Vec<Value> {
        ok(s.call("get_timeline", json!({"limit":1,"cuts":true})))["cuts"]
            .as_array()
            .unwrap()
            .clone()
    }
    /// A 10 s talking clip (source 1–11 s) with a title after it.
    fn talk(&self) {
        let mut s = self.session();
        ok(s.call("apply_commands", json!({"commands":[
            {"type":"add_layer","id":"clip","layerType":"video","name":"Talk","from":0,"duration":10,
             "content":{"asset":"a","trim":1,"speed":1,"embeddedAudio":false}},
            {"type":"add_layer","id":"title","layerType":"solid","from":10,"duration":2}]})));
        ok(s.call("finish_session", json!({"commit":true})));
    }
    /// The agent's pass: a pause, a filler and an unsure restart, one write.
    fn agent_pass(&self) -> Value {
        let mut s = self.session();
        let result = ok(s.call(
            "edit_video",
            json!({"operation":"cut","layerId":"clip",
                "ranges":[[2,3],[5,5.4],[7,8]],
                "notes":[
                    {"kind":"pause","reason":"1 s of dead air after the greeting"},
                    {"kind":"filler","reason":"um before the point","words":"um"},
                    {"kind":"retake","reason":"restarted the sentence","check":"unsure"}],
                "words":[["so",6.8,6.95],["we",7.1,7.3],["went",7.4,7.7],["we",8.1,8.3]]}),
        ));
        ok(s.call("finish_session", json!({"commit":true})));
        result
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
fn src(c: &Value) -> [f64; 2] {
    [c["source"][0].as_f64().unwrap(), c["source"][1].as_f64().unwrap()]
}
fn timing(l: &Value) -> (f64, f64, f64) {
    let r = |v: f64| (v * 1000.).round() / 1000.;
    (
        r(l["from"].as_f64().unwrap()),
        r(l["dur"].as_f64().unwrap()),
        r(l["d"]["trim"]["v"].as_f64().or(l["d"]["trim"].as_f64()).unwrap()),
    )
}

/// Each removed span is a record: kind, reason, words (given, or heard from
/// the transcript), check, the media seconds it took and where its join is.
#[test]
fn every_cut_is_recorded_with_kind_reason_words_and_check() {
    let f = Fixture::new();
    f.talk();
    let result = f.agent_pass();
    assert_eq!(result["clip"]["cutIds"].as_array().unwrap().len(), 3, "{result}");
    let mut s = f.session();
    let cuts = f.cuts(&mut s);
    let brief: Vec<_> = cuts
        .iter()
        .map(|c| {
            (
                c["kind"].as_str().unwrap().to_owned(),
                c["words"].as_str().unwrap().to_owned(),
                c["check"].as_str().map(str::to_owned),
                c["time"].as_f64().unwrap(),
                c["length"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        brief,
        vec![
            ("pause".into(), "".into(), None, 2.0, 1.0),
            ("filler".into(), "um".into(), None, 4.0, 0.4),
            // The restart's words come from the transcript passed with it.
            ("retake".into(), "we went".into(), Some("unsure".into()), 5.6, 1.0),
        ]
    );
    assert_eq!(cuts[0]["reason"], "1 s of dead air after the greeting");
    assert_eq!(src(&cuts[0]), [3.0, 4.0]);
    assert_eq!(src(&cuts[2]), [8.0, 9.0]);
    assert!(cuts.iter().all(|c| c["edge"] == "in" && c["state"].is_null()));
    assert!(cuts.iter().all(|c| c["mediaId"] == "a"));
    // The records travel on the pieces; the timeline itself is the cut.
    assert_eq!(
        f.videos(),
        vec![(0., 2., 1.), (2., 2., 4.), (4., 1.6, 6.4), (5.6, 2., 9.)]
    );
}

/// Ranges of different kinds that meet become one cut whose record keeps
/// each one's kind, reason and words (`parts`), and restores as one.
#[test]
fn ranges_that_meet_keep_their_own_kinds_in_one_record() {
    let f = Fixture::new();
    f.talk();
    let mut s = f.session();
    ok(s.call("edit_video", json!({"operation":"cut","layerId":"clip","ranges":[[2.0, 3.0], [3.0, 3.4]],
        "notes":[{"kind":"aside","reason":"to the crew","words":"is it on"},{"kind":"filler","reason":"um","words":"um"}]})));
    ok(s.call("finish_session", json!({"commit":true})));
    let mut s = f.session();
    let cuts = f.cuts(&mut s);
    assert_eq!(cuts.len(), 1, "{cuts:?}");
    let parts: Vec<_> = cuts[0]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["kind"].as_str().unwrap(), p["words"].as_str().unwrap()))
        .collect();
    assert_eq!(parts, vec![("aside", "is it on"), ("filler", "um")]);
    assert_eq!(cuts[0]["reason"], "aside: to the crew; filler: um");
    ok(s.call(
        "edit_video",
        json!({"operation":"restore_cut","cutId":cuts[0]["id"]}),
    ));
    ok(s.call("finish_session", json!({"commit":true})));
    assert_eq!(f.videos(), vec![(0., 10., 1.)]);
}

/// Revising a cut by hand (a trim that takes a little more, then
/// record_cut again) updates its one record in place, and the list reads
/// the media the join leaves out now.
#[test]
fn a_revised_cut_keeps_one_record_that_follows_the_trim() {
    let f = Fixture::new();
    f.talk();
    let mut s = f.session();
    ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[2.0, 3.0]],
        "notes":[{"kind":"filler","reason":"um","words":"um"}]}),
    ));
    ok(s.call("finish_session", json!({"commit":true})));
    let mut s = f.session();
    let tail = f.read()["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["type"] == "video" && l["from"].as_f64() == Some(2.0))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // Take 0.2 s more after the join: the later piece starts later in its media.
    ok(s.call(
        "edit_video",
        json!({"operation":"trim","layerId":tail,"start":2.2,"end":9.0}),
    ));
    ok(s.call(
        "edit_layer_strips",
        json!({"operation":"move","layerIds":[tail],"delta":-0.2}),
    ));
    let cuts = f.cuts(&mut s);
    assert_eq!(cuts.len(), 1, "{cuts:?}");
    assert_eq!(src(&cuts[0]), [3.0, 4.2], "{cuts:?}");
    ok(s.call("edit_video", json!({"operation":"record_cut","layerId":tail,"notes":[{"kind":"filler","reason":"um and the breath","words":"um"}]})));
    let cuts = f.cuts(&mut s);
    assert_eq!(cuts.len(), 1, "{cuts:?}");
    assert_eq!(cuts[0]["reason"], "um and the breath");
    assert_eq!(src(&cuts[0]), [3.0, 4.2]);
}

/// A cut that runs to the clip's end is recorded on the last piece ("out").
#[test]
fn a_cut_to_the_clips_end_is_recorded_on_the_piece_before_it() {
    let f = Fixture::new();
    f.talk();
    let mut s = f.session();
    ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[8,10]],
               "notes":[{"kind":"aside","reason":"talks to the camera operator","check":"creative"}]}),
    ));
    let cuts = f.cuts(&mut s);
    assert_eq!(cuts.len(), 1);
    assert_eq!(cuts[0]["edge"], "out");
    assert_eq!(cuts[0]["time"], 8.0);
    assert_eq!(cuts[0]["check"], "creative");
    assert_eq!(src(&cuts[0]), [9.0, 11.0]);
}

/// A wrong kind or check is refused before anything is cut.
#[test]
fn bad_notes_are_refused_before_anything_is_cut() {
    let f = Fixture::new();
    f.talk();
    let before = f.read();
    let mut s = f.session();
    for notes in [
        json!([{"kind":"breath"}]),
        json!([{"kind":"pause","check":"maybe"}]),
        json!([{"kind":"pause"},{"kind":"pause"}]),
    ] {
        let refused = s.call(
            "edit_video",
            json!({"operation":"cut","layerId":"clip","ranges":[[2,3]],"notes":notes}),
        );
        assert_eq!(refused["isError"], true, "{refused}");
    }
    assert_eq!(f.read()["layers"], before["layers"]);
}

/// Restore puts one cut back as its own Undo step: the media returns, the
/// pieces either side are one clip again, later layers open up, the other
/// cuts stay; Undo takes back only the restore.
#[test]
fn restoring_one_cut_is_its_own_undo_step() {
    let f = Fixture::new();
    f.talk();
    f.agent_pass();
    let cut_state = f.read();
    assert_eq!(cut_state["layers"].as_array().unwrap().iter().find(|l| l["id"] == "title").unwrap()["from"], 7.6);
    let mut s = f.session();
    let cuts = f.cuts(&mut s);
    let filler = cuts[1]["id"].as_str().unwrap().to_owned();
    let restored = ok(s.call(
        "edit_video",
        json!({"operation":"restore_cut","cutId":filler}),
    ));
    ok(s.call("finish_session", json!({"commit":true})));
    assert_eq!(restored["clip"]["restored"], filler.as_str(), "{restored}");
    assert_eq!(restored["clip"]["seconds"], 0.4);
    assert_eq!(restored["clip"]["joined"], true);
    // The pieces before and after the filler are one clip again.
    assert_eq!(f.videos(), vec![(0., 2., 1.), (2., 4., 4.), (6., 2., 9.)]);
    let doc = f.read();
    let title = doc["layers"].as_array().unwrap().iter().find(|l| l["id"] == "title").unwrap();
    assert_eq!(title["from"], 8.0);
    let mut s = f.session();
    let left: Vec<_> = f.cuts(&mut s).iter().map(|c| c["kind"].clone()).collect();
    assert_eq!(left, vec![json!("pause"), json!("retake")]);

    f.undo();
    let after = f.read();
    assert_eq!(after["layers"], cut_state["layers"]);
    assert_eq!(after["dur"], cut_state["dur"]);
}

/// Restoring every cut, in any order, gives back the clip as it was.
#[test]
fn restoring_every_cut_gives_back_the_clip() {
    let f = Fixture::new();
    f.talk();
    let original = f.videos();
    f.agent_pass();
    let mut s = f.session();
    let ids: Vec<String> = f
        .cuts(&mut s)
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_owned())
        .collect();
    for id in [&ids[2], &ids[0], &ids[1]] {
        ok(s.call("edit_video", json!({"operation":"restore_cut","cutId":id})));
    }
    ok(s.call("finish_session", json!({"commit":true})));
    assert_eq!(f.videos(), original);
    let doc = f.read();
    let title = doc["layers"].as_array().unwrap().iter().find(|l| l["id"] == "title").unwrap();
    assert_eq!(title["from"], 10.0);
    let clip = doc["layers"].as_array().unwrap().iter().find(|l| l["type"] == "video").unwrap();
    assert!(clip.get("cuts").is_none(), "{clip}");
    assert_eq!(doc["dur"], 20.0);
}

/// Restoring a cut at the clip's end grows a composition the cut shortened.
#[test]
fn restoring_the_end_cut_grows_the_composition_back() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"add_layer","id":"clip","layerType":"video","name":"Talk","from":10,"duration":10,
         "content":{"asset":"a","trim":1,"speed":1,"embeddedAudio":false}}]})));
    ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[18,20]],"notes":[{"kind":"other","reason":"tail"}]}),
    ));
    assert_eq!(f.read()["dur"], 18.0);
    let id = f.cuts(&mut s)[0]["id"].as_str().unwrap().to_owned();
    let r = ok(s.call("edit_video", json!({"operation":"restore_cut","cutId":id})));
    assert_eq!(r["clip"]["compositionDuration"], 20.0, "{r}");
    assert_eq!(f.read()["dur"], 20.0);
    assert_eq!(f.videos(), vec![(10., 10., 1.)]);
}

/// Keep marks cuts reviewed; they stay listed, as kept.
#[test]
fn keep_marks_cuts_as_kept() {
    let f = Fixture::new();
    f.talk();
    f.agent_pass();
    let mut s = f.session();
    let cuts = f.cuts(&mut s);
    let pause = cuts[0]["id"].clone();
    ok(s.call("edit_video", json!({"operation":"keep_cuts","cutIds":[pause]})));
    let states: Vec<_> = f.cuts(&mut s).iter().map(|c| c["state"].clone()).collect();
    assert_eq!(states, vec![json!("kept"), Value::Null, Value::Null]);
    let refused = s.call("edit_video", json!({"operation":"keep_cuts","cutIds":["cut_nope"]}));
    assert_eq!(refused["isError"], true);
}

/// A linked pair holds each record on both halves; restore puts both back
/// and they stay one linked clip.
#[test]
fn restoring_a_linked_pair_restores_both_halves() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"add_layer","id":"clip","layerType":"video","name":"Talk","from":0,"duration":10,
         "content":{"asset":"a","trim":1,"speed":1,"embeddedAudio":false}},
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
        json!({"operation":"cut","layerId":"clip","ranges":[[2,4]],"notes":[{"kind":"pause","reason":"long pause"}]}),
    ));
    let cuts = f.cuts(&mut s);
    assert_eq!(cuts.len(), 1, "one record listed for the pair");
    let id = cuts[0]["id"].as_str().unwrap().to_owned();
    ok(s.call("edit_video", json!({"operation":"restore_cut","cutId":id})));
    let doc = f.read();
    let kinds: Vec<_> = doc["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| (l["type"].as_str().unwrap().to_owned(), timing(l), l["editLink"]["id"].clone()))
        .collect();
    assert_eq!(kinds.len(), 2, "{kinds:?}");
    for (_, t, link) in &kinds {
        assert_eq!(*t, (0., 10., 1.));
        assert_eq!(*link, kinds[0].2);
    }
}

/// A join that was cut again can't be restored out of order: the later cut
/// goes back first, then the earlier one does.
/// One record per join (w246): a cut made at a join that already has one
/// (a filler cut beside the pause cut before it) joins that record, with
/// both cuts' kinds in `parts` and the later id in `merged`. Either id
/// reaches it; restoring puts the whole join back in one step.
#[test]
fn cuts_meeting_at_one_join_are_one_record() {
    let f = Fixture::new();
    f.talk();
    let mut s = f.session();
    ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[2,3]],"notes":[{"kind":"pause","reason":"dead air"}]}),
    ));
    let first = f.cuts(&mut s)[0]["id"].as_str().unwrap().to_owned();
    // The piece after the join now starts at 2; cut its head too.
    let piece = f.read()["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["type"] == "video" && l["from"] == 2.0)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":piece,"ranges":[[2,2.5]],"notes":[{"kind":"filler","reason":"uh","words":"uh"}]}),
    ))["clip"]
        .clone();
    assert_eq!(r["cutIds"], json!([first]), "{r}");
    let second = r["merged"][0]["cut"].as_str().unwrap().to_owned();
    assert_eq!(r["merged"][0]["into"], first.as_str(), "{r}");
    let cuts = f.cuts(&mut s);
    assert_eq!(cuts.len(), 1, "{cuts:?}");
    let c = &cuts[0];
    assert_eq!(c["id"], first.as_str());
    assert_eq!(c["merged"], json!([second]));
    assert_eq!(c["kind"], "filler");
    assert_eq!(c["words"], "uh");
    assert_eq!(src(c), [3., 4.5]);
    assert_eq!(c["parts"].as_array().unwrap().len(), 2, "{c}");
    // Only one record holds the join's media.
    let held: usize = f.read()["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["cuts"].as_array().map_or(0, Vec::len))
        .sum();
    assert_eq!(held, 1);
    // Restore by the id that was merged away: the whole join comes back.
    ok(s.call("edit_video", json!({"operation":"restore_cut","cutId":second})));
    assert_eq!(f.videos(), vec![(0., 10., 1.)]);
}

/// A cut that takes the tail of the piece before a join (an out edge moved
/// earlier) joins the record the piece after it holds.
#[test]
fn a_cut_into_the_piece_before_a_join_joins_its_record() {
    let f = Fixture::new();
    f.talk();
    let mut s = f.session();
    ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[4,5]],"notes":[{"kind":"pause","reason":"dead air"}]}),
    ));
    let r = ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[3.5,4]],"notes":[{"kind":"filler","reason":"um","words":"um","exact":true}]}),
    ));
    let cuts = f.cuts(&mut s);
    assert_eq!(cuts.len(), 1, "{r} {cuts:?}");
    assert_eq!(src(&cuts[0]), [4.5, 6.]);
    ok(s.call("edit_video", json!({"operation":"restore_cut","cutId":cuts[0]["id"]})));
    assert_eq!(f.videos(), vec![(0., 10., 1.)]);
}

/// Through `run_script`: described ranges become records, pm.cuts.list reads
/// them, pm.cuts.restore puts one back; a filler cut takes its word even with
/// the transcript passed, while a pause keeps to where nobody speaks.
#[test]
fn scripts_describe_list_and_restore_cuts() {
    let f = Fixture::new();
    f.talk();
    let mut s = f.session();
    let out = ok(s.call(
        "run_script",
        json!({"script": r#"
const words: Word[] = [
  { text: "hello", start: 1.2, end: 1.8 },
  { text: "um", start: 5.05, end: 5.35 },
  { text: "so", start: 5.5, end: 5.8 },
];
const clip = pm.ids.layer("clip");
const r = await pm.timeline.cut(clip, [
  { start: 1.5, end: 3, kind: "pause", reason: "dead air after hello" },
  { start: 5, end: 5.4, kind: "filler", reason: "um before the point", words: "um", check: "unsure" },
], { words });
const listed = await pm.cuts.list();
const back = await pm.cuts.restore(listed[0].id);
return { r, listed, back, after: await pm.cuts.list() };
"#}),
    ));
    assert_eq!(out["ok"], true, "{out}");
    let v = &out["value"];
    assert_eq!(v["r"]["cutIds"].as_array().unwrap().len(), 2, "{v}");
    let listed = v["listed"].as_array().unwrap();
    assert_eq!(listed.len(), 2, "{v}");
    assert_eq!(listed[0]["kind"], "pause");
    // The pause kept off "hello" (ends 1.8, plus 0.05 of air).
    assert!(listed[0]["length"].as_f64().unwrap() < 1.2, "{v}");
    assert_eq!(listed[1]["kind"], "filler");
    assert_eq!(listed[1]["words"], "um");
    assert_eq!(listed[1]["check"], "unsure");
    assert_eq!(listed[1]["approved"], false);
    assert!(listed[1]["joins"]["out"].is_string() && listed[1]["joins"]["in"].is_string(), "{v}");
    assert_eq!(v["back"]["restored"], listed[0]["id"]);
    assert_eq!(v["back"]["joined"], true);
    let after = v["after"].as_array().unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0]["id"], listed[1]["id"]);
}

/// A filler said between two words with no air around them goes alone: its
/// own word no longer holds the edges off it, so they never walk out
/// through the words either side (by under 15 ms, a word's tail, where the
/// next whole frame would play more of the filler: w232).
#[test]
fn a_filler_between_touching_words_takes_only_itself() {
    let f = Fixture::new();
    f.talk();
    let mut s = f.session();
    let r = ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[1.62,2.14]],
               "notes":[{"kind":"filler","reason":"um","words":"um"}],
               "words":[["Okay",1.12,1.64],["um",1.64,2.12],["is",2.12,2.28],["this",2.28,2.52]]}),
    ));
    let cut = r["clip"]["cut"][0].clone();
    let (a, b) = (cut[0].as_f64().unwrap(), cut[1].as_f64().unwrap());
    assert!(a >= 1.64 - 0.015 && b <= 2.12 + 1e-6, "{cut}");
    assert!(b - a > 0.4, "{cut}");
}

/// The cut gate's ranges (edges moved onto quiet, a range held back) keep
/// the notes of the ranges they came from.
#[test]
fn gated_ranges_keep_their_notes() {
    let a = json!({"ranges":[[2,3],[5,5.4],[7,8]],
        "notes":[{"kind":"pause"},{"kind":"filler","words":"um"},{"kind":"retake","check":"unsure"}],
        "words":[["we",7.1,7.3],["went",7.4,7.7]]});
    // The filler was held; the restart's start moved onto quiet.
    let notes = pm_mcp::cut_review::realign(&a, &json!([[2.0,3.0],[6.95,8.0]])).unwrap();
    assert_eq!(notes[0]["kind"], "pause");
    assert_eq!(notes[1]["kind"], "retake");
    assert_eq!(notes[1]["check"], "unsure");
    assert_eq!(notes[1]["words"], "we went");
    assert!(pm_mcp::cut_review::realign(&json!({"ranges":[[1,2]]}), &json!([[1,2]])).is_none());
}

/// A restore heals the through-edit: two pieces whose framing differs only by
/// a punch-in become one clip with one framing (no zoom in the middle of a
/// word), and a composition that ended with its content still does.
#[test]
fn restoring_a_punched_in_join_heals_it_with_one_framing_and_no_tail() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"add_layer","id":"clip","layerType":"video","name":"Talk","from":0,"duration":10,
         "content":{"asset":"a","trim":1,"speed":1,"embeddedAudio":false}}]})));
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"set_composition","patch":{"duration":10}}]})));
    ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[3,3.5],[6,6.4]],
            "notes":[{"kind":"pause","reason":"pause"},{"kind":"pause","reason":"pause"}]}),
    ));
    assert!((f.read()["dur"].as_f64().unwrap() - 9.1).abs() < 1e-6, "{}", f.read()["dur"]);
    // Punch in on the middle piece, as tighten's punch-in does.
    let middle = f.read()["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["type"] == "video" && (l["from"].as_f64().unwrap() - 3.).abs() < 1e-6)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"set_property","target":middle,"path":"scale.x","value":110,"mode":"static"},
        {"type":"set_property","target":middle,"path":"scale.y","value":110,"mode":"static"},
        {"type":"set_property","target":middle,"path":"c.audioGain","value":2,"mode":"static"}]})));
    let cuts = f.cuts(&mut s);
    let first = cuts[0]["id"].as_str().unwrap().to_owned();
    let r = ok(s.call("edit_video", json!({"operation":"restore_cut","cutId":first})));
    assert_eq!(r["clip"]["joined"], true, "{r}");
    let doc = f.read();
    let videos: Vec<&Value> = doc["layers"].as_array().unwrap().iter().filter(|l| l["type"] == "video").collect();
    assert_eq!(videos.len(), 2, "the two pieces are one clip again: {videos:?}");
    // The healed clip keeps the framing that still differs from the piece
    // cut against it (the last piece, unpunched): the punch-in.
    let healed = videos.iter().find(|l| l["from"] == 0.0).unwrap();
    let last = videos.iter().find(|l| l["from"] != 0.0).unwrap();
    assert_ne!(healed["p"], last["p"], "the remaining join still reads as a punch-in");
    assert_eq!(f.videos(), vec![(0., 6., 1.), (6., 3.6, 7.4)]);
    // Each side keeps its own gain (voices evened per speaker): keyed at the
    // join (3 s in: the put-back media plays with the piece that held its record).
    let gain = &healed["d"]["audioGain"]["kf"];
    assert_eq!(gain.as_array().map(Vec::len), Some(2), "{healed}");
    assert_eq!((gain[0]["v"].as_f64(), gain[1]["v"].as_f64()), (Some(1.), Some(2.)), "{healed}");
    assert!((gain[0]["t"].as_f64().unwrap() - 2.98).abs() < 1e-6, "{healed}");
    // No blank tail: the composition ends where its content does.
    assert!((doc["dur"].as_f64().unwrap() - 9.6).abs() < 1e-6, "{}", doc["dur"]);
}

/// Pieces whose gain is keyed (voices evened per speaker, a ramp where the
/// speaker changes) still heal: each side's keys carry into the one clip.
#[test]
fn restoring_between_pieces_with_keyed_gain_heals_and_keeps_the_keys() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"add_layer","id":"clip","layerType":"video","name":"Talk","from":0,"duration":10,
         "content":{"asset":"a","trim":1,"speed":1,"embeddedAudio":true}}]})));
    ok(s.call(
        "edit_video",
        json!({"operation":"cut","layerId":"clip","ranges":[[4,5]],"notes":[{"kind":"pause","reason":"pause"}]}),
    ));
    // The first piece ramps from one speaker's gain to the other's.
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"replace_keyframes","target":"clip","path":"c.audioGain",
         "keyframes":[{"time":1.9,"value":0.5},{"time":2.1,"value":2}]}]})));
    let id = f.cuts(&mut s)[0]["id"].as_str().unwrap().to_owned();
    let r = ok(s.call("edit_video", json!({"operation":"restore_cut","cutId":id})));
    assert_eq!(r["clip"]["joined"], true, "{r}");
    let doc = f.read();
    let videos: Vec<&Value> = doc["layers"].as_array().unwrap().iter().filter(|l| l["type"] == "video").collect();
    assert_eq!(videos.len(), 1, "{videos:?}");
    let keys: Vec<(f64, f64)> = videos[0]["d"]["audioGain"]["kf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| (k["t"].as_f64().unwrap(), k["v"].as_f64().unwrap()))
        .collect();
    // Its own ramp stays; the later piece (unset, 1) takes over at the join.
    assert_eq!(&keys[..2], &[(1.9, 0.5), (2.1, 2.)], "{keys:?}");
    assert!(keys.iter().any(|k| k.1 == 1.), "{keys:?}");
}
