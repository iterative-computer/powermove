use pm_kernel::{
    Call, Caller, KernelActor, KernelConfig, OpenSource, PropertyCommand, Request, SelectionCall,
    WriteBody,
    commands::properties::{KeyMode, SetProperty},
};
use pm_panel_timeline::{PropertyFacts, RowId, TimelineModel, v4};

#[test]
fn smart_group_starts_compact_and_can_reveal_members() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let project = pm_model::json::parse(r#"{"id":"p","name":"Test","dur":5,"layers":[
        {"id":"g","type":"group","name":"Cursor","collapsed":true,
         "p":{"position.y":{"v":5,"kf":[{"i":"move","t":0,"v":5}]}},
         "smartControls":[{"layer":"a","path":"opacity","label":"Fade"},{"layer":"b","path":"c.text","label":"Heading"}],"from":0,"dur":5},
        {"id":"a","type":"shape","name":"Arrow","p":{"opacity":{"v":100,"kf":[]}},"from":0,"dur":5,"group":"g"},
        {"id":"b","type":"text","name":"Label","d":{"text":"Read me"},"from":1,"dur":3,"group":"g"}
    ]}"#).unwrap();
    kernel
        .open("test", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    kernel
        .call(
            "test",
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec!["g".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let mut model = TimelineModel::default();
    model.sync(&kernel.published("test").unwrap());
    assert_eq!(model.rows().len(), 1);
    assert!(model.index.layer("g").unwrap().smart_group);
    let projected = v4::project_window(&model, 0, 10).unwrap();
    assert_eq!(projected["window"]["rows"][0]["smartGroup"], true);
    model.graph_shown = vec![("g".into(), "position.y".into())];
    assert!(
        model.graph_series().0.is_empty(),
        "static controls have no curve"
    );
    let mut edit = SetProperty::new("a", "opacity", 70., 1.);
    edit.mode = KeyMode::Keyframe;
    let request = Request::new(
        Caller::native(),
        Call::Transact {
            label: Some("Key Fade".into()),
            expected_revision: None,
            body: WriteBody::Commands(vec![PropertyCommand::Set(edit).into()]),
        },
    );
    kernel.call("test", request).wait().unwrap().unwrap();
    model.sync(&kernel.published("test").unwrap());
    assert_eq!(model.index.channel("a", "opacity").unwrap().keys.len(), 1);
    assert_eq!(
        model.rows().len(),
        1,
        "keying a child keeps the group closed"
    );
    model.graph_shown = vec![("g".into(), "position.y".into())];
    let fade = ("a".to_owned(), "opacity".to_owned());
    assert_eq!(model.graph_property(), Some(fade.clone()));
    assert_eq!(model.graph_series().0, [fade.clone()]);
    model.toggle_disclosure("g").unwrap();
    let projected = v4::project_window(&model, 0, 10).unwrap();
    let rows = projected["window"]["rows"].as_array().unwrap();
    assert_eq!(rows[1]["label"], "Controls");
    assert_eq!(rows[1]["sectionOpen"], true);
    assert_eq!(rows[2]["label"], "Fade");
    assert_eq!(rows[2]["layer"], "a");
    assert_eq!(rows[2]["path"], "opacity");
    assert_eq!(rows[3]["label"], "Heading");
    assert_eq!(rows[3]["channels"][0], "c.text");
    assert_eq!(rows[4]["label"], "Transform");
    assert_eq!(rows[4]["transformOpen"], false);
    assert!(!rows.iter().any(|r| r["path"] == "position.y"));
    assert_eq!(
        model.property_targets("a", &["opacity".into()]).unwrap(),
        [fade]
    );
    model
        .property_diamond(&[("b".into(), "c.text".into())], 2.)
        .unwrap();
    model.toggle_disclosure("a").unwrap();
    let projected = v4::project_window(&model, 0, 10).unwrap();
    assert_eq!(
        projected["window"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["path"] == "opacity")
            .count(),
        1
    );
    assert!(model.row_position(&RowId::Layer("a".into())).is_some());
    assert!(model.row_position(&RowId::Layer("b".into())).is_some());
    model.toggle_disclosure("g").unwrap();
    model
        .reveal_property('u', false, 1000, &PropertyFacts::default())
        .unwrap();
    assert_eq!(model.rows().len(), 6, "its controls and its own keyed Position, each under a heading");
    model
        .reveal_property('p', false, 1500, &PropertyFacts::default())
        .unwrap();
    let projected = v4::project_window(&model, 0, 10).unwrap();
    assert!(projected["window"]["rows"].as_array().unwrap().iter()
        .any(|row| row["layer"] == "g" && row["path"] == "position.y"));
}
