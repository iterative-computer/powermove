use pm_panel_agentpanel::{activity::Trace, placement};
use serde_json::{Value, json};
#[test]
fn placement_split_matches_18_frozen_source_executions() {
    let fixture: Value =
        serde_json::from_str(include_str!("../fixtures/placement-v1.2.0.json")).unwrap();
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 18);
    for case in cases {
        let got = placement::split(case["source"].as_str().unwrap(), case["streaming"] == true);
        assert_eq!(got.text, case["expected"]["text"], "{case}");
        assert_eq!(json!(got.messages), case["expected"]["messages"], "{case}");
    }
}
#[test]
fn metadata_stream_fragments_never_become_saved_reply_prose() {
    let mut trace = Trace::default();
    for (i, text) in [
        "Hello\nPOW",
        "ERMOVE_UI_TARGET {\"kind\":\"panel\",\"id\":\"p\",",
        "\"label\":\"Work\"}\nDone",
    ]
    .iter()
    .enumerate()
    {
        trace
            .receive(&json!({"kind":"answer","text":text}), i as u64)
            .unwrap();
    }
    assert_eq!(trace.rows.at(0).unwrap().value["text"], "Hello\n\nDone");
    assert_eq!(trace.placements.len(), 1);
    trace.seal(4).unwrap();
    assert!(
        !trace
            .rows
            .at(0)
            .unwrap()
            .value
            .to_string()
            .contains("POWERMOVE_UI_TARGET")
    );
    trace
        .receive(
            &json!({"kind":"thought","text":"POWERMOVE_UI_TARGET {\"id\":\"p\"}"}),
            5,
        )
        .unwrap();
    assert_eq!(trace.rows.len(), 1);
}
