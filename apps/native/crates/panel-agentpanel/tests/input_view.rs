//! Tagged focus routes and semantic view policies; no geometry assertions.
use pm_panel_agentpanel::input::*;
fn key(name: &str) -> Key {
    Key {
        name: name.into(),
        ..Key::default()
    }
}
#[test]
fn composer_keys_never_leak_into_editor_commands() {
    let cases = [
        ("Enter", Intent::Submit),
        ("Escape", Intent::BlurComposer),
        ("ArrowDown", Intent::NativeText),
        ("x", Intent::NativeText),
    ];
    for (name, expected) in cases {
        let r = composer(&key(name), ComposerContext::default());
        assert_eq!(r.intent, expected);
        assert!(r.stop_editor);
    }
    let mut k = key("Enter");
    k.shift = true;
    assert_eq!(
        composer(&k, ComposerContext::default()).intent,
        Intent::Newline
    );
    k.repeat = true;
    assert_eq!(
        composer(&k, ComposerContext::default()).intent,
        Intent::Ignore
    );
}
#[test]
fn ime_and_229_and_disabled_never_submit() {
    for (ime, code, disabled) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let k = Key {
            composing: ime,
            code_229: code,
            ..key("Enter")
        };
        assert_ne!(
            composer(
                &k,
                ComposerContext {
                    disabled,
                    ..Default::default()
                }
            )
            .intent,
            Intent::Submit
        );
    }
}
#[test]
fn local_primary_chords_and_native_paste_keep_exact_modifier_rules() {
    for ctrl in [false, true] {
        let mut k = Key {
            control: ctrl,
            meta: !ctrl,
            ..key("a")
        };
        assert_eq!(
            composer(&k, ComposerContext::default()).intent,
            Intent::SelectAll
        );
        k.name = "v".into();
        let r = composer(&k, ComposerContext::default());
        assert_eq!(r.intent, Intent::NativePaste);
        assert!(!r.prevent_default);
        k.shift = true;
        assert_eq!(
            composer(&k, ComposerContext::default()).intent,
            Intent::NativeText
        );
        k.name = "z".into();
        assert_eq!(
            composer(&k, ComposerContext::default()).intent,
            Intent::Redo
        );
        k.shift = false;
        assert_eq!(
            composer(&k, ComposerContext::default()).intent,
            Intent::Undo
        );
    }
}
#[test]
fn slash_menu_takes_precedence_and_escape_closes_only_one_layer() {
    let context = ComposerContext {
        menu_open: true,
        popover_open: true,
        disabled: false,
    };
    for (name, intent) in [
        ("Enter", Intent::MenuChoose),
        ("Tab", Intent::MenuChoose),
        ("ArrowUp", Intent::MenuStep(-1)),
        ("ArrowDown", Intent::MenuStep(1)),
        ("Escape", Intent::DismissMenu),
    ] {
        assert_eq!(composer(&key(name), context).intent, intent);
    }
    assert_eq!(
        composer(
            &key("Escape"),
            ComposerContext {
                menu_open: false,
                ..context
            }
        )
        .intent,
        Intent::ClosePopover
    );
}
#[test]
fn slash_choices_follow_phase_and_provider_catalog_without_new_copy() {
    let catalog = Catalog {
        models: vec![("sol".into(), "Sol 6.1".into())],
        providers: vec![("claude".into(), "Claude".into())],
        efforts: vec!["high".into()],
        model_efforts: vec![],
        claude: true,
        resolves: vec![],
        default_efforts: vec![],
        skills: vec![],
    };
    assert_eq!(slash_choices_for("/", &catalog, "", false, false).len(), 6);
    assert_eq!(slash_choices_for("/", &catalog, "", true, false).len(), 7);
    assert!(
        !slash_choices_for("/", &catalog, "", true, true)
            .iter()
            .any(|c| c.action == SlashAction::New)
    );
    assert_eq!(
        slash_choices_for("/model SOL", &catalog, "", false, false)[0]
            .value
            .as_deref(),
        Some("sol")
    );
    assert_eq!(
        slash_choices_for("/model claude-custom-v1", &catalog, "", false, false)[0]
            .value
            .as_deref(),
        Some("claude-custom-v1")
    );
    for draft in [" /model", "/model\nsol", "/model claude-a_b", "normal"] {
        assert!(slash_choices_for(draft, &catalog, "", false, false).is_empty());
    }
}
#[test]
fn slash_dismissal_resets_on_edit_and_navigation_wraps() {
    let choices = slash_choices_for("/", &Catalog::default(), "", false, false);
    let mut m = SlashMenu::default();
    m.focused = true;
    assert!(m.visible("/", false, &choices));
    m.step(-1, choices.len());
    assert_eq!(m.index, choices.len() - 1);
    m.step(1, choices.len());
    assert_eq!(m.index, 0);
    m.dismiss("/".into());
    assert!(!m.visible("/", false, &choices));
    m.changed();
    assert!(m.visible("/", false, &choices));
    assert!(!m.visible("/", true, &choices));
}
#[test]
fn each_model_offers_its_own_efforts() {
    let catalog = Catalog {
        models: vec![
            ("fast".into(), "Fast".into()),
            ("deep".into(), "Deep".into()),
        ],
        providers: vec![],
        efforts: vec!["".into(), "low".into(), "xhigh".into()],
        model_efforts: vec![
            ("fast".into(), vec!["low".into()]),
            ("deep".into(), vec!["low".into(), "xhigh".into()]),
        ],
        claude: false,
        resolves: vec![],
        default_efforts: vec![],
        skills: vec![],
    };
    assert_eq!(catalog.efforts_for("fast"), vec!["", "low"]);
    assert_eq!(catalog.efforts_for("deep"), vec!["", "low", "xhigh"]);
    // No choice is the provider's default model, with its own efforts: the
    // flagged default, else the first listed.
    assert_eq!(catalog.efforts_for(""), vec!["", "low"]);
    let flagged = Catalog {
        resolves: vec![("".into(), "deep".into())],
        ..catalog.clone()
    };
    assert_eq!(flagged.efforts_for(""), vec!["", "low", "xhigh"]);
    // An unlisted model takes any listed effort.
    assert_eq!(catalog.efforts_for("other"), vec!["", "low", "xhigh"]);
}
