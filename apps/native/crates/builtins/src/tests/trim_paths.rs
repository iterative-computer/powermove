//! Trim Paths on a pen path's stroke in Properties (PM-502): v1's Structured
//! section listed Start, End and Offset for each path; V2 showed no path
//! rows at all.
use super::*;

#[test]
fn a_pen_path_lists_its_trim_paths_in_properties() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let channel = |v: f64| format!(r#"{{"v":{v},"kf":[]}}"#);
    let project = format!(
        r##"{{"id":"synthetic","name":"Paths","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{{}},"comps":{{}},"layers":[{{"id":"a","type":"shape","name":"Path","from":0,"dur":10,"on":true,"lock":false,"p":{{"opacity":{o},"position.x":{x},"position.y":{y}}},"d":{{"paths":[{{"id":"p1","name":"Path 1","parent":null,"vertices":[],"p":{{"trimStart":{s},"trimEnd":{e},"trimOffset":{f},"strokeWidth":{w}}}}}]}},"fx":[]}}]}}"##,
        o = channel(100.),
        x = channel(320.),
        y = channel(180.),
        s = channel(10.),
        e = channel(90.),
        f = channel(0.),
        w = channel(2.),
    );
    // Opened from its file, as an older project is.
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("synthetic.pmv");
    std::fs::write(&path, format!(r#"{{"proj":{project},"v":1}}"#)).unwrap();
    let opened = pm_kernel::open_project(&path, Default::default()).unwrap();
    actor
        .handle()
        .open("synthetic", OpenSource::File(opened))
        .wait()
        .unwrap()
        .unwrap();
    select_layer(&actor.handle(), "a");
    let identity = pm_surface::host_api::Identity {
        realm: "inspector".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "inspector", false).unwrap();
    let snapshot = backend.inspector_snapshot().unwrap();
    // An older path's trim opens as the first of its Animators
    // (docs/native/vector-model.md, "Older projects").
    let section = snapshot["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "vector-animators")
        .unwrap_or_else(|| panic!("no Animators: {}", snapshot["sections"]))
        .clone();
    let animators = section["vectorAnimators"].as_array().unwrap();
    assert_eq!(animators.len(), 1, "{animators:?}");
    assert_eq!(animators[0]["name"], "Trim path");
    let rows = &animators[0]["rows"].as_array().unwrap()[..3];
    let shown: Vec<(String, f64, String)> = rows
        .iter()
        .map(|r| {
            let axis = &r["control"]["axes"][0];
            (
                r["label"].as_str().unwrap().to_owned(),
                axis["value"].as_f64().unwrap(),
                axis["unit"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("Start".into(), 10., "%".into()),
            ("End".into(), 90., "%".into()),
            ("Offset".into(), 0., "°".into()),
        ]
    );
    assert!(rows.iter().all(|r| r["animation"] == "static"), "keyable");
    actor.shutdown();
}
