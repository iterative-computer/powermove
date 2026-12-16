//! A board's bounds: what Zoom to Fit and a picture of the whole board frame.
use pm_storyboard::geometry::content_bounds;
use pm_storyboard::kurbo::Rect;
use pm_storyboard::{Document, Op};
use serde_json::{Value, json};

fn board(ops: Value) -> Document {
    let mut document = Document::new("Bounds");
    document
        .apply(&Op::list_from_value(ops).unwrap())
        .unwrap();
    document
}

fn note(id: &str, x: f64, y: f64) -> Value {
    json!({"op": "add", "element": {"id": id, "type": "note", "x": x, "y": y, "w": 100, "h": 100}})
}

fn comment(id: &str, on: Value) -> Value {
    json!({"op": "comment", "id": id, "on": on, "text": "Here",
           "author": {"kind": "person", "name": "Jude"}})
}

#[test]
fn an_empty_board_has_no_bounds() {
    assert_eq!(content_bounds(&Document::new("Empty")), None);
}

#[test]
fn a_loose_pin_far_from_the_elements_is_inside_the_bounds() {
    let d = board(json!([
        note("N0000001", 0., 0.),
        comment("C0000001", json!({"x": 900, "y": -300})),
    ]));
    assert_eq!(content_bounds(&d), Some(Rect::new(0., -300., 900., 100.)));
}

#[test]
fn a_board_with_only_a_comment_is_bounded_by_its_pin() {
    let d = board(json!([comment("C0000001", json!({"x": 40, "y": 60}))]));
    assert_eq!(content_bounds(&d), Some(Rect::new(40., 60., 40., 60.)));
}

#[test]
fn threads_on_elements_and_resolved_threads_leave_the_bounds_alone() {
    let d = board(json!([
        note("N0000001", 0., 0.),
        comment("C0000001", json!({"element": "N0000001", "x": 1, "y": 0})),
        comment("C0000002", json!({"x": 5000, "y": 5000})),
        {"op": "resolve", "comment": "C0000002"},
    ]));
    assert_eq!(content_bounds(&d), Some(Rect::new(0., 0., 100., 100.)));
}
