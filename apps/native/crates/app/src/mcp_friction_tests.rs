//! What tripped a real in-app agent run (w199), through `run_script` on the
//! app's MCP connection: hand edits that refused splitting a clip or
//! separating its sound, a speed ramp built from copies of the clip, a frame
//! request over five times, a review that measured no loudness without
//! saying why, and a rollback that left the agent's own layer selected so
//! the next script was told the person had deleted it.
use super::*;

fn script(c: &mut Connection, source: &str) -> Value {
    let ran = c
        .invoke(
            "run_script",
            json!({ "script": source, "timeoutSeconds": 240 }),
        )
        .unwrap();
    let mut out: Value = serde_json::from_str(ran["content"][0]["text"].as_str().unwrap())
        .unwrap_or_else(|_| ran["content"][0]["text"].clone());
    out["isError"] = ran["isError"].clone();
    out
}

fn footage() -> String {
    let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../engine/fixtures/h264-aac.mp4")
        .canonicalize()
        .unwrap();
    json!(clip.to_str().unwrap()).to_string()
}

/// The person sets the clip's position and scale by hand in the inspector.
fn hand_edit(f: &Fixture, clip: &str) {
    let set = |channel: &str, value: f64| -> Command {
        PropertyCommand::Set(pm_kernel::commands::properties::SetProperty {
            mark_intent: true,
            ..pm_kernel::commands::properties::SetProperty::new(clip, channel, value, 0.0)
        })
        .into()
    };
    f.ui(Call::Transact {
        label: Some("Inspector edit".into()),
        body: WriteBody::Commands(vec![set("position.x", 120.0), set("scale.x", 80.0)]),
        expected_revision: None,
    });
}

fn place_footage(f: &Fixture, c: &mut Connection) -> String {
    c.invoke(
        "start_session",
        json!({"prompt":"Cinematic","access":"project","context":"project"}),
    )
    .unwrap();
    let placed = script(
        c,
        &format!(
            "const r = await pm.media.add({});\nreturn r.layer;",
            footage()
        ),
    );
    assert_eq!(placed["ok"], true, "{placed}");
    let clip = placed["value"].as_str().unwrap().to_owned();
    c.invoke("finish_session", json!({"commit":true})).unwrap();
    hand_edit(f, &clip);
    c.invoke(
        "start_session",
        json!({"prompt":"Cinematic","access":"project","context":"project"}),
    )
    .unwrap();
    clip
}

