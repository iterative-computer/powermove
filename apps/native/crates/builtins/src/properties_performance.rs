use super::*;
use pm_kernel::{KernelActor, KernelConfig, OpenSource, SelectionCall};
use std::time::Instant;

const PROJECT: &str = "heavy-inspector";

fn project() -> pm_model::Value {
    let mut layers = (0..1998)
        .map(|i| {
            let group = i < 200;
            json!({"id":format!("layer{i}"),"type":if group {"group"} else {"text"},
                "name":format!("Layer {i}"),"from":0,"dur":10,"on":true})
        })
        .collect::<Vec<_>>();
    layers[1997]["p"] = json!({"opacity":{"v":100,"kf":[
        {"id":"start","t":0,"v":100},{"id":"end","t":1,"v":0}
    ]}});
    let paths = (0..32)
        .map(|i| json!({"id":format!("path{i}"),"pts":vec![[123.45, 678.90]; 550]}))
        .collect::<Vec<_>>();
    assert!(json!(paths).to_string().len() >= 250_000);
    for (id, data) in [
        (
            "normal",
            json!({"shape":"rect","w":100,"h":100,"color":"#FFFFFF"}),
        ),
        ("heavy", json!({"paths":paths})),
    ] {
        layers.push(json!({"id":id,"type":"shape","name":id,"group":"layer0",
        "from":0,"dur":10,"on":true,"d":data,"p":{
            "position.x":{"v":100,"kf":[]},"position.y":{"v":100,"kf":[]},
            "scale.x":{"v":100,"kf":[]},"scale.y":{"v":100,"kf":[]},
            "anchor.x":{"v":0,"kf":[]},"anchor.y":{"v":0,"kf":[]},
            "rotation":{"v":0,"kf":[]},"opacity":{"v":100,"kf":[]}
        }}));
    }
    pm_model::json::parse(
        &json!({"id":PROJECT,"name":"Heavy Inspector","w":1920,"h":1080,
        "fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":layers})
        .to_string(),
    )
    .unwrap()
}

#[test]
fn heavy_comp_selection_snapshot() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    kernel
        .open(PROJECT, OpenSource::Untitled(project()))
        .wait()
        .unwrap()
        .unwrap();
    let mut model = Inspector::new(kernel.published(PROJECT).unwrap(), Default::default());
    let mut properties = Properties::default();
    let mut samples = [Vec::new(), Vec::new()];
    let walks = pm_kernel::model::layer_walks();
    for _ in 0..8 {
        for (i, id) in ["normal", "heavy"].into_iter().enumerate() {
            kernel
                .call(
                    PROJECT,
                    Request::new(
                        Caller::native(),
                        SelectionCall::Layers {
                            ids: vec![id.into()],
                            add: false,
                        },
                    ),
                )
                .wait()
                .unwrap()
                .unwrap();
            model.sync(kernel.published(PROJECT).unwrap());
            let started = Instant::now();
            let snapshot = properties.snapshot(&mut model, 0., false).unwrap();
            samples[i].push(started.elapsed().as_secs_f64() * 1_000.);
            assert_eq!(snapshot["target"]["first"]["id"], id);
            let layer_rows = snapshot["sections"]
                .as_array()
                .unwrap()
                .iter()
                .find(|section| section["id"] == "layer")
                .unwrap()["rows"]
                .as_array()
                .unwrap();
            let parent = layer_rows
                .iter()
                .find(|row| row["id"] == "layer.parent")
                .unwrap();
            assert_eq!(parent["control"]["rows"]["source"], "layer-parents");
            assert_eq!(parent["control"]["options"].as_array().unwrap().len(), 1);
        }
    }
    assert_eq!(pm_kernel::model::layer_walks(), walks);
    for (id, sample) in ["normal", "heavy"].into_iter().zip(samples) {
        let mean = sample.iter().sum::<f64>() / sample.len() as f64;
        let max = sample.into_iter().fold(0., f64::max);
        eprintln!("{id} selection: mean {mean:.3} ms, max {max:.3} ms");
        assert!(mean < 3., "{id} selection averaged {mean:.3} ms");
    }
}

