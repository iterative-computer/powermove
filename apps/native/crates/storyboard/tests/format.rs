//! The file format: round trips, key order, unknown fields, the version gate,
//! validation sentences and atomic saves.
use pm_storyboard::{Document, Error, Id, Kind};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/ent.pmstoryboard");

fn id(text: &str) -> Id {
    Id::parse(text).unwrap()
}

/// The fixture as a JSON value with `edit` applied.
fn fixture_with(edit: impl FnOnce(&mut Value)) -> String {
    let mut value: Value = serde_json::from_str(FIXTURE).unwrap();
    edit(&mut value);
    serde_json::to_string(&value).unwrap()
}

fn problems(text: &str) -> Vec<String> {
    match Document::from_json(text) {
        Err(Error::Invalid(problems)) => problems,
        other => panic!("expected problems, got {other:?}"),
    }
}

#[test]
fn a_storyboard_reads_and_writes_back_byte_for_byte() {
    let document = Document::from_json(FIXTURE).unwrap();
    assert_eq!(document.to_json(), FIXTURE);
    assert_eq!(document.elements().len(), 13);
    assert_eq!(document.comments().len(), 2);
    assert!(FIXTURE.ends_with("}\n") && FIXTURE.contains("\n  \"version\": 1,\n"));
}

#[test]
fn unknown_fields_survive_at_every_level() {
    let document = Document::from_json(FIXTURE).unwrap();
    let text = document.to_json();
    for needle in [
        "\"reasoningSummary\": \"auto\"",
        "\"codec\": \"hevc\"",
        "\"grade\": \"warm\"",
        "\"tool\": \"pencil\"",
        "\"offset\": 0.5",
        "\"model\": \"gpt-6.3-astra\"\n",
        "\"reactions\": []",
        "\"board\": {",
    ] {
        assert!(text.contains(needle), "{needle} is missing");
    }
    let footage = document.element(id("a1B2c3D4")).unwrap();
    assert_eq!(footage.extra["grade"], json!("warm"));
    assert_eq!(document.extra["board"], json!({"background": "dots"}));
}

#[test]
fn keys_are_written_in_the_documented_order_with_unknown_ones_after() {
    let text = r##"{"elements": [{"grade": "warm", "h": 270, "media": {"fps": 24, "path": "/m.mov", "codec": "hevc"},
        "type": "footage", "frame": null, "w": 480, "y": 0, "x": 0, "id": "a1B2c3D4", "muted": true, "out": 4}],
        "view": {"zoom": 2, "y": 1, "x": 3}, "name": "Order", "comments": [], "version": 1,
        "format": "powermove.storyboard", "id": "Sb4k9QzX", "created": "2026-12-16T09:00:00Z",
        "modified": "2026-12-16T09:00:00Z", "extra": true}"##;
    let document = Document::from_json(text).unwrap();
    let value: Value = serde_json::from_str(&document.to_json()).unwrap();
    let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(
        keys(&value),
        [
            "format", "version", "id", "name", "created", "modified", "view", "elements",
            "comments", "extra"
        ]
    );
    let element = &value["elements"][0];
    assert_eq!(
        keys(element),
        [
            "id", "type", "x", "y", "w", "h", "media", "out", "muted", "grade"
        ]
    );
    assert_eq!(keys(&element["media"]), ["path", "fps", "codec"]);
    assert_eq!(keys(&value["view"]), ["x", "y", "zoom"]);
}

#[test]
fn whole_numbers_are_integers_and_others_read_back_exactly() {
    let mut document = Document::from_json(FIXTURE).unwrap();
    let third = 1. / 3.;
    let ops = pm_storyboard::Op::list_from_value(
        json!([{"op": "move", "ids": ["t3xt0001"], "dx": third, "dy": 0.1}]),
    )
    .unwrap();
    document.apply(&ops).unwrap();
    let again = Document::from_json(&document.to_json()).unwrap();
    assert_eq!(again.element(id("t3xt0001")).unwrap().x, third);
    assert_eq!(again.element(id("t3xt0001")).unwrap().y, -120. + 0.1);
    assert_eq!(again.to_json(), document.to_json());
}

#[test]
fn a_newer_storyboard_is_refused_and_never_overwritten() {
    let newer = fixture_with(|v| v["version"] = json!(2));
    match Document::from_json(&newer) {
        Err(e @ Error::Newer(2)) => assert_eq!(
            e.to_string(),
            "A newer version of Powermove saved this storyboard (format version 2). Update Powermove to open it."
        ),
        other => panic!("{other:?}"),
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ENT.pmstoryboard");
    std::fs::write(&path, &newer).unwrap();
    let mut document = Document::from_json(FIXTURE).unwrap();
    assert!(matches!(document.save(&path), Err(Error::Newer(2))));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
}

#[test]
fn other_json_is_not_a_storyboard() {
    for text in [
        "[]",
        "{}",
        r#"{"format": "powermove.project", "version": 1}"#,
    ] {
        assert!(
            matches!(Document::from_json(text), Err(Error::NotStoryboard)),
            "{text}"
        );
    }
    assert!(matches!(
        Document::from_json("{\"format\": "),
        Err(Error::Syntax(_))
    ));
    assert_eq!(
        problems(&fixture_with(|v| v["version"] = json!(0))),
        ["Storyboard: version must be 1."]
    );
}

#[test]
fn saves_are_atomic_and_load_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ENT.pmstoryboard");
    let mut document = Document::from_json(FIXTURE).unwrap();
    document.save(&path).unwrap();
    document.save(&path).unwrap();
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["ENT.pmstoryboard"]);
    let loaded = Document::load(&path).unwrap();
    assert_eq!(loaded, document);
    assert_ne!(loaded.modified, "2026-12-16T09:12:44Z");
    assert_eq!(loaded.created, "2026-12-16T09:00:00Z");
}