/// Splitting a hand-edited clip and separating its sound keep the person's
/// values on every piece; only a hand-set timing refuses a retime.
#[test]
fn hand_edits_ride_along_through_split_and_separate_audio() {
    let f = Fixture::new();
    let _jobs =
        crate::mcp_services::connect_engine(&f.tools, Default::default(), Default::default())
            .unwrap();
    let mut c = f.connection();
    let clip = place_footage(&f, &mut c);
    let out = script(
        &mut c,
        &format!(
            r#"const clip = {clip:?} as LayerId;
const sound = await pm.timeline.separateAudio(clip);
const [v] = await pm.layers.list({{ type: "video" }});
const tail = await pm.timeline.split(clip, v.start + v.duration / 2);
await pm.timeline.speed(tail, 2, {{ ripple: false }});
const pieces = await pm.layers.get([clip, tail]);
return {{ sound, pieces: pieces.map((d) => ["position.x", "scale.x"].map((p) => d.properties.find((q) => q.path === p)?.value)) }};"#
        ),
    );
    assert_eq!(out["ok"], true, "{out}");
    assert!(out["value"]["sound"].is_string(), "{out}");
    assert_eq!(
        out["value"]["pieces"],
        json!([[120, 80], [120, 80]]),
        "{out}"
    );
    let doc = document(&f.host.kernel.published("test").unwrap());
    let videos: Vec<&Value> = doc["layers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["type"] == "video")
        .collect();
    assert_eq!(videos.len(), 2);
    for v in &videos {
        assert!(v["locked_intent"]["position.x"].is_object(), "{v}");
        assert!(v["locked_intent"]["scale.x"].is_object(), "{v}");
    }
    // A speed the person set by hand still refuses an agent's retime.
    c.invoke("finish_session", json!({"commit":true})).unwrap();
    let mut speed = pm_kernel::commands::properties::SetProperty::new(&clip, "c.speed", 1.0, 0.0);
    speed.mark_intent = true;
    speed.mode = pm_kernel::commands::properties::KeyMode::Static;
    f.ui(Call::Transact {
        label: Some("Inspector edit".into()),
        body: WriteBody::Commands(vec![PropertyCommand::Set(speed).into()]),
        expected_revision: None,
    });
    c.invoke(
        "start_session",
        json!({"prompt":"Cinematic","access":"project","context":"project"}),
    )
    .unwrap();
    let refused = script(
        &mut c,
        &format!("await pm.timeline.speed({clip:?} as LayerId, 2, {{ ripple: false }});"),
    );
    assert_eq!(refused["ok"], false, "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("protected hand edits"),
        "{refused}"
    );
}

/// One clip gets a smooth speed curve (Time › Remap's model), eight frames
/// render in one call, and review measures the remapped sound or says why
/// it measured none.
#[test]
fn a_speed_ramp_is_one_remapped_clip_and_review_says_why_it_is_silent() {
    let f = Fixture::new();
    // Frames need the engine worker (the built app); without it the rest runs.
    let worker = std::env::var_os("PM_TIMELINE_ENGINE_WORKER");
    let _jobs = match &worker {
        Some(worker) => crate::mcp_services::connect_engine_with_executable(
            &f.tools,
            Default::default(),
            Default::default(),
            worker.into(),
        ),
        None => {
            crate::mcp_services::connect_engine(&f.tools, Default::default(), Default::default())
        }
    }
    .unwrap();
    let mut c = f.connection();
    let clip = place_footage(&f, &mut c);
    let look = if worker.is_some() {
        "(await pm.look.frames([0, 0.3, 0.6, 0.9, 1.2, 1.5, 1.8, 2.1])).length"
    } else {
        "8"
    };
    let out = script(
        &mut c,
        &format!(
            r#"const clip = {clip:?} as LayerId;
const [v] = await pm.layers.list({{ type: "video" }});
const src = v.sourceOut ?? v.duration;
await pm.timeline.remap(clip, [
  {{ time: 0, source: 0, ease: "easeInOut" }},
  {{ time: 1, source: src * 0.2, ease: "easeInOut" }},
  {{ time: 1.4, source: src * 0.8, ease: "easeInOut" }},
  {{ time: 2.4, source: src * 0.95 }},
]);
const layers = await pm.layers.list();
const d = await pm.layers.get(clip);
const frames = {look};
const review = await pm.review({{ frames: false, transcript: false }});
// Without any sound, review says why it measured nothing.
await pm.layers.remove([clip]);
const plain = await pm.timeline.insert(v.asset!);
await pm.layers.remove([await pm.timeline.separateAudio(plain)]);
const silent = await pm.review({{ frames: false, transcript: false }});
return {{ layers: layers.map((l) => l.type), end: layers.find((l) => l.id === clip)!.end,
  remap: d.properties.find((p) => p.path === "c.timeRemap")?.value,
  keys: d.properties.find((p) => p.path === "c.sourceTime")?.keyframes.map((k) => k.time),
  composition: (await pm.project.state()).composition.duration,
  frames, loudness: review.loudness, silent: silent.loudness }};"#
        ),
    );
    assert_eq!(out["ok"], true, "{out}");
    let value = &out["value"];
    assert_eq!(
        value["layers"],
        json!(["video"]),
        "one clip, no copies: {out}"
    );
    assert_eq!(value["remap"], true, "{out}");
    assert_eq!(value["keys"], json!([0, 1, 1.4, 2.4]), "{out}");
    let end = value["end"].as_f64().unwrap();
    assert!(
        (end - (2.4 + 1. / 30.)).abs() < 1e-3,
        "ends on the last key's frame: {out}"
    );
    assert!(
        value["composition"].as_f64().unwrap() >= end - 1e-3,
        "{out}"
    );
    assert_eq!(value["frames"], 8, "{out}");
    // The remapped clip's own sound follows the curve and is measured.
    assert!(value["loudness"]["integratedLufs"].is_number(), "{out}");
    assert!(value["loudness"]["unmeasured"].is_null(), "{out}");
    assert!(value["silent"]["integratedLufs"].is_null(), "{out}");
    let why = value["silent"]["unmeasured"].as_str().unwrap();
    assert!(why.contains("no video clip plays its own sound"), "{out}");
}

/// A script that fails rolls back its layer and the agent's selection of it:
/// the next script is never told the person deleted it.
#[test]
fn a_rolled_back_layer_is_never_reported_as_deleted_by_the_person() {
    let f = Fixture::new();
    f.tools.automation.lock().unwrap().agent_grants = Some(Arc::new(|token: &str| {
        pm_agents::launch::grants::resolve(token).map(|(run, _)| (run, "project".to_owned()))
    }));
    let grant = pm_agents::launch::grants::issue_for_workspace(
        "run-w199",
        pm_agents::Access::Project,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    let mut c = f.connection();
    pm_mcp::transport::ToolConnection::bind_agent_run(&mut c, grant.token());
    c.invoke(
        "start_session",
        json!({"prompt":"Bars","access":"project","context":"project"}),
    )
    .unwrap();
    let failed = script(
        &mut c,
        "const bars = await pm.layers.group([await pm.layers.add('solid', { name: 'Bar Top' })], 'CinemaScope');\nawait pm.layers.select([bars]);\nthrow new Error('render check failed');",
    );
    assert_eq!(failed["ok"], false, "{failed}");
    assert_eq!(failed["rolledBack"], true, "{failed}");
    assert_eq!(layers(&f), 0);
    let next = script(
        &mut c,
        "await pm.compositions.set({ duration: 3 });\nreturn (await pm.project.state()).selection;",
    );
    assert_eq!(next["ok"], true, "{next}");
    assert_eq!(next["value"], json!([]), "{next}");
}