/// A keyframed, expressed text layer edited in a drag gesture: the inspector
/// snapshot is rebuilt on every step, and `write` runs once per step too.
/// This measurement is the editing-speed baseline the snapshot/write work
/// below improves; it must stay correct before it may stay fast.
fn keyframed_edit_project() -> pm_model::Value {
    let keys = |id: &str, base: f64| {
        json!([
            {"id":format!("{id}a"),"t":0.,"v":base},
            {"id":format!("{id}b"),"t":5.,"v":base+40.}
        ])
    };
    let channel = |id: &str, base: f64| json!({"v":base,"kf":keys(id, base)});
    pm_model::json::parse(
        &json!({"id":"edit-inspector","name":"Edit Inspector","w":1920,"h":1080,
        "fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[
            {"id":"hero","type":"text","name":"Hero","from":0,"dur":10,"on":true,"lock":false,"fx":[],
                "d":{"text":"Hero","font":"Geist","size":65,"color":"#FFFFFF"},
                "masks":[],
                "p":{
                    "position.x":channel("px",960.),"position.y":channel("py",540.),
                    "scale.x":channel("sx",100.),"scale.y":channel("sy",100.),
                    "anchor.x":{"v":0.,"kf":[]},"anchor.y":{"v":0.,"kf":[]},
                    "rotation":channel("ro",0.),"opacity":{"v":100.,"kf":[]}
                }},
            {"id":"other","type":"shape","name":"Other","from":0,"dur":10,"on":true,"lock":false,"fx":[],
                "d":{"shape":"rect","w":100,"h":100,"color":"#FFFFFF"},
                "p":{"position.x":{"v":100,"kf":[]},"position.y":{"v":100,"kf":[]}}}
        ]})
        .to_string(),
    )
    .unwrap()
}

