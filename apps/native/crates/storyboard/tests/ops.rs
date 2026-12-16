//! Edits: every op and its inverse, atomic batches, attachments that follow
//! removals, frames, stacking, and the history.
use pm_storyboard::{
    Anchor, Change, Document, End, Error, History, Id, Kind, Op, Order, geometry, kurbo,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/ent.pmstoryboard");

fn id(text: &str) -> Id {
    Id::parse(text).unwrap()
}

fn board() -> Document {
    Document::from_json(FIXTURE).unwrap()
}

fn ops(value: Value) -> Vec<Op> {
    Op::list_from_value(value).unwrap()
}

/// Applies `value`'s ops, checks that the inverse restores the document byte
/// for byte, and returns the change and the document after the ops.
fn round_trip(document: &mut Document, value: Value) -> (Change, String) {
    let before = document.to_json();
    let change = document.apply(&ops(value)).unwrap();
    let after = document.to_json();
    let undo = document.apply(&change.inverse).unwrap();
    assert_eq!(
        document.to_json(),
        before,
        "the inverse did not restore the document"
    );
    document.apply(&undo.inverse).unwrap();
    assert_eq!(
        document.to_json(),
        after,
        "the inverse of the inverse did not redo the change"
    );
    (change, after)
}

#[test]
fn every_op_is_undone_byte_for_byte() {
    let cases = [
        json!({"op": "add", "element": {"type": "note", "x": 0, "y": 0, "text": "New"}}),
        json!({"op": "add", "element": {"id": "N3wN3w00", "type": "text", "x": 5, "y": 5, "text": "Back"}, "index": 0}),
        json!({"op": "update", "id": "n0t3n0t3", "set": {"text": "Changed", "color": "pink", "name": "Door"}}),
        json!({"op": "update", "id": "s4ap3001", "set": {"fill": "#202020", "text": null}}),
        json!({"op": "update", "id": "arr0w001", "set": {"style": "straight", "label": null}}),
        json!({"op": "update", "id": "M3ss4g32", "set": {"text": "Trimmed again."}}),
        json!({"op": "remove", "id": "F0rm1d00"}),
        json!({"op": "remove", "id": "s4ap3001"}),
        json!({"op": "remove", "id": "C0mm3nt2"}),
        json!({"op": "remove", "id": "M3ss4g32"}),
        json!({"op": "remove", "id": "M3ss4g31"}),
        json!({"op": "move", "ids": ["F0rm2d00", "arr0w002", "C0mm3nt2"], "dx": 33.3, "dy": -0.1}),
        json!({"op": "resize", "id": "sk3tch01", "x": 1450, "y": 70, "w": 333, "h": 77}),
        json!({"op": "resize", "id": "F0rm1d00", "x": -10, "y": -10, "w": 1000, "h": 500}),
        json!({"op": "order", "id": "F0rm1d00", "to": "front"}),
        json!({"op": "order", "id": "t3xt0001", "to": "back"}),
        json!({"op": "order", "id": "a1B2c3D4", "to": "forward"}),
        json!({"op": "order", "id": "y0utub3x", "to": "backward"}),
        json!({"op": "order", "id": "i1m2g3h4", "to": 12}),
        json!({"op": "frame", "ids": ["t3xt0001", "i1m2g3h4"], "frame": "F0rm2d00"}),
        json!({"op": "frame", "ids": ["a1B2c3D4"], "frame": null}),
        json!({"op": "comment", "on": {"element": "F0rm2d00", "x": 0.5, "y": 0}, "text": "Darker?",
               "author": {"kind": "agent", "name": "Powermove Agent"}}),
        json!({"op": "reply", "comment": "C0mm3nt1", "text": "Agreed.", "author": {"kind": "person", "name": "Jude"}}),
        json!({"op": "resolve", "comment": "C0mm3nt1"}),
        json!({"op": "anchor", "comment": "C0mm3nt2", "on": {"element": "F0rm2d00", "x": 1, "y": 0}}),
        json!({"op": "rename", "name": "ENT — Final"}),
        json!({"op": "model", "model": {"provider": "chatgpt", "model": "gpt-6.3", "effort": "medium"}}),
        json!({"op": "model", "model": null}),
        json!({"op": "view", "view": {"x": -50, "y": 20.5, "zoom": 2}}),
    ];
    for case in cases {
        let mut document = board();
        round_trip(&mut document, json!([case]));
    }
}

#[test]
fn a_failing_op_leaves_the_document_as_it_was() {
    let mut document = board();
    let before = document.to_json();
    let error = document
        .apply(&ops(json!([
            {"op": "move", "ids": ["F0rm1d00"], "dx": 10, "dy": 10},
            {"op": "remove", "id": "s4ap3001"},
            {"op": "update", "id": "n0t3n0t3", "set": {"colour": "pink"}},
        ])))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Op 3 of 3 (update): a note has no field “colour” (its fields are id, x, y, w, h, frame, name, locked, text, color)."
    );
    assert_eq!(document.to_json(), before);
    let error = document
        .apply(&ops(
            json!({"op": "resize", "id": "n0t3n0t3", "x": 0, "y": 0, "w": 0, "h": 10}),
        ))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Op resize: w and h must be at least 1 (they are 0 and 10)."
    );
    let error = document
        .apply(&ops(
            json!({"op": "frame", "ids": ["a1B2c3D4"], "frame": "n0t3n0t3"}),
        ))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Op frame: n0t3n0t3 is a note, not a frame."
    );
    assert_eq!(document.to_json(), before);
}

