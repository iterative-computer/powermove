//! Masks, effects, animators and properties selected by their rows, and Delete.
use pm_kernel::{Caller, HistoryCall, KernelActor, KernelConfig, OpenSource};
use pm_panel_timeline::{v4, *};
use serde_json::{Value, json};
use std::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

fn block_on<F: Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

const TITLE: &str = "title";

/// A text layer with two masks, two effects and an animator, everything open.
fn client(locked: bool) -> (KernelActor, TimelineClient) {
    let mask = |id: &str| json!({"id":id,"name":id,"shape":"rect","mode":"add","on":true,
        "p":{"x":{"v":1,"kf":[]},"feather":{"v":0,"kf":[{"i":format!("k-{id}"),"t":0,"v":4},{"i":format!("j-{id}"),"t":1,"v":8}]}}});
    let project = json!({"id":"P","compId":"C","w":100,"h":100,"fps":30,"dur":10,"work":[0,10],"comps":{},"assets":{},"layers":[
        {"id":TITLE,"name":"Title","type":"text","from":0,"dur":5,"on":true,"lock":locked,"collapsed":true,
         "d":{"text":"Headline","size":72,"animators":[{"id":"rise","name":"Rise","mode":"stagger","p":{"duration":{"v":1,"kf":[]}}}]},
         "masks":[mask("one"), mask("two")],
         "fx":[{"id":"f1","type":"blur","on":true,"p":{"amount":{"v":3,"kf":[]}}},
               {"id":"f2","type":"glow","on":true,"p":{"radius":{"v":9,"kf":[]}}}],
         "p":{"anchor.x":{"kf":[],"v":0},"anchor.y":{"kf":[],"v":0},"position.x":{"kf":[],"v":11},"position.y":{"kf":[],"v":12},
              "scale.x":{"kf":[],"v":80},"scale.y":{"kf":[],"v":70},"rotation":{"kf":[],"v":0},
              "opacity":{"v":10,"kf":[{"i":"o1","t":0,"v":10},{"i":"o2","t":2,"v":90}]}}},
        {"id":"other","name":"Other","type":"shape","from":0,"dur":5,"on":true,"p":{}}
    ]});
    let project = pm_model::json::parse(&project.to_string()).unwrap();
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    block_on(kernel.open("P", OpenSource::Untitled(project))).unwrap().unwrap();
    let mut c = TimelineClient::new(kernel, "P", Caller::native()).unwrap();
    act(&mut c, json!({"type":"disclosure","id":v4::row_id(&RowId::Layer(TITLE.into())),"open":true}));
    act(&mut c, json!({"type":"textDisclosure","layer":TITLE,"open":true}));
    act(&mut c, json!({"type":"transformDisclosure","layer":TITLE,"open":true}));
    for section in ["masks", "effects", "mask:one"] {
        act(&mut c, json!({"type":"sectionDisclosure","layer":TITLE,"section":section,"open":true}));
    }
    (actor, c)
}
fn act(c: &mut TimelineClient, intent: Value) -> Vec<HostEffect> {
    let facts = PropertyFacts::default();
    let context = v4::Context {
        time: 0.,
        expected_document: c.model.index.doc_id,
        expected_revision: c.model.index.revision,
        millis: 100,
        in_field: false,
        keys_admitted: true,
        property_facts: &facts,
    };
    block_on(v4::dispatch(c, &intent, &context)).unwrap()
}
fn click(c: &mut TimelineClient, row: &RowId, modifiers: Value) {
    act(c, json!({"type":"selectRow","id":v4::row_id(row),"modifiers":modifiers}));
}
fn delete(c: &mut TimelineClient) -> Vec<HostEffect> {
    act(c, json!({"type":"keyDown","event":{"key":"Backspace"}}))
}
fn undo(c: &mut TimelineClient) {
    block_on(c.call(HistoryCall::Undo.into())).unwrap();
}
fn section(section: &str) -> RowId {
    RowId::Section { layer_id: TITLE.into(), section: section.into() }
}
fn property(channel: &str) -> RowId {
    RowId::Property { layer_id: TITLE.into(), channel: channel.into() }
}
/// The layer's masks, effects and animators, in order.
fn holds(c: &TimelineClient) -> Vec<String> {
    let layer = c.model.index.layer(TITLE).expect("the layer stays");
    layer.masks.iter().cloned()
        .chain(layer.effects.iter().map(|(id, _)| id.clone()))
        .chain(layer.text_animators().iter().map(|a| a.get("id").unwrap().to_value().as_str().unwrap().to_owned()))
        .collect()
}
fn lit(c: &mut TimelineClient) -> Vec<String> {
    let frame = v4::window(c, 0, 100).unwrap();
    frame["window"]["rows"].as_array().unwrap().iter()
        .filter(|row| row["selected"] == true)
        .map(|row| row["label"].as_str().unwrap().to_owned())
        .collect()
}
const ALL: [&str; 5] = ["one", "two", "f1", "f2", "rise"];

