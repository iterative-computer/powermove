//! The flow a reader follows and the outline agents read.
use pm_storyboard::flow::{self, Flow};
use pm_storyboard::{Document, Op};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/ent.pmstoryboard");

fn document(elements: Value) -> Document {
    let mut document = Document::new("Flow");
    let adds: Vec<Value> = elements
        .as_array()
        .unwrap()
        .iter()
        .map(|e| json!({"op": "add", "element": e}))
        .collect();
    document
        .apply(&Op::list_from_value(Value::Array(adds)).unwrap())
        .unwrap();
    document
}

fn frame(id: &str, x: f64, y: f64) -> Value {
    json!({"id": id, "type": "frame", "x": x, "y": y, "w": 400, "h": 300, "title": id})
}

fn note(id: &str, x: f64, y: f64) -> Value {
    json!({"id": id, "type": "note", "x": x, "y": y, "w": 100, "h": 100, "text": id})
}

fn child(id: &str, frame: &str, x: f64, y: f64) -> Value {
    json!({"id": id, "type": "note", "x": x, "y": y, "w": 100, "h": 100, "text": id, "frame": frame})
}

fn arrow(id: &str, from: &str, to: &str) -> Value {
    json!({"id": id, "type": "arrow", "from": {"element": from}, "to": {"element": to}})
}

fn ids(flow: &Flow) -> Vec<String> {
    flow.order.iter().map(|id| id.to_string()).collect()
}

#[test]
fn arrows_lead_and_the_rest_follow_in_reading_order() {
    // Three scenes laid out right to left, linked left to right by arrows;
    // two loose notes, one a row below the other.
    let d = document(json!([
        frame("SceneCCC", 0., 0.),
        frame("SceneBBB", 500., 10.),
        frame("SceneAAA", 1000., 0.),
        note("LooseTwo", 300., 600.),
        note("LooseOne", 900., 400.),
        arrow("ArrowAB0", "SceneAAA", "SceneBBB"),
        arrow("ArrowBC0", "SceneBBB", "SceneCCC"),
    ]));
    assert_eq!(
        ids(&flow::flow(&d)),
        ["SceneAAA", "SceneBBB", "SceneCCC", "LooseOne", "LooseTwo"]
    );
}

#[test]
fn a_reader_follows_one_branch_to_its_end_before_the_next() {
    let d = document(json!([
        note("Opening0", 0., 0.),
        note("BranchUp", 200., -200.),
        note("UpAgain0", 400., -200.),
        note("BranchDn", 200., 200.),
        arrow("Arrow001", "Opening0", "BranchDn"),
        arrow("Arrow002", "Opening0", "BranchUp"),
        arrow("Arrow003", "BranchUp", "UpAgain0"),
    ]));
    assert_eq!(
        ids(&flow::flow(&d)),
        ["Opening0", "BranchUp", "UpAgain0", "BranchDn"]
    );
}

#[test]
fn a_cycle_is_entered_at_its_first_element_in_reading_order() {
    let d = document(json!([
        note("Third000", 400., 0.),
        note("First000", 0., 0.),
        note("Second00", 200., 0.),
        arrow("Arrow001", "Third000", "First000"),
        arrow("Arrow002", "First000", "Second00"),
        arrow("Arrow003", "Second00", "Third000"),
    ]));
    let flow = flow::flow(&d);
    assert_eq!(ids(&flow), ["First000", "Second00", "Third000"]);
    assert_eq!(flow, flow::flow(&d.clone()));
}

#[test]
fn frames_are_units_and_arrows_inside_one_order_its_contents() {
    let d = document(json!([
        frame("SceneOne", 0., 0.),
        child("OneLate0", "SceneOne", 20., 20.),
        child("OneEarly", "SceneOne", 200., 20.),
        frame("SceneTwo", 0., 500.),
        child("TwoOnly0", "SceneTwo", 20., 520.),
        arrow("Inside01", "OneEarly", "OneLate0"),
        // From an element in scene two to one in scene one: the scenes link.
        arrow("Across01", "TwoOnly0", "OneLate0"),
    ]));
    let flow = flow::flow(&d);
    assert_eq!(
        ids(&flow),
        ["SceneTwo", "TwoOnly0", "SceneOne", "OneEarly", "OneLate0"]
    );
    assert_eq!(flow.steps[0].next[0].to.to_string(), "SceneOne");
    assert_eq!(flow.steps[0].next[0].arrow.to_string(), "Across01");
}

#[test]
fn the_outline_names_everything_an_agent_needs() {
    let d = Document::from_json(FIXTURE).unwrap();
    let text = flow::describe(&d);
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/ent.describe.txt"
    );
    if std::env::var_os("PM_UPDATE_STORYBOARD_SNAPSHOT").is_some() {
        std::fs::write(path, &text).unwrap();
    }
    assert_eq!(text, std::fs::read_to_string(path).unwrap());
}

#[test]
fn an_empty_storyboard_has_a_short_outline() {
    let d = Document::new("Empty");
    let text = flow::describe(&d);
    assert!(
        text.ends_with("AI: not chosen\n0 elements. 0 open comment threads, 0 resolved.\n"),
        "{text}"
    );
}

#[test]
fn a_storyboard_may_choose_only_its_images() {
    let mut d = Document::new("Images");
    let images: pm_storyboard::ModelChoice =
        serde_json::from_value(json!({"provider": "claude", "model": "", "image": "chatgpt"})).unwrap();
    d.apply(&[Op::Model { model: Some(images) }]).unwrap();
    assert!(flow::describe(&d).contains("AI: not chosen; images: chatgpt\n"));
    let again = Document::from_json(&d.to_json()).unwrap();
    assert_eq!(again.model, d.model, "it reads back");
    let nothing: pm_storyboard::ModelChoice =
        serde_json::from_value(json!({"provider": "claude", "model": ""})).unwrap();
    assert!(d.apply(&[Op::Model { model: Some(nothing) }]).is_err(), "a choice of nothing isn't one");
}