#[test]
fn a_failed_frame_assignment_leaves_the_board_as_it_was() {
    let mut document = board();
    let before = document.to_json();
    let error = document
        .apply(&ops(json!([
            {"op": "add", "element": {"id": "F0rm3d00", "type": "frame", "x": 0, "y": 2000, "title": "Scene 3"}},
            {"op": "frame", "ids": ["n0t3n0t3", "M1ss1ng0"], "frame": "F0rm3d00"},
        ])))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Op 2 of 2 (frame): element M1ss1ng0 does not exist."
    );
    assert!(document.element(id("n0t3n0t3")).is_some());
    assert_eq!(document.to_json(), before);
    for (ids, problem) in [
        (
            json!(["i1m2g3h4", "M1ss1ng0"]),
            "element M1ss1ng0 does not exist",
        ),
        (
            json!(["i1m2g3h4", "F0rm2d00"]),
            "F0rm2d00 cannot sit in itself",
        ),
        (
            json!(["i1m2g3h4", "F0rm1d00"]),
            "F0rm1d00 is a frame; frames cannot sit in frames",
        ),
    ] {
        let error = document
            .apply(&ops(
                json!({"op": "frame", "ids": ids, "frame": "F0rm2d00"}),
            ))
            .unwrap_err();
        assert_eq!(error.to_string(), format!("Op frame: {problem}."));
        assert_eq!(document.to_json(), before);
    }
}

#[test]
fn removing_an_element_frees_its_arrows_and_pins_its_threads_to_the_canvas() {
    let mut document = board();
    let (change, _) = round_trip(&mut document, json!({"op": "remove", "id": "s4ap3001"}));
    assert_eq!(change.removed, [id("s4ap3001")]);
    let Kind::Arrow(arrow) = &document.element(id("arr0w002")).unwrap().kind else {
        panic!()
    };
    // The diamond's bottom faced the free end; the freed end stays where it was.
    assert_eq!(arrow.from, End::point(1700., 1060.));

    let mut document = board();
    document
        .apply(&ops(json!({"op": "remove", "id": "F0rm1d00"})))
        .unwrap();
    assert!(
        document.element(id("a1B2c3D4")).is_none() && document.element(id("n0t3n0t3")).is_none()
    );
    let Kind::Arrow(arrow) = &document.element(id("arr0w001")).unwrap().kind else {
        panic!()
    };
    assert_eq!(arrow.from, End::point(1200., 350.));
    let thread = document.comment(id("C0mm3nt1")).unwrap();
    assert_eq!(
        thread.on,
        Anchor::canvas(40. + 0.92 * 480., 60. + 0.08 * 270.)
    );
}

#[test]
fn moving_a_frame_moves_its_elements_and_moving_out_keeps_membership() {
    let mut document = board();
    document
        .apply(&ops(
            json!({"op": "move", "ids": ["F0rm1d00"], "dx": 100, "dy": 50}),
        ))
        .unwrap();
    let footage = document.element(id("a1B2c3D4")).unwrap();
    assert_eq!((footage.x, footage.y), (140., 110.));
    document
        .apply(&ops(
            json!({"op": "move", "ids": ["a1B2c3D4"], "dx": 5000, "dy": 0}),
        ))
        .unwrap();
    assert_eq!(
        document.element(id("a1B2c3D4")).unwrap().frame,
        Some(id("F0rm1d00"))
    );
    // The arrow leaving the frame's right side followed it.
    let arrow = document.element(id("arr0w001")).unwrap();
    let path = geometry::arrow_path(&document, arrow).unwrap();
    assert_eq!(path.from.point, kurbo::Point::new(1300., 400.));
    assert_eq!(
        arrow.rect(),
        geometry::path_box(&path, geometry::ARROW_WIDTH)
    );
}

