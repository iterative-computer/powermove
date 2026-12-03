//! What the main reads return, against what api.d.ts declares (w234: Sol's
//! scripts failed on types that lagged the runtime: the Join type had no
//! outSource/inSource). Every key a value carries must be declared, and every
//! key declared required must be there, for the dialogue read, review (its
//! joins and findings), tighten (its ranges and review items), the cut list
//! and reels.make. A change to either side that the other doesn't follow
//! fails here.
use pm_kernel::{MediaCommand, Origin};
use pm_mcp::{Automation, McpSession};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};

const API: &str = include_str!("../src/script/api.d.ts");

/// Each interface's keys: (key, optional); `open` when it takes any key.
struct Shape {
    keys: BTreeMap<String, bool>,
    open: bool,
}

fn strip_comments(src: &str) -> String {
    let mut out = String::new();
    let mut rest = src;
    while let Some(at) = rest.find("/*") {
        out.push_str(&rest[..at]);
        rest = rest[at..]
            .find("*/")
            .map_or("", |end| &rest[at + end + 2..]);
    }
    out.push_str(rest);
    out.lines()
        .map(|l| l.find("//").map_or(l, |at| &l[..at]))
        .collect::<Vec<_>>()
        .join("\n")
}

fn shapes() -> BTreeMap<String, Shape> {
    let src = strip_comments(API);
    let mut out: BTreeMap<String, Shape> = BTreeMap::new();
    let mut extends: Vec<(String, Vec<String>)> = vec![];
    let mut rest = src.as_str();
    while let Some(at) = rest.find("interface ") {
        let after = &rest[at + "interface ".len()..];
        let name: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let Some(open) = after.find('{') else { break };
        let head = &after[name.len()..open];
        let parents: Vec<String> = head
            .split("extends")
            .nth(1)
            .map(|p| {
                p.split(',')
                    .map(|x| {
                        x.trim()
                            .chars()
                            .take_while(|c| c.is_ascii_alphanumeric())
                            .collect()
                    })
                    .filter(|x: &String| !x.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let body = &after[open..];
        let (mut brace, mut square, mut paren) = (0i32, 0i32, 0i32);
        let mut keys = BTreeMap::new();
        let mut open_keys = false;
        let mut end = body.len();
        let chars: Vec<(usize, char)> = body.char_indices().collect();
        let mut k = 0;
        while k < chars.len() {
            let (i, c) = chars[k];
            match c {
                '{' => brace += 1,
                '}' => {
                    brace -= 1;
                    if brace == 0 {
                        end = i;
                        break;
                    }
                }
                '[' => {
                    if brace == 1 && square == 0 && paren == 0 && body[i..].starts_with("[key") {
                        open_keys = true;
                    }
                    square += 1;
                }
                ']' => square -= 1,
                '(' => paren += 1,
                ')' => paren -= 1,
                c if brace == 1
                    && square == 0
                    && paren == 0
                    && (c.is_ascii_alphabetic() || c == '_') =>
                {
                    // A key at the top level: an identifier, then `?:` or `:`.
                    let prev = body[..i].chars().last().unwrap_or(' ');
                    if prev.is_ascii_alphanumeric() || prev == '_' || prev == '"' || prev == '.' {
                        k += 1;
                        continue;
                    }
                    let word: String = body[i..]
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    let tail = body[i + word.len()..].trim_start();
                    if word == "readonly" {
                        k += word.len();
                        continue;
                    }
                    if tail.starts_with("?:") || tail.starts_with(':') {
                        // The key's type runs to the next `;` at this level:
                        // an identifier inside it is not a key.
                        keys.insert(word.clone(), tail.starts_with("?:"));
                        let mut depth = 0i32;
                        let mut j = k + word.len();
                        while j < chars.len() {
                            match chars[j].1 {
                                '{' | '[' | '(' | '<' => depth += 1,
                                '}' | ']' | ')' | '>' => {
                                    if depth == 0 {
                                        break;
                                    }
                                    depth -= 1;
                                }
                                ';' if depth == 0 => break,
                                _ => {}
                            }
                            j += 1;
                        }
                        k = j;
                        continue;
                    }
                    k += word.len();
                    continue;
                }
                _ => {}
            }
            k += 1;
        }
        if !parents.is_empty() {
            extends.push((name.clone(), parents));
        }
        out.insert(
            name,
            Shape {
                keys,
                open: open_keys,
            },
        );
        rest = &body[end..];
    }
    for (name, parents) in extends {
        for p in parents {
            let inherited: Vec<(String, bool)> = out
                .get(&p)
                .map(|s| s.keys.clone().into_iter().collect())
                .unwrap_or_default();
            out.get_mut(&name).unwrap().keys.extend(inherited);
        }
    }
    out
}

/// What doesn't match `name`: undeclared keys and missing required ones.
fn diff(shapes: &BTreeMap<String, Shape>, name: &str, v: &Value, at: &str, out: &mut Vec<String>) {
    let shape = shapes
        .get(name)
        .unwrap_or_else(|| panic!("no interface {name} in api.d.ts"));
    let Some(o) = v.as_object() else {
        out.push(format!("{at}: not an object ({name}): {v}"));
        return;
    };
    let have: BTreeSet<&str> = o
        .keys()
        .map(String::as_str)
        .filter(|k| !k.starts_with("__"))
        .collect();
    if !shape.open {
        for k in &have {
            if !shape.keys.contains_key(*k) {
                out.push(format!(
                    "{at}: `{k}` is returned but {name} doesn't declare it"
                ));
            }
        }
    }
    for (k, optional) in &shape.keys {
        if !optional && !k.starts_with("__") && !have.contains(k.as_str()) {
            out.push(format!(
                "{at}: {name}.{k} is declared required but not returned"
            ));
        }
    }
}
fn each(shapes: &BTreeMap<String, Shape>, name: &str, v: &Value, at: &str, out: &mut Vec<String>) {
    for (i, x) in v
        .as_array()
        .unwrap_or_else(|| panic!("{at} is not a list: {v}"))
        .iter()
        .enumerate()
    {
        diff(shapes, name, x, &format!("{at}[{i}]"), out);
    }
}

struct Fixture {
    root: PathBuf,
    host: Arc<Mutex<Automation>>,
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

/// A rough take: a filler, a restart ("that that"), a gap holding sound and
/// an abandon cue, as the dialogue read gives them.
fn words() -> Vec<(&'static str, f64, f64)> {
    vec![
        ("So", 1.00, 1.20),
        ("today", 1.25, 1.60),
        ("we", 1.65, 1.80),
        ("talk.", 1.85, 2.30),
        ("It", 3.90, 4.05),
        ("is", 4.10, 4.25),
        ("um", 4.36, 4.70),
        ("really", 4.85, 5.30),
        ("simple", 6.50, 7.00),
        ("and", 7.80, 8.00),
        ("that", 8.05, 8.25),
        ("that", 8.30, 8.50),
        ("changes.", 8.55, 9.10),
    ]
}
struct Read;
impl pm_mcp::services::Speech for Read {
    fn transcribe(
        &self,
        _: &pm_mcp::services::FrozenProject,
        args: &Value,
    ) -> pm_mcp::Result<Value> {
        let tuples: Vec<Value> = words().iter().map(|(t, s, e)| json!([t, s, e])).collect();
        Ok(match args["perceive"].as_str() {
            // A join as the app reports it (agent_speech.rs adds where the
            // media meets it and which pieces; join_in_mix the rest).
            Some("joins") => {
                let listen = args["listen"] == true;
                let mut j = json!({"at": 1.5, "outLayer": "clip", "inLayer": "clip2", "outSource": 2.0, "inSource": 3.4,
                    "pause": 0.1, "airAfter": 0.05, "airBefore": 0.05, "outWords": "we talk.", "inWords": "It is",
                    "edgeInWord": {"out": null, "in": null}, "voiceIn": null, "doubled": null, "problems": [], "audio": null});
                if listen {
                    j["listen"] = json!({"verdict": "clean", "confidence": 0.9, "heard": "we talk it is", "expected": "we talk it is", "flags": [],
                        "words": {}, "nearCutMismatches": 0, "nearCutScore": null, "window": [0.5, 2.5]});
                }
                json!({"joins": [j], "listened": if listen { json!({"joins": 1, "verdicts": {"clean": 1}}) } else { Value::Null }})
            }
            Some("dialogue") => json!({
                "words": tuples,
                "room": {"roomDb": -60.0, "speechDb": -20.0, "soundDb": -32.0},
                "gaps": [{"afterWord": 3, "beforeWord": 4, "start": 2.3, "end": 3.9, "quiet": true, "says": "quiet", "sound": []}],
                "fillers": [{"start": 4.36, "end": 4.70, "by": "transcript", "text": "um", "word": 6, "confidence": 0.9, "pitchHz": null, "levelDb": -20.0}],
                "retakes": [{"kind": "repeat", "phrase": "that", "deliveries": [
                    {"fromWord": 10, "toWord": 10, "start": 8.05, "end": 8.30, "text": "that", "levelDb": -20.0},
                    {"fromWord": 11, "toWord": 11, "start": 8.30, "end": 8.50, "text": "that", "levelDb": -20.0}]}],
                "cues": [], "holes": [], "recoveredWords": 0,
            }),
            _ => {
                json!({"status":"done","language":"en","segments":[{"start":0.0,"end":12.0,"text":"talk","words":tuples}]})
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

fn fixture() -> (Fixture, String) {
    let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-shapes"));
    let mut host = Automation::new(root.clone(), root.join("exports")).unwrap();
    let id: String = host
        .create_project(&json!({"name":"Shapes","width":1080,"height":1920,"duration":11.5}))
        .unwrap()["projectId"]
        .as_str()
        .unwrap()
        .into();
    let r = host.revision(&id).unwrap();
    host.apply_commands(
        &id,
        vec![MediaCommand::AddAsset{asset_id:"a".into(),asset:pm_model::json::parse(r#"{"id":"a","name":"Talk","kind":"video","dur":60,"w":1080,"h":1920,"persisted":true,"sourcePath":"/synthetic/talk.mp4"}"#).unwrap()}.into()],
        "Shapes fixture",
        Origin::Mcp,
        r,
        1,
    )
    .unwrap();
    host.speech = Some(Arc::new(Read));
    let f = Fixture {
        root,
        host: Arc::new(Mutex::new(host)),
    };
    let mut s = McpSession::new(f.host.clone());
    ok(s.call("start_session", json!({"prompt":"Shapes"})));
    ok(s.call(
        "apply_commands",
        json!({"commands":[
        {"type":"add_layer","id":"clip","layerType":"video","name":"Talk","from":0,"duration":11.5,
         "content":{"asset":"a","trim":0.5,"speed":1,"embeddedAudio":true}}]}),
    ));
    ok(s.call("finish_session", json!({"commit":true})));
    (f, id)
}

#[test]
fn the_main_reads_return_what_api_d_ts_declares() {
    let shapes = shapes();
    let (f, _) = fixture();
    let mut s = McpSession::new(f.host.clone());
    ok(s.call("start_session", json!({"prompt":"Shapes"})));
    let out = ok(s.call(
        "run_script",
        json!({"script": "const a = pm.ids.media(\"a\");\n\
            const dialogue = await pm.media.dialogue(a, { compact: true });\n\
            const t = await pm.timeline.tighten(pm.ids.layer(\"clip\"), { deadAir: 0.5, cuts: [{ from: 6, to: 6, kind: \"filler\", reason: \"um\" }], punchIn: false });\n\
            const cuts = await pm.cuts.list();\n\
            const review = await pm.review({ frames: false, listen: true, compact: false, loudness: false });\n\
            const reels = await pm.reels.make(a, [{ start: 0.8, end: 9.4, name: \"One\", cuts: [{ from: 10, to: 10, kind: \"retake\", reason: \"that that\" }] }], { captions: false, loudness: false });\n\
            return { dialogue, t, cuts, review, reels } as unknown as Json;"}),
    ));
    assert_eq!(out["ok"], true, "{out}");
    let v = &out["value"];
    // The declarations were read (a parse that found nothing would pass).
    assert!(
        shapes["Join"].keys.contains_key("outSource")
            && shapes["Review"].keys.len() >= 8
            && shapes["RemovedRange"].keys.contains_key("left"),
        "api.d.ts wasn't parsed"
    );
    assert!(
        shapes["Join"].keys.len() >= 15
            && !shapes["Join"].keys["at"]
            && shapes["Join"].keys["tight"]
    );
    let mut bad = vec![];
    diff(
        &shapes,
        "DialogueCompact",
        &v["dialogue"],
        "dialogue",
        &mut bad,
    );
    diff(&shapes, "TightenResult", &v["t"], "tighten", &mut bad);
    each(
        &shapes,
        "RemovedRange",
        &v["t"]["ranges"],
        "tighten.ranges",
        &mut bad,
    );
    each(
        &shapes,
        "NeedsReview",
        &v["t"]["review"],
        "tighten.review",
        &mut bad,
    );
    each(&shapes, "Cut", &v["cuts"], "cuts", &mut bad);
    diff(&shapes, "Review", &v["review"], "review", &mut bad);
    each(
        &shapes,
        "Finding",
        &v["review"]["findings"],
        "review.findings",
        &mut bad,
    );
    each(
        &shapes,
        "Join",
        &v["review"]["joins"],
        "review.joins",
        &mut bad,
    );
    for (i, j) in v["review"]["joins"].as_array().unwrap().iter().enumerate() {
        if j["listen"].is_object() {
            diff(
                &shapes,
                "JoinListen",
                &j["listen"],
                &format!("review.joins[{i}].listen"),
                &mut bad,
            );
        }
    }
    each(&shapes, "Reel", &v["reels"], "reels", &mut bad);
    for (i, r) in v["reels"].as_array().unwrap().iter().enumerate() {
        if r["cut"].is_object() {
            diff(
                &shapes,
                "TightenResult",
                &r["cut"],
                &format!("reels[{i}].cut"),
                &mut bad,
            );
            each(
                &shapes,
                "RemovedRange",
                &r["cut"]["ranges"],
                &format!("reels[{i}].cut.ranges"),
                &mut bad,
            );
        }
    }
    assert!(!v["cuts"].as_array().unwrap().is_empty(), "{v}");
    assert!(!v["review"]["joins"].as_array().unwrap().is_empty(), "{v}");
    assert!(
        bad.is_empty(),
        "the runtime and api.d.ts differ:\n{}",
        bad.join("\n")
    );
}

/// The join keys the app sets on its own (agent_speech.rs) and the ones the
/// join audit writes (perception.rs) are all declared on Join.
#[test]
fn every_join_key_the_app_writes_is_declared() {
    let shapes = shapes();
    let join = &shapes["Join"];
    let speech = include_str!("../../app/src/agent_speech.rs");
    let mut written: BTreeSet<String> = BTreeSet::new();
    for (at, _) in speech.match_indices("join[\"") {
        let rest = &speech[at + 6..];
        if let Some(end) = rest.find('"') {
            written.insert(rest[..end].to_owned());
        }
    }
    let perception = include_str!("../../transcribe/src/perception.rs");
    let body = perception
        .split("\"pause\": r2(after + before)")
        .nth(1)
        .expect("join_in_mix's json! moved");
    let block = &body[..body.find("})\n}").expect("join_in_mix's json! ends")];
    written.insert("pause".into());
    // Keys at the json!'s own level (not inside edgeInWord's object).
    let mut depth = 0i32;
    let chars: Vec<char> = block.chars().collect();
    let mut k = 0;
    while k < chars.len() {
        match chars[k] {
            '{' | '[' | '(' => depth += 1,
            '}' | ']' | ')' => depth -= 1,
            '"' => {
                let end = chars[k + 1..]
                    .iter()
                    .position(|c| *c == '"')
                    .map_or(chars.len(), |e| k + 1 + e);
                let key: String = chars[k + 1..end].iter().collect();
                if depth == 0
                    && chars.get(end + 1) == Some(&':')
                    && key.chars().all(|c| c.is_ascii_alphanumeric())
                {
                    written.insert(key);
                }
                k = end;
            }
            _ => {}
        }
        k += 1;
    }
    let missing: Vec<&String> = written
        .iter()
        .filter(|k| !join.keys.contains_key(k.as_str()))
        .collect();
    assert!(
        written.contains("outSource") && written.contains("airAfter"),
        "{written:?}"
    );
    assert!(missing.is_empty(), "Join doesn't declare {missing:?}");
}
