//! pm.audio.effects through run_script: a chain on a clip and on the master
//! bus, values read back, keyed, bypassed, moved and removed; presets and
//! voice enhance; picture effects stay apart.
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
    fn new() -> Self {
        let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-audio-fx"));
        let mut host = Automation::new(root.clone(), root.join("exports")).unwrap();
        let id: String = host
            .create_project(&json!({"name":"Synthetic audio","duration":10}))
            .unwrap()["projectId"]
            .as_str()
            .unwrap()
            .into();
        let asset = pm_model::json::parse(
            r#"{"id":"a","name":"Synthetic talk","kind":"video","dur":10,"w":640,"h":360,"persisted":true,"sourcePath":"/synthetic/talk.mp4"}"#,
        )
        .unwrap();
        let r = host.revision(&id).unwrap();
        host.apply_commands(
            &id,
            vec![
                MediaCommand::AddAsset {
                    asset_id: "a".into(),
                    asset,
                }
                .into(),
            ],
            "Synthetic fixture",
            Origin::Mcp,
            r,
            1,
        )
        .unwrap();
        Self {
            root,
            host: Arc::new(Mutex::new(host)),
            id,
        }
    }
    fn session(&self) -> McpSession {
        let mut s = McpSession::new(self.host.clone());
        ok(s.call("start_session", json!({"prompt":"Synthetic audio"})));
        s
    }
    fn read(&self) -> Value {
        self.host.lock().unwrap().read_document(&self.id).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn ok(v: Value) -> Value {
    assert_ne!(v["isError"], true, "{v}");
    v
}

fn script(s: &mut McpSession, body: &str) -> Value {
    let reply = ok(s.call("run_script", json!({ "script": body })));
    let out: Value = reply["content"][0]["text"]
        .as_str()
        .map(|t| serde_json::from_str(t).unwrap())
        .unwrap_or(reply);
    assert_eq!(out["ok"], true, "{out}");
    out["value"].clone()
}

#[test]
fn audio_effect_chains_are_edited_and_read_back_through_scripts() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call(
        "apply_commands",
        json!({"commands":[
            {"type":"add_layer","id":"talk","layerType":"video","name":"Talk","from":0,"duration":10,
             "content":{"asset":"a","trim":0,"speed":1,"embeddedAudio":true}},
            {"type":"add_layer","id":"music","layerType":"audio","name":"Music","from":0,"duration":10,
             "content":{"asset":"a","trim":0}}]}),
    ));
    let v = script(
        &mut s,
        r#"
        const talk = pm.ids.layer("talk"), music = pm.ids.layer("music");
        const eq = await pm.audio.effects.add(talk, "audio.eq", { hpOn: true, hpFreq: 90, b3On: true, b3Gain: 3 });
        const comp = await pm.audio.effects.add(talk, "audio.compressor", { threshold: -20, ratio: 3 });
        await pm.audio.effects.set(comp, { makeup: 2 });
        await pm.audio.effects.set(eq, { b3Gain: 0 }, { time: 0 });
        await pm.audio.effects.set(eq, { b3Gain: 6 }, { time: 4 });
        await pm.audio.effects.move(comp, 0);
        const duck = await pm.audio.effects.add(music, "audio.compressor", { sidechain: talk, ratio: 6 });
        const lim = await pm.audio.effects.add("master", "audio.limiter", { ceiling: -2 });
        await pm.audio.effects.set(lim, { release: 120 });
        await pm.audio.effects.enable(comp, false);
        let refused = null;
        try { await pm.audio.effects.add(talk, "audio.nope" as any); } catch (e) { refused = String((e as Error).message ?? e); }
        return {
          on: (await pm.audio.effects.on(talk)).map((e) => [e.effect, e.enabled]),
          eq: await pm.audio.effects.get(eq),
          comp: (await pm.audio.effects.get(comp)).params,
          duck: (await pm.audio.effects.get(duck)).params.sidechain,
          master: await pm.audio.effects.get(lim),
          picture: (await pm.effects.on(talk)).length,
          list: pm.audio.effects.list().map((e) => e.id),
          refused,
        };
        "#,
    );
    assert_eq!(
        v["on"],
        json!([["audio.compressor", false], ["audio.eq", true]]),
        "{v}"
    );
    assert_eq!(v["eq"]["params"]["hpFreq"], 90.0, "{v}");
    assert_eq!(v["eq"]["params"]["hpOn"], true, "{v}");
    assert_eq!(v["eq"]["keyed"]["b3Gain"].as_array().map(Vec::len), Some(2), "{v}");
    assert_eq!(v["comp"]["makeup"], 2.0, "{v}");
    assert_eq!(v["duck"], "talk", "{v}");
    assert_eq!(v["master"]["params"]["ceiling"], -2.0, "{v}");
    assert_eq!(v["master"]["params"]["release"], 120.0, "{v}");
    assert_eq!(v["picture"], 0, "{v}");
    assert!(v["list"].as_array().unwrap().contains(&json!("audio.voice")), "{v}");
    assert!(v["refused"].as_str().unwrap().contains("audio.eq"), "{v}");
    ok(s.call("finish_session", json!({"commit":true})));

    let doc = f.read();
    let layer = |id: &str| {
        doc["layers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == id)
            .cloned()
            .unwrap()
    };
    let talk = layer("talk");
    assert_eq!(talk["audioFx"].as_array().map(Vec::len), Some(2), "{talk}");
    assert!(talk["fx"].as_array().is_none_or(Vec::is_empty), "{talk}");
    assert_eq!(layer("music")["audioFx"][0]["inputs"]["sidechain"]["layerId"], "talk");
    assert_eq!(doc["audioFx"][0]["type"], "audio.limiter", "{}", doc["audioFx"]);

    // Presets replace a chain; enhance puts Voice first or updates it.
    let mut s = f.session();
    let v = script(
        &mut s,
        r#"
        const talk = pm.ids.layer("talk"), music = pm.ids.layer("music");
        const ids = pm.audio.presets.list().map((p) => p.id);
        await pm.audio.presets.apply(talk, "podcast-voice");
        const podcast = (await pm.audio.effects.on(talk)).map((e) => e.effect);
        await pm.audio.presets.apply(music, "music-bed", { duckUnder: talk });
        const bed = (await pm.audio.effects.on(music)).find((e) => e.effect === "audio.compressor");
        await pm.audio.enhance(talk, { amount: 40 });
        const voice = (await pm.audio.effects.on(talk)).filter((e) => e.effect === "audio.voice");
        await pm.audio.presets.apply("master", "voice-cleanup");
        const master = (await pm.audio.effects.on("master")).map((e) => e.effect);
        let bad = null;
        try { await pm.audio.enhance(talk, { amount: 140 }); } catch (e) { bad = String((e as Error).message ?? e); }
        return { ids, podcast, bedKey: (await pm.audio.effects.get(bed!)).params.sidechain,
          voice: voice.length, amount: (await pm.audio.effects.get(voice[0])).params.amount, master, bad };
        "#,
    );
    for id in ["voice-cleanup", "podcast-voice", "interview", "room-match", "music-bed"] {
        assert!(v["ids"].as_array().unwrap().contains(&json!(id)), "{v}");
    }
    assert_eq!(v["podcast"][0], "audio.voice", "{v}");
    assert_eq!(v["podcast"].as_array().map(Vec::len), Some(5), "{v}");
    assert_eq!(v["bedKey"], "talk", "{v}");
    assert_eq!(v["voice"], 1, "{v}");
    assert_eq!(v["amount"], 40.0, "{v}");
    assert!(!v["master"].as_array().unwrap().contains(&json!("audio.voice")), "{v}");
    assert!(v["bad"].as_str().unwrap().contains("0–100"), "{v}");
    ok(s.call("finish_session", json!({"commit":true})));
}