#[test]
fn keyframed_edit_snapshot_and_write_measurement() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    kernel
        .open(
            "edit-inspector",
            OpenSource::Untitled(keyframed_edit_project()),
        )
        .wait()
        .unwrap()
        .unwrap();
    kernel
        .call(
            "edit-inspector",
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec!["hero".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let mut model = Inspector::new(kernel.published("edit-inspector").unwrap(), Default::default());
    let mut properties = Properties::default();
    // Isolate the per-call cost the snapshot pays for every channel:
    // a keyframed channel evaluates through the mirror, a static one reads
    // locally. The difference is the roundtrip the editing path cannot avoid
    // per animated axis.
    for (name, path) in [("keyframed", "position.x"), ("static", "anchor.x")] {
        let binding = Binding::Property(PropertyId::new("hero", path));
        let mut times = Vec::new();
        for _ in 0..60 {
            let t = Instant::now();
            let state = model.binding_state(&binding, 1.2).unwrap();
            std::hint::black_box(&state);
            times.push(t.elapsed().as_secs_f64() * 1e3);
        }
        times.sort_by(f64::total_cmp);
        eprintln!("binding_state {name}: median {:.3} ms, min {:.3} ms", times[times.len() / 2], times[0]);
    }
    let first = properties.snapshot(&mut model, 1.2, false).unwrap();
    // The exact value set the snapshot must keep producing, digit for digit.
    let reference = serde_json::to_string(&first).unwrap();
    let mut snap_samples = Vec::new();
    let mut write_samples = Vec::new();
    let mut write_checksum = 0usize;
    for step in 0..40 {
        let started = Instant::now();
        let snapshot = properties.snapshot(&mut model, 1.2, false).unwrap();
        snap_samples.push(started.elapsed().as_secs_f64() * 1_000.);
        assert_eq!(
            serde_json::to_string(&snapshot).unwrap(),
            reference,
            "an unchanged document must snapshot identically"
        );
        let handle = properties
            .handles
            .get("position.x")
            .expect("position row lease")
            .clone();
        let started = Instant::now();
        let request = properties
            .write(
                &mut model,
                Caller::native(),
                &handle,
                pm_model::Value::Number(960. + f64::from(step)),
                1.2,
            )
            .unwrap();
        write_samples.push(started.elapsed().as_secs_f64() * 1_000.);
        write_checksum += format!("{request:?}").len();
    }
    assert!(write_checksum > 0);
    // PM_PROPS_SPIN=8 spins the snapshot loop for eight seconds so `sample`
    // can attribute the cost inside a real editing rebuild.
    if let Ok(seconds) = std::env::var("PM_PROPS_SPIN") {
        let seconds = seconds.parse::<f64>().unwrap_or(5.);
        let deadline = Instant::now() + std::time::Duration::from_secs_f64(seconds);
        let mut spins = 0u64;
        while Instant::now() < deadline {
            std::hint::black_box(properties.snapshot(&mut model, 1.2, false).unwrap());
            spins += 1;
        }
        eprintln!("spun {spins} snapshots in {seconds}s");
    }
    snap_samples.sort_by(f64::total_cmp);
    write_samples.sort_by(f64::total_cmp);
    let median = |samples: &[f64]| samples[samples.len() / 2];
    let mean = |samples: &[f64]| samples.iter().sum::<f64>() / samples.len() as f64;
    eprintln!(
        "keyframed edit snapshot: median {:.3} ms, mean {:.3} ms, max {:.3} ms",
        median(&snap_samples),
        mean(&snap_samples),
        snap_samples.last().unwrap()
    );
    eprintln!(
        "keyframed write plan: median {:.3} ms, mean {:.3} ms, max {:.3} ms",
        median(&write_samples),
        mean(&write_samples),
        write_samples.last().unwrap()
    );
    // Interleaved A/B of the conversion the snapshot rebuilds with: the two
    // implementations alternate inside one process, so machine state and a
    // warm mirror weigh on both equally.
    use std::sync::atomic::Ordering;
    let mut samples = [Vec::new(), Vec::new()];
    for round in 0..240 {
        let old = round % 2 == 0;
        super::WIRE_ROUNDTRIP.store(old, Ordering::Relaxed);
        let started = Instant::now();
        std::hint::black_box(properties.snapshot(&mut model, 1.2, false).unwrap());
        samples[usize::from(old)].push(started.elapsed().as_secs_f64() * 1e3);
    }
    super::WIRE_ROUNDTRIP.store(false, Ordering::Relaxed);
    for (sample, name) in samples.iter().zip(["roundtrip wire", "direct wire"]) {
        let mut sorted = sample.clone();
        sorted.sort_by(f64::total_cmp);
        eprintln!(
            "snapshot with {name}: median {:.3} ms, mean {:.3} ms ({} samples)",
            sorted[sorted.len() / 2],
            sorted.iter().sum::<f64>() / sorted.len() as f64,
            sorted.len()
        );
    }
    actor.shutdown();
}

#[test]
fn heavy_comp_scrub_skips_static_panels() {
    use crate::{Builtins, tests::finish};

    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    kernel
        .open(PROJECT, OpenSource::Untitled(project()))
        .wait()
        .unwrap()
        .unwrap();
    let select = |id: &str| {
        kernel
            .call(
                PROJECT,
                Request::new(
                    Caller::native(),
                    SelectionCall::Layers {
                        ids: vec![id.into()],
                        add: false,
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
    };
    select("normal");
    let mut panels = Builtins::new(kernel.clone(), PROJECT, || {}).unwrap();
    let facts = |time: f64| json!({"time":time,"playing":false,"timelineShown":true});
    panels.update_facts(facts(0.));
    for panel in [
        "inspector",
        "layer-effects",
        "assets",
        "fxbrowser",
        "easing",
        "viewer",
    ] {
        finish(panels.mount(panel).unwrap());
    }
    for (_, ticket) in panels.publish() {
        finish(ticket.unwrap());
    }

    select("heavy");
    let tickets = panels.publish();
    assert!(tickets.iter().any(|(id, _)| id == "inspector"));
    assert!(
        !tickets
            .iter()
            .any(|(id, _)| matches!(id.as_str(), "assets" | "easing"))
    );
    for (_, ticket) in tickets {
        finish(ticket.unwrap());
    }

    for tick in 1..=20 {
        panels.update_facts(facts(f64::from(tick) / 30.));
        let (tickets, waited) = panels.publish_live(|_| true);
        let ids: Vec<_> = tickets.iter().map(|(id, _)| id.as_str()).collect();
        assert!(ids.is_empty(), "static panels queued during scrub: {ids:?}");
        assert!(!waited);
    }
    select("layer1997");
    for (_, ticket) in panels.publish() {
        finish(ticket.unwrap());
    }
    panels.update_facts(facts(0.9));
    let (tickets, _) = panels.publish_live(|_| true);
    assert_eq!(
        tickets
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>(),
        ["inspector"]
    );
    for (_, ticket) in tickets {
        finish(ticket.unwrap());
    }
    assert!(panels.take_errors().is_empty());
    panels.close();
    actor.shutdown();
}

/// `wire` must be the same conversion as the canonical-string roundtrip it
/// replaces, byte for byte — including the u64/i64/f64 classification a
/// number's JavaScript text implies and the UTF-16 ordering of object keys.
#[test]
fn wire_matches_the_string_roundtrip_exactly() {
    let numbers = [
        0.0,
        -0.0,
        5.0,
        -5.0,
        100.0,
        0.5,
        -0.5,
        0.1,
        1.0 / 3.0,
        1e-6,
        1e-7,
        -1e-7,
        1e15,
        1e20,
        1e21,
        -1e21,
        1e22,
        5e-324,
        1.7976931348623157e308,
        9007199254740992.0,
        18446744073709549568.0,
        18446744073709551616.0,
        1.8446744073709552e19,
        9223372036854775808.0,
        -9223372036854775808.0,
        -9223372036854777856.0,
        -1e20,
        123456789.123,
        960.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut corpus: Vec<pm_model::Value> = numbers
        .iter()
        .map(|n| pm_model::Value::Number(*n))
        .collect();
    corpus.push(pm_model::Value::Null);
    corpus.push(pm_model::Value::Bool(true));
    corpus.push(pm_model::Value::Bool(false));
    for text in ["", "abc", "héllo→🎉", "#FFFFFF", "value + wiggle(2, 20)"] {
        corpus.push(pm_model::Value::String(text.into()));
    }
    // Keys whose UTF-16 order differs from WTF-8 byte order: a BMP key after
    // a non-BMP key by bytes, before it by UTF-16.
    let mut object = pm_model::Map::new();
    object.insert("\u{FFFF}", pm_model::Value::Number(1.0));
    object.insert("\u{10000}", pm_model::Value::Number(2.0));
    object.insert("z", pm_model::Value::Number(3.0));
    object.insert("a", pm_model::Value::Number(4.0));
    corpus.push(pm_model::Value::Object(object));
    // A channel as the inspector reads one: keyframes, easing, expression.
    let channel = pm_model::json::parse(
        r#"{"v":960,"kf":[{"id":"a","t":0,"v":960,"outEase":[0.33,0,0.67,1]},{"id":"b","t":1.5,"v":1000.5,"inEase":[0.33,0,0.67,1]}],"expr":"value + wiggle(2, 20)","hidden":false,"tags":["x","y"],"nested":{"deep":{"n":0.30000000000000004}}}"#,
    )
    .unwrap();
    corpus.push(channel.clone());
    corpus.push(pm_model::Value::Array(vec![
        pm_model::Value::Number(1.0),
        pm_model::Value::Number(0.5),
        channel.clone(),
    ]));
    for value in &corpus {
        let expected = serde_json::to_string(&crate::data::wire(value)).unwrap();
        let actual = serde_json::to_string(&wire(value)).unwrap();
        assert_eq!(actual, expected, "wire diverged for {value:?}");
    }
    // The conversion cost itself, per snapshot's worth of channel values.
    for (name, convert) in [
        ("roundtrip", crate::data::wire as fn(&pm_model::Value) -> Value),
        ("direct", wire as fn(&pm_model::Value) -> Value),
    ] {
        let started = Instant::now();
        let mut checksum = 0usize;
        for _ in 0..20_000 {
            checksum += convert(&channel).to_string().len();
        }
        let elapsed = started.elapsed().as_secs_f64() * 1e3;
        assert!(checksum > 0);
        eprintln!("wire {name}: {:.3} ms for 20000 channel conversions", elapsed);
    }
}
