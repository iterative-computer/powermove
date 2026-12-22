mod support;
use pm_first_launch::store_preparation::{self as preparation, Store};
use serde_json::json;
use std::fs;
use support::*;

#[test]
fn merge_input_orders_preserve_unknown_members_nulls_tombstones_and_conflicts() {
    let base: Store = serde_json::from_value(json!({"ext.synthetic":{"deleted":1,"null":2,"shared":0,"opaque":{"future":[1,2]}},"theme":"base","future":{"opaque":true}})).unwrap();
    let native: Store = serde_json::from_value(json!({"ext.synthetic":{"null":null,"shared":1,"opaque":{"future":[1,2]}},"theme":"native","future":{"opaque":true},"projectHistory.new":{"unknown":42,"index":-1,"entries":[]}})).unwrap();
    let electron: Store = serde_json::from_value(json!({"ext.synthetic":{"deleted":1,"null":2,"shared":2,"opaque":{"future":[1,2]},"new":3},"theme":"base","future":{"opaque":true}})).unwrap();
    for (current, incoming) in [(&native, &electron), (&electron, &native)] {
        let result = preparation::merge(&base, current, incoming);
        assert!(result.values["ext.synthetic"].get("deleted").is_none());
        assert!(result.values["ext.synthetic"]["null"].is_null());
        assert_eq!(result.values["ext.synthetic"]["new"], 3);
        assert_eq!(result.values["theme"], "native");
        assert_eq!(result.values["future"], base["future"]);
        assert_eq!(
            result.values["projectHistory.new"],
            native["projectHistory.new"]
        );
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(result.conflicts[0].path, ["ext.synthetic", "shared"]);
    }
}
#[test]
fn delete_against_edit_and_new_null_are_visible_conflicts() {
    let base: Store = serde_json::from_value(json!({"theme":"old"})).unwrap();
    let current = Store::new();
    let incoming: Store = serde_json::from_value(json!({"theme":null})).unwrap();
    let plan = preparation::merge(&base, &current, &incoming);
    assert!(plan.values.is_empty());
    assert_eq!(plan.conflicts[0].current, None);
    assert_eq!(plan.conflicts[0].incoming, Some(json!(null)));
}
#[test]
fn a_repeated_delta_keeps_no_copy_and_a_failed_capture_is_archived() {
    let temp = tempfile::tempdir().unwrap();
    let config = profile(&temp.path().canonicalize().unwrap());
    pm_first_launch::run(&config, |_| Ok(())).unwrap();
    pm_first_launch::run(&config, |_| Ok(())).unwrap();
    pm_first_launch::run(&config, |_| Ok(())).unwrap();
    // Nothing changed, so nothing is owed: a capture that adds nothing can't pile up.
    assert_eq!(
        fs::read_dir(config.native_profile.join("first-launch-deltas"))
            .unwrap()
            .count(),
        0
    );
    let capture = config.native_profile.join("retained.capture");
    fs::create_dir(&capture).unwrap();
    fs::write(capture.join("partial"), b"retained").unwrap();
    pm_first_launch::Checkpoint::capture(
        &config.electron_profile,
        &config.native_profile.join("retained"),
    )
    .unwrap();
    assert_eq!(
        fs::read(
            config
                .native_profile
                .join("retained.capture.archive-0000000000000000/partial")
        )
        .unwrap(),
        b"retained"
    );
}