#[test]
fn joining_a_frame_brings_an_element_in_front_of_it() {
    let mut document = board();
    document
        .apply(&ops(json!({"op": "order", "id": "t3xt0001", "to": 0})))
        .unwrap();
    assert_eq!(document.position(id("t3xt0001")), Some(0));
    let change = document
        .apply(&ops(
            json!({"op": "frame", "ids": ["t3xt0001"], "frame": "F0rm1d00"}),
        ))
        .unwrap();
    assert!(change.reordered);
    // In front of the frame's front element, the note.
    assert_eq!(document.position(id("n0t3n0t3")), Some(2));
    assert_eq!(document.position(id("t3xt0001")), Some(3));
    assert_eq!(document.elements()[3].frame, Some(id("F0rm1d00")));
}

#[test]
fn stacking_keeps_frames_with_their_elements() {
    let mut document = board();
    document
        .apply(&ops(
            json!({"op": "order", "id": "F0rm1d00", "to": "front"}),
        ))
        .unwrap();
    let ids: Vec<String> = document
        .elements()
        .iter()
        .rev()
        .take(3)
        .map(|e| e.id.to_string())
        .collect();
    assert_eq!(ids, ["n0t3n0t3", "a1B2c3D4", "F0rm1d00"]);
    document
        .apply(&ops(json!({"op": "order", "id": "n0t3n0t3", "to": "back"})))
        .unwrap();
    let frame = document.position(id("F0rm1d00")).unwrap();
    assert_eq!(document.position(id("n0t3n0t3")), Some(frame + 1));
    let error = document
        .apply(&ops(json!({"op": "order", "id": "n0t3n0t3", "to": 0})))
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("it sits behind its frame F0rm1d00"),
        "{error}"
    );
}

#[test]
fn comments_take_made_up_ids_and_times_and_record_them() {
    let mut document = board();
    let change = document
        .apply(&ops(
            json!({"op": "comment", "on": {"x": 10, "y": 20}, "text": "Here",
            "author": {"kind": "person", "name": "Jude"}}),
        ))
        .unwrap();
    let [thread, message] = change.created[..] else {
        panic!()
    };
    let Op::Comment {
        id: Some(recorded),
        message: Some(m),
        at: Some(at),
        ..
    } = &change.ops[0]
    else {
        panic!()
    };
    assert_eq!((*recorded, *m), (thread, message));
    assert_eq!(document.comment(thread).unwrap().messages[0].at, *at);
}

#[test]
fn a_drag_is_one_undo_step_that_restores_where_it_started() {
    let mut document = board();
    let start = document.to_json();
    let mut history = History::default();
    for _ in 0..200 {
        let change = document
            .apply(&ops(
                json!({"op": "move", "ids": ["F0rm1d00", "arr0w002"], "dx": 0.7, "dy": -1.3}),
            ))
            .unwrap();
        history.record(&change, Some("drag 1"));
    }
    let moved = document.to_json();
    assert!(history.is_dirty());
    let undo = history.undo(&mut document).unwrap().unwrap();
    assert_eq!(document.to_json(), start);
    // One restore per moved element: the frame, its two elements and the arrow.
    assert_eq!(undo.ops.len(), 4);
    assert!(!history.can_undo() && !history.is_dirty());
    history.redo(&mut document).unwrap().unwrap();
    assert_eq!(document.to_json(), moved);
    assert!(history.is_dirty());
}

