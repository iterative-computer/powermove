//! What an extension that is not one of the app's own panels is kept from.
use crate::{
    tests::{actor, finish},
    *,
};
use pm_surface::host_api::{Identity, Query};

const GRAPH: &str = r#"{
    "confined": false,
    "sources": {
        "powermove:bundle": "export * from './index.tsx';",
        "index.tsx": "import { jsx } from 'powermove/jsx-runtime';export const view = () => jsx('text', {children:'Tally'});"
    },
    "edges": {
        "powermove:bundle": {"./index.tsx":"index.tsx"},
        "index.tsx": {"powermove/jsx-runtime":"runtime:powermove/jsx-runtime"}
    }
}"#;

#[test]
fn the_apps_own_channels_answer_only_their_panel() {
    let actor = actor();
    let kernel = actor.handle();
    let asked = |panel: &str, channel: &str| {
        let identity = Identity {
            realm: panel.into(),
            generation: 1,
            project: "synthetic".into(),
        };
        data::Backend::new(kernel.clone(), identity, panel, false)
            .unwrap()
            .extra_query(&Query::Project, Some(&[channel.to_owned()]))
    };
    for (channel, owner) in [
        ("settings", "settings"),
        ("export", "export"),
        ("viewer.chrome", "viewer"),
        ("agent", "agent"),
    ] {
        for other in ["tally", "timeline"] {
            let refused = asked(other, channel).unwrap_err();
            assert!(
                refused.contains("belongs to"),
                "{other} {channel}: {refused}"
            );
        }
        if let Err(error) = asked(owner, channel) {
            assert!(!error.contains("belongs to"), "{channel}: {error}");
        }
    }
    assert!(asked("settings", "settings").unwrap().is_some());
    actor.shutdown();
}

#[test]
fn an_extensions_backend_holds_no_account_or_settings_facts() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let facts = |revision: u64| {
        json!({"time":1.5,"playing":false,"tool":{"tool":"select"},
            "cloud":{"revision":revision,"identity":"Ada","email":"ada@example.com"},
            "provider":{"revision":1},"agentClients":{"revision":1},"userMcp":{"on":true},
            "settingsHeader":{"path":"/Users/ada/Film.powermove"},"shortcuts":{"stamp":1},
            "extensionHistory":{"id":"tally"},"mediaSettings":{"rows":[]},
            "storageSettings":{"rows":[]},
            "workspaces":{"rows":[{"label":"Ana Reyes","detail":"ana@example.com"}]}})
    };
    let held = |panels: &Builtins, panel: &str| -> Value {
        let backend = panels.broker.entry(panel).unwrap().shared().backend.clone();
        let kept = backend.shared().native.facts.clone();
        (*kept).clone()
    };
    // As its backend starts, and again as the facts change.
    panels.update_facts(facts(4));
    let graph: Value = serde_json::from_str(GRAPH).unwrap();
    finish(panels.mount_extension("tally", &graph, None).unwrap());
    finish(panels.mount("timeline").unwrap());
    for revision in [4, 5] {
        if revision == 5 {
            panels.update_facts(facts(5));
        }
        assert_eq!(
            held(&panels, "tally"),
            json!({"time":1.5,"playing":false,"tool":{"tool":"select"},
                "cloud":{"revision":revision}})
        );
        assert_eq!(held(&panels, "timeline"), facts(revision));
    }
    panels.close();
    actor.shutdown();
}

#[test]
fn a_store_extension_provides_definitions_under_its_own_name_only() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph: Value = serde_json::from_str(GRAPH).unwrap();
    finish(panels.mount_extension("tally", &graph, None).unwrap());
    let set = |operation: &str, id: &str| {
        let call = format!(
            r#"(()=>{{try{{runtime.engine({operation:?},[{{definition:{{id:{id:?}}}}}]);return "set"}}catch(e){{return String(e&&e.message||e)}}}})()"#
        );
        finish(panels.realm_of("tally").unwrap().eval(call).unwrap()).value
    };
    const REFUSED: &str = "start with its own id";
    // A local extension names its definitions as it likes.
    assert!(!set("effects.set", "blur").contains(REFUSED));
    panels.broker.confined.shared().insert("tally".into());
    for operation in ["effects.set", "transitions.set", "layers.set"] {
        for id in ["blur", "other.blur", "tallyho.blur"] {
            let refused = set(operation, id);
            assert!(refused.contains(REFUSED), "{operation} {id}: {refused}");
        }
        for id in ["tally", "tally.blur"] {
            let passed = set(operation, id);
            assert!(!passed.contains(REFUSED), "{operation} {id}: {passed}");
        }
    }
    panels.close();
    actor.shutdown();
}

#[test]
fn a_store_extensions_panel_holds_a_bounded_number_of_fields() {
    let actor = actor();
    let identity = Identity {
        realm: "tally".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "tally", false).unwrap();
    let names = |from: usize, count: usize| {
        json!(
            (from..from + count)
                .map(|n| format!("field.{n}"))
                .collect::<Vec<_>>()
        )
    };
    backend.store_fields(&names(0, confined::FIELDS)).unwrap();
    // The names it holds stay registered; one more is refused.
    backend.store_fields(&names(0, confined::FIELDS)).unwrap();
    let refused = backend
        .store_fields(&names(confined::FIELDS, 1))
        .unwrap_err();
    assert!(refused.contains("at most"), "{refused}");
    assert!(backend.store_fields(&json!(["n".repeat(257)])).is_err());
    // A local extension's panel is not counted.
    backend.fields(&names(confined::FIELDS, 1)).unwrap();
    actor.shutdown();
}