#[test]
fn a_new_storyboard_is_written_whole_and_never_over_another() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ENT.pmstoryboard");
    let mut document = Document::from_json(FIXTURE).unwrap();
    document.save_new(&path).unwrap();
    assert_eq!(Document::load(&path).unwrap(), document);
    assert_ne!(document.modified, "2026-12-16T09:12:44Z");
    // Where a file stands already, it stays as it was.
    match Document::new("Other").save_new(&path) {
        Err(Error::Io(e)) => assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists),
        other => panic!("a new storyboard replaced a file: {other:?}"),
    }
    assert_eq!(Document::load(&path).unwrap(), document);
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["ENT.pmstoryboard"]);
}

#[test]
fn a_shared_storyboard_is_written_stamped_without_changing_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ENT.pmstoryboard");
    let document = Document::from_json(FIXTURE).unwrap();
    let (modified, text) = document.to_json_now();
    Document::write_text(&path, &text).unwrap();
    assert_eq!(document.modified, "2026-12-16T09:12:44Z");
    assert_ne!(modified, document.modified);
    let mut stamped = document.clone();
    stamped.modified = modified;
    assert_eq!(text, stamped.to_json());
    assert_eq!(Document::load(&path).unwrap(), stamped);
    let newer = fixture_with(|v| v["version"] = json!(2));
    std::fs::write(&path, &newer).unwrap();
    assert!(matches!(Document::write_text(&path, &text), Err(Error::Newer(2))));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
}

#[test]
fn missing_ids_and_sizes_get_defaults() {
    let text = r##"{"format": "powermove.storyboard", "version": 1, "name": "Defaults",
        "elements": [{"type": "note", "x": 10, "y": 20, "text": "hi"},
                     {"type": "footage", "x": 0, "y": 0, "media": {"path": "/a.mov", "width": 1080, "height": 1920}},
                     {"type": "youtube", "x": 0, "y": 0, "url": "https://youtu.be/dQw4w9WgXcQ?t=42"}]}"##;
    let document = Document::from_json(text).unwrap();
    let [note, footage, youtube] = document.elements() else {
        panic!()
    };
    assert_eq!((note.w, note.h), (240., 240.));
    assert_ne!(note.id, footage.id);
    assert_eq!((footage.w, footage.h), (480., 853.3333333333334));
    let Kind::Youtube(youtube) = &youtube.kind else {
        panic!()
    };
    assert_eq!(youtube.video, "dQw4w9WgXcQ");
    assert!(document.comments().is_empty());
}

#[test]
fn broken_references_are_named_precisely() {
    let text = fixture_with(|v| {
        v["elements"][1]["frame"] = json!("Zzzzzzzz");
        v["elements"][2]["frame"] = json!("a1B2c3D4");
        v["elements"][11]["to"] = json!({"element": "arr0w002"});
        v["comments"][0]["on"]["element"] = json!("Gone0000");
        v["elements"][9]["w"] = json!(0);
        v["elements"][4]["id"] = json!("n0t3n0t3");
    });
    assert_eq!(
        problems(&text),
        [
            "Id n0t3n0t3 is used more than once.",
            "Element a1B2c3D4 (footage): frame Zzzzzzzz does not exist.",
            "Element n0t3n0t3 (note): frame a1B2c3D4 is a footage, not a frame.",
            "Element t3xt0001 (text): w must be at least 1 (it is 0).",
            "Element arr0w001 (arrow): to attaches to arrow arr0w002; arrows attach to elements, not arrows.",
            "Comment C0mm3nt1: element Gone0000 does not exist.",
        ]
    );
}

#[test]
fn shape_errors_name_the_element_and_the_field() {
    let text = fixture_with(|v| v["elements"][10]["shape"] = json!("star"));
    assert_eq!(
        problems(&text),
        [
            "Element s4ap3001 (shape): unknown variant `star`, expected one of `rectangle`, `ellipse`, `diamond`."
        ]
    );
    let text = fixture_with(|v| v["elements"][9]["color"] = json!("white"));
    assert_eq!(
        problems(&text),
        ["Element t3xt0001 (text): “white” is not a colour: colours are #RRGGBB."]
    );
    let text = fixture_with(|v| v["elements"][9]["type"] = json!("sticker"));
    assert_eq!(
        problems(&text),
        [
            "Element t3xt0001: “sticker” is not an element type (one of footage, image, youtube, html, file, text, note, shape, frame, sketch, arrow)."
        ]
    );
    let text = fixture_with(|v| v["elements"][1]["media"]["path"] = json!("arrival.mov"));
    assert_eq!(
        problems(&text),
        ["Element a1B2c3D4 (footage): media.path must be an absolute path (it is “arrival.mov”)."]
    );
}

#[test]
fn frames_do_not_nest_and_sit_behind_their_elements() {
    let text = fixture_with(|v| v["elements"][3]["frame"] = json!("F0rm1d00"));
    assert_eq!(
        problems(&text),
        ["Element F0rm2d00 (frame): frames cannot sit in frames."]
    );
    let text = fixture_with(|v| {
        let elements = v["elements"].as_array_mut().unwrap();
        elements.swap(0, 1);
    });
    assert_eq!(
        problems(&text),
        [
            "Element a1B2c3D4 (footage): it sits behind its frame F0rm1d00; an element is drawn in front of its frame."
        ]
    );
}