#[test]
fn undoing_coalesced_restacks_restores_the_order_they_started_from() {
    let [a, b, c, d] = ["AAAAAAAA", "BBBBBBBB", "CCCCCCCC", "DDDDDDDD"];
    let ids = |names: [&str; 4]| names.map(id);
    let moves = [(a, 3), (b, 0), (a, 0)];

    let mut document = Document::new("Elements");
    for name in [a, c, b, d] {
        document
            .apply(&ops(
                json!({"op": "add", "element": {"id": name, "type": "note", "x": 0, "y": 0, "text": name}}),
            ))
            .unwrap();
    }
    let order = |document: &Document| document.elements().iter().map(|e| e.id).collect::<Vec<_>>();
    let start = document.to_json();
    let mut history = History::default();
    for (name, index) in moves {
        let element = document.element(id(name)).unwrap().clone();
        let change = document
            .apply(&[Op::Put {
                element,
                index: Some(index),
            }])
            .unwrap();
        history.record(&change, Some("restack"));
    }
    assert_eq!(order(&document), ids([a, b, c, d]));
    history.undo(&mut document).unwrap().unwrap();
    assert_eq!(order(&document), ids([a, c, b, d]));
    assert_eq!(document.to_json(), start);
    history.redo(&mut document).unwrap().unwrap();
    assert_eq!(order(&document), ids([a, b, c, d]));

    let mut document = Document::new("Threads");
    for name in [a, c, b, d] {
        document
            .apply(&ops(
                json!({"op": "comment", "id": name, "on": {"x": 0, "y": 0}, "text": name,
                       "author": {"kind": "person", "name": "Jude"}}),
            ))
            .unwrap();
    }
    let order = |document: &Document| document.comments().iter().map(|c| c.id).collect::<Vec<_>>();
    let start = document.to_json();
    let mut history = History::default();
    for (name, index) in moves {
        let comment = document.comment(id(name)).unwrap().clone();
        let change = document
            .apply(&[Op::Thread {
                comment,
                index: Some(index),
            }])
            .unwrap();
        history.record(&change, Some("restack"));
    }
    assert_eq!(order(&document), ids([a, b, c, d]));
    history.undo(&mut document).unwrap().unwrap();
    assert_eq!(order(&document), ids([a, c, b, d]));
    assert_eq!(document.to_json(), start);
    history.redo(&mut document).unwrap().unwrap();
    assert_eq!(order(&document), ids([a, b, c, d]));
}

#[test]
fn the_history_knows_when_the_file_is_up_to_date() {
    let mut document = board();
    let mut history = History::default();
    let edit = |document: &mut Document, history: &mut History, name: &str| {
        let change = document
            .apply(&ops(json!({"op": "rename", "name": name})))
            .unwrap();
        history.record(&change, None);
    };
    edit(&mut document, &mut history, "One");
    history.mark_saved();
    assert!(!history.is_dirty());
    edit(&mut document, &mut history, "Two");
    assert!(history.is_dirty());
    history.undo(&mut document).unwrap();
    assert!(!history.is_dirty());
    history.undo(&mut document).unwrap();
    assert!(history.is_dirty());
    assert_eq!(document.name, "ENT");
    history.redo(&mut document).unwrap();
    assert!(!history.is_dirty());
    // A new edit after an undo drops the redo step.
    history.undo(&mut document).unwrap();
    edit(&mut document, &mut history, "Three");
    assert!(!history.can_redo() && history.is_dirty());
    // A view change is not a step.
    let change = document
        .apply(&ops(
            json!({"op": "view", "view": {"x": 1, "y": 2, "zoom": 3}}),
        ))
        .unwrap();
    history.record(&change, None);
    history.undo(&mut document).unwrap();
    assert_eq!(document.name, "ENT");
    assert_eq!(document.view.zoom, 3.);
}

#[test]
fn ops_read_from_json_with_errors_that_name_them() {
    let error =
        Op::list_from_json(r#"[{"op": "move", "ids": [], "dx": 1, "dY": 2}, {"op": "explode"}]"#)
            .unwrap_err();
    let Error::Invalid(problems) = error else {
        panic!()
    };
    assert_eq!(problems.len(), 2);
    assert!(
        problems[0].starts_with("Op 1 of 2 (move): unknown field `dY`"),
        "{}",
        problems[0]
    );
    assert!(
        problems[1].starts_with("Op 2 of 2 (explode): unknown variant `explode`"),
        "{}",
        problems[1]
    );
    let order =
        Op::list_from_json(r#"{"op": "order", "id": "a1B2c3D4", "to": "forward"}"#).unwrap();
    assert_eq!(
        order,
        [Op::Order {
            id: id("a1B2c3D4"),
            to: Order::Forward
        }]
    );
    assert_eq!(
        serde_json::to_value(&order[0]).unwrap(),
        json!({"op": "order", "id": "a1B2c3D4", "to": "forward"})
    );
}
