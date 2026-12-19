use super::*;
use crate::surface_backing::generated::*;

#[test]
fn manifest_arrays_cannot_smuggle_edit_authority() {
    let commands = strip_manifest_commands(&json!([{"type":"set_content","overrideLock":true,"preserveHandEdits":false,"markIntent":"human","future":7}])).unwrap();
    assert_eq!(commands[0], json!({"type":"set_content","future":7}));
    assert!(strip_manifest_commands(&json!([null])).is_err());
}

#[test]
fn button_modes_and_action_precedence_are_explicit() {
    for kind in ["script", "transform", "easing"] {
        let effect = button_effect(&json!({"action":{"type":kind,"mode":"preview","code":"never evaluated"},"commands":[{}]}),&json!({"x":1})).unwrap();
        assert!(matches!(effect, ButtonEffect::Tool { apply: false, .. }));
    }
    assert!(matches!(
        button_effect(&json!({"action":{"type":"reset"}}), &json!({})).unwrap(),
        ButtonEffect::Reset
    ));
    assert!(
        button_effect(
            &json!({"action":{"type":"future"},"cmd":"danger"}),
            &json!({})
        )
        .is_err()
    );
}
