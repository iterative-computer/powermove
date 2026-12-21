use pm_kernel::{
    Call, Caller, KernelActor, KernelConfig, OpenSource, PropertyCommand, Request, WriteBody,
    commands::properties::{KeyMode, SetProperty},
};
use pm_panel_timeline::{RowId, TimelineModel, v4};

#[test]
fn smart_group_starts_compact_and_can_reveal_members() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let project = pm_model::json::parse(r#"{"id":"p","name":"Test","dur":5,"layers":[
        {"id":"g","type":"group","name":"Cursor","collapsed":true,"smartControls":[{"layer":"a","path":"opacity","label":"Fade"}],"from":0,"dur":5},
        {"id":"a","type":"shape","name":"Arrow","p":{"opacity":{"v":100,"kf":[]}},"from":0,"dur":5,"group":"g"},
        {"id":"b","type":"shape","name":"Ring","from":1,"dur":3,"group":"g"}
    ]}"#).unwrap();
    kernel
        .open("test", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    let mut model = TimelineModel::default();
    model.sync(&kernel.published("test").unwrap());
    assert_eq!(model.rows().len(), 1);
    assert!(model.index.layer("g").unwrap().smart_group);
    let projected = v4::project_window(&model, 0, 10).unwrap();
    assert_eq!(projected["window"]["rows"][0]["smartGroup"], true);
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
    model.toggle_disclosure("g").unwrap();
    assert!(model.row_position(&RowId::Layer("a".into())).is_some());
    assert!(model.row_position(&RowId::Layer("b".into())).is_some());
}