#[test]
fn delete_takes_the_selected_mask_and_never_its_layer() {
    let (_actor, mut c) = client(false);
    click(&mut c, &section("mask:one"), json!({}));
    assert_eq!(c.model.selection.layers(), [TITLE]);
    assert_eq!(lit(&mut c), ["Title", "one"]);
    delete(&mut c);
    assert_eq!(holds(&c), ["two", "f1", "f2", "rise"]);
    assert_eq!(lit(&mut c), ["Title"]);
    let revision = c.model.index.revision;
    delete(&mut c);
    assert_eq!(c.model.index.revision, revision, "a second Delete leaves the layer");
    undo(&mut c);
    assert_eq!(holds(&c), ALL);
    // The layer's own row gives Delete back to the layer.
    click(&mut c, &RowId::Layer(TITLE.into()), json!({}));
    delete(&mut c);
    assert!(c.model.index.layer(TITLE).is_none());
}

#[test]
fn command_and_shift_select_several_and_one_undo_restores_them() {
    let (_actor, mut c) = client(false);
    click(&mut c, &section("mask:one"), json!({}));
    click(&mut c, &section("fx:f2"), json!({"metaKey":true}));
    click(&mut c, &RowId::Animator { layer_id: TITLE.into(), animator: "rise".into() }, json!({"metaKey":true}));
    delete(&mut c);
    assert_eq!(holds(&c), ["two", "f1"]);
    undo(&mut c);
    assert_eq!(holds(&c), ALL);
    // A range takes the masks and effects between, not the open properties.
    click(&mut c, &section("mask:one"), json!({}));
    click(&mut c, &section("fx:f1"), json!({"shiftKey":true}));
    assert!(!c.model.row_selected(&property("m.one.feather")));
    assert!(!c.model.row_selected(&section("effects")));
    click(&mut c, &section("mask:two"), json!({"metaKey":true}));
    delete(&mut c);
    assert_eq!(holds(&c), ["two", "f2", "rise"]);
}

#[test]
fn a_group_heading_deletes_what_it_holds_and_the_fixed_groups_nothing() {
    let (_actor, mut c) = client(false);
    let revision = c.model.index.revision;
    for row in [RowId::Text(TITLE.into()), RowId::Transform(TITLE.into())] {
        click(&mut c, &row, json!({}));
        assert!(c.model.row_selected(&row));
        delete(&mut c);
        assert_eq!(c.model.index.revision, revision, "{row:?}");
    }
    click(&mut c, &section("effects"), json!({}));
    delete(&mut c);
    assert_eq!(holds(&c), ["one", "two", "rise"]);
    undo(&mut c);
    assert_eq!(holds(&c), ALL);
    click(&mut c, &section("masks"), json!({}));
    delete(&mut c);
    assert_eq!(holds(&c), ["f1", "f2", "rise"]);
}

#[test]
fn a_selected_property_loses_its_keyframes() {
    let (_actor, mut c) = client(false);
    let keys = |c: &TimelineClient, path: &str| c.model.index.channel(TITLE, path).unwrap().keys.len();
    click(&mut c, &property("opacity"), json!({}));
    assert_eq!(c.model.selection.channel(), Some("opacity"));
    delete(&mut c);
    assert_eq!((keys(&c, "opacity"), holds(&c).len()), (0, 5));
    // With its mask selected too, the property goes in the mask.
    click(&mut c, &property("m.one.feather"), json!({}));
    click(&mut c, &section("mask:one"), json!({"metaKey":true}));
    delete(&mut c);
    assert_eq!(holds(&c), ["two", "f1", "f2", "rise"]);
    assert_eq!(keys(&c, "m.two.feather"), 2);
}

#[test]
fn closing_a_group_or_selecting_elsewhere_ends_the_row_selection() {
    let (_actor, mut c) = client(false);
    click(&mut c, &section("mask:one"), json!({}));
    act(&mut c, json!({"type":"sectionDisclosure","layer":TITLE,"section":"masks","open":false}));
    assert!(!c.model.row_selected(&section("mask:one")));
    delete(&mut c);
    assert_eq!(holds(&c), ALL, "a row out of sight is not deleted");
    click(&mut c, &section("masks"), json!({}));
    click(&mut c, &RowId::Layer("other".into()), json!({}));
    assert!(!c.model.has_row_selection());
    delete(&mut c);
    assert!(c.model.index.layer("other").is_none());
    assert_eq!(holds(&c), ALL);
}

#[test]
fn a_locked_layer_keeps_its_masks_and_says_why() {
    let (_actor, mut c) = client(true);
    click(&mut c, &section("mask:one"), json!({}));
    let effects = delete(&mut c);
    assert!(matches!(&effects[..], [HostEffect::LockedStrip { layer, message: Some(m), .. }]
        if layer == TITLE && m.contains("locked")), "{effects:?}");
    assert_eq!(holds(&c), ALL);
}
