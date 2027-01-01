//! E07 application acceptance uses the real registry, v4 worker and actor.
use super::*;

fn setup() -> (KernelActor, data::Backend) {
    setup_with_saved_effect(None)
}
fn setup_with_saved_effect(saved: Option<Value>) -> (KernelActor, data::Backend) {
    setup_project(|value| {
        if let Some(saved) = saved {
            value["layers"][0]["fx"] = json!([saved]);
        }
    })
}
fn setup_project(edit: impl FnOnce(&mut Value)) -> (KernelActor, data::Backend) {
    let actor = KernelActor::spawn(KernelConfig::default());
    let mut value = json!({"id":"synthetic","name":"Effect contract","compId":"synthetic-root","w":160,"h":90,"fps":30,"dur":3,"bg":"#000000","backgroundFill":{"type":"none","angle":0,"stops":[]},"colorDepth":16,"assets":{},"comps":{},"layers":[{"id":"a","type":"solid","name":"Owner","from":0,"dur":3,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[]},"position.x":{"v":0,"kf":[]},"position.y":{"v":0,"kf":[]},"anchor.x":{"v":0,"kf":[]},"anchor.y":{"v":0,"kf":[]},"scale.x":{"v":100,"kf":[]},"scale.y":{"v":100,"kf":[]},"rotation":{"v":0,"kf":[]},"skew":{"v":0,"kf":[]}},"d":{"w":80,"h":40,"color":"#FFFFFF"},"fx":[]}]});
    edit(&mut value);
    let kernel = actor.handle();
    kernel
        .open(
            "synthetic",
            OpenSource::Untitled(data::model(&value).unwrap()),
        )
        .wait()
        .unwrap()
        .unwrap();
    for id in ["gradient", "tint"] {
        register_effect(&kernel, id);
    }
    select_layer(&kernel, "a");
    let mut backend = data::Backend::new(
        kernel.clone(),
        pm_surface::host_api::Identity {
            realm: "effect-contract".into(),
            generation: 1,
            project: "synthetic".into(),
        },
        "layer-effects",
        false,
    )
    .unwrap();
    backend.sync().unwrap();
    (actor, backend)
}
/// Registers the shipped definition of main effect `id`.
fn register_effect(kernel: &pm_kernel::KernelHandle, id: &str) {
    let catalog: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../../engine/crates/pm-fx-defs/src/main-effects.json"
    )))
    .unwrap();
    let definition = catalog["effects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == id)
        .unwrap();
    kernel
        .state_transaction(pm_kernel::state::StateTransaction {
            expected_revision: None,
            ops: vec![pm_kernel::state::StateOp::Register {
                registry: "effects".into(),
                entry: pm_kernel::state::Registration {
                    project: None,
                    token: format!("test-effect-{id}"),
                    owner: Caller::native().writer,
                    id: id.into(),
                    definition: data::model(definition).unwrap(),
                },
            }],
        })
        .wait()
        .unwrap()
        .unwrap();
}
/// Layer `a`'s first effect of definition `kind`.
fn effect_of(kernel: &pm_kernel::KernelHandle, kind: &str) -> Value {
    let p = kernel.published("synthetic").unwrap();
    let root = p.snapshot.root().unwrap();
    let loc = pm_kernel::model::find_layer(root, "a").unwrap();
    let fx = data::wire(
        &pm_kernel::model::layer_at(root, &loc)
            .unwrap()
            .get("fx")
            .unwrap()
            .to_value(),
    );
    fx.as_array()
        .unwrap()
        .iter()
        .find(|f| f["type"] == kind)
        .unwrap()
        .clone()
}
fn effect(kernel: &pm_kernel::KernelHandle) -> Value {
    let p = kernel.published("synthetic").unwrap();
    let root = p.snapshot.root().unwrap();
    let loc = pm_kernel::model::find_layer(root, "a").unwrap();
    data::wire(
        &pm_kernel::model::layer_at(root, &loc)
            .unwrap()
            .get("fx")
            .unwrap()
            .to_value(),
    )[0]
    .clone()
}
#[test]
fn e07_application_add_ramp_resolves_source_dimensions_and_keeps_defaults_on_undo_redo() {
    let (actor, mut backend) = setup();
    let kernel = actor.handle();
    let request = backend
        .model
        .as_mut()
        .unwrap()
        .add_effect_at(Caller::native(), "a", "gradient", 0.)
        .unwrap();
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    let created = effect(&kernel);
    assert_eq!(created["version"], 2);
    for (key, expected) in [
        ("startX", 40.),
        ("endX", 40.),
        ("startY", 0.),
        ("endY", 40.),
    ] {
        assert_eq!(
            created["p"][key]["v"], expected,
            "source-sized default {key}"
        );
    }
    kernel
        .call(
            "synthetic",
            Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
        )
        .wait()
        .unwrap()
        .unwrap();
    let p = kernel.published("synthetic").unwrap();
    let root = p.snapshot.root().unwrap();
    let loc = pm_kernel::model::find_layer(root, "a").unwrap();
    assert!(
        pm_kernel::model::layer_at(root, &loc)
            .unwrap()
            .get("fx")
            .unwrap()
            .to_value()
            .as_array()
            .unwrap()
            .is_empty()
    );
    kernel
        .call(
            "synthetic",
            Request::new(Caller::native(), pm_kernel::HistoryCall::Redo),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(effect(&kernel), created);
}
#[test]
fn e07_e05_application_declared_color_swaps_are_real_actions_and_undo_atomically() {
    for (id, first, second) in [
        ("gradient", "startColor", "endColor"),
        ("tint", "mapBlackTo", "mapWhiteTo"),
    ] {
        let (actor, mut backend) = setup();
        let kernel = actor.handle();
        let request = backend
            .model
            .as_mut()
            .unwrap()
            .add_effect_at(Caller::native(), "a", id, 0.)
            .unwrap();
        kernel.call("synthetic", request).wait().unwrap().unwrap();
        let before = effect(&kernel);
        let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
        finish(panels.mount("layer-effects").unwrap());
        let publication = panels.take_publications().pop().unwrap();
        let button = publication
            .surface
            .nodes()
            .values()
            .find(|n| n.props.get("label").and_then(Value::as_str) == Some("Swap Colors"))
            .expect("winning definition's declared color action must be exposed");
        finish(
            panels
                .event(
                    "layer-effects",
                    publication.generation,
                    publication.surface.revision(),
                    button.id,
                    "click",
                    EventDetail::default(),
                )
                .unwrap(),
        );
        let swapped = await_effect(&mut panels, &kernel, |value| {
            value["p"][first]["v"] == before["p"][second]["v"]
                && value["p"][second]["v"] == before["p"][first]["v"]
        });
        assert_eq!(
            swapped["p"][first]["v"], before["p"][second]["v"],
            "{id} first color"
        );
        assert_eq!(
            swapped["p"][second]["v"], before["p"][first]["v"],
            "{id} second color"
        );
        kernel
            .call(
                "synthetic",
                Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
            )
            .wait()
            .unwrap()
            .unwrap();
        assert_eq!(
            effect(&kernel),
            before,
            "{id}: one Undo restores both colors"
        );
        kernel
            .call(
                "synthetic",
                Request::new(Caller::native(), pm_kernel::HistoryCall::Redo),
            )
            .wait()
            .unwrap()
            .unwrap();
        assert_eq!(effect(&kernel), swapped);
    }
}

#[test]
fn e07_application_reset_at_playhead_keeps_animation_and_is_one_undo_step() {
    use pm_panel_inspector::{Binding, PropertyAction, PropertyId};
    let (actor, mut backend) = setup();
    let kernel = actor.handle();
    let request = backend
        .model
        .as_mut()
        .unwrap()
        .add_effect_at(Caller::native(), "a", "gradient", 0.)
        .unwrap();
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    let id = effect(&kernel)["id"].as_str().unwrap().to_owned();
    let property = PropertyId::new("a", format!("{id}.startX"));
    for (time, value) in [(0., 10.), (2., 30.)] {
        let model = backend.model.as_mut().unwrap();
        model.sync(kernel.published("synthetic").unwrap());
        let request = model
            .property_action(
                Caller::native(),
                std::slice::from_ref(&property),
                PropertyAction::AddKey,
                time,
            )
            .unwrap();
        kernel.call("synthetic", request).wait().unwrap().unwrap();
        model.sync(kernel.published("synthetic").unwrap());
        let request = model
            .set(
                Caller::native(),
                Binding::Property(property.clone()),
                pm_model::Value::Number(value),
                time,
            )
            .unwrap();
        kernel.call("synthetic", request).wait().unwrap().unwrap();
    }
    let before = effect(&kernel);
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    panels.update_facts(json!({"time":1.,"playing":false,"stage":[160.,90.]}));
    finish(panels.mount("layer-effects").unwrap());
    let projection = panels
        .broker
        .entry("layer-effects")
        .unwrap()
        .lock()
        .unwrap()
        .backend
        .clone()
        .lock()
        .unwrap()
        .projection()
        .unwrap();
    let args = json!({"documentId":projection["documentId"],"revision":projection["revision"],"layer":"a","intent":{"type":"reset","id":id}});
    finish(
        panels
            .realms
            .lock()
            .unwrap()
            .get("layer-effects")
            .unwrap()
            .eval(format!(
                "__pmBuiltin.command('panel.effect-controls',{args})"
            ))
            .unwrap(),
    );
    let reset = effect(&kernel);
    let keys = reset["p"]["startX"]["kf"].as_array().unwrap();
    assert_eq!(
        keys.len(),
        3,
        "Reset must key at the playhead and retain existing animation"
    );
    for (time, value) in [(0., 10.), (1., 40.), (2., 30.)] {
        assert!(
            keys.iter().any(|k| k["t"] == time && k["v"] == value),
            "missing Reset key {time}:{value}"
        );
    }
    kernel
        .call(
            "synthetic",
            Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(
        effect(&kernel),
        before,
        "one Undo restores every affected channel"
    );
    kernel
        .call(
            "synthetic",
            Request::new(Caller::native(), pm_kernel::HistoryCall::Redo),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(effect(&kernel), reset);
}

#[test]
fn e07_application_saved_ramp_v1_keeps_legacy_controls_and_reset_defaults() {
    let catalog: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../../engine/crates/pm-fx-defs/src/main-effects.json"
    )))
    .unwrap();
    let current = catalog["effects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == "gradient")
        .unwrap();
    let legacy = &current["legacy"][0];
    let p: serde_json::Map<String, Value> = legacy["params"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["k"].as_str().unwrap().to_owned(),
                json!({"v":p["def"],"kf":[],"expr":null}),
            )
        })
        .collect();
    for version in [None, Some(Value::Null), Some(json!(1))] {
        let mut saved = json!({"id":"saved-ramp","type":"gradient","on":true,"open":true,"p":p});
        saved["p"]["angle"]["v"] = json!(45.);
        if let Some(version) = version {
            saved["version"] = version;
        }
        let (actor, _) = setup_with_saved_effect(Some(saved.clone()));
        let kernel = actor.handle();
        let before = effect(&kernel);
        let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
        finish(panels.mount("layer-effects").unwrap());
        let projection = panels
            .broker
            .entry("layer-effects")
            .unwrap()
            .lock()
            .unwrap()
            .backend
            .clone()
            .lock()
            .unwrap()
            .projection()
            .unwrap();
        // Its Center is an advanced point: one control, under More (v1).
        let args = json!({"documentId":projection["documentId"],"revision":projection["revision"],"layer":"a","intent":{"type":"disclose","id":"more:saved-ramp","open":true}});
        finish(
            panels
                .realms
                .lock()
                .unwrap()
                .get("layer-effects")
                .unwrap()
                .eval(format!(
                    "__pmBuiltin.command('panel.effect-controls',{args})"
                ))
                .unwrap(),
        );
        let projection = panels
            .broker
            .entry("layer-effects")
            .unwrap()
            .lock()
            .unwrap()
            .backend
            .clone()
            .lock()
            .unwrap()
            .projection()
            .unwrap();
        let center = projection["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["kind"] == "point")
            .flat_map(|r| r["parameters"].as_array().unwrap())
            .find(|p| p["label"] == "Center X")
            .expect("saved v1 must retain its own controls");
        assert_eq!(center["readonly"], false);
        let args = json!({"documentId":projection["documentId"],"revision":projection["revision"],"layer":"a","intent":{"type":"reset","id":"saved-ramp"}});
        finish(
            panels
                .realms
                .lock()
                .unwrap()
                .get("layer-effects")
                .unwrap()
                .eval(format!(
                    "__pmBuiltin.command('panel.effect-controls',{args})"
                ))
                .unwrap(),
        );
        let reset = effect(&kernel);
        assert_eq!(reset["p"]["angle"]["v"], 90.);
        assert!(reset["p"].get("startX").is_none());
        assert_eq!(reset.get("version"), saved.get("version"));
        assert_eq!(
            reset["p"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<std::collections::BTreeSet<_>>(),
            saved["p"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<std::collections::BTreeSet<_>>()
        );
        kernel
            .call(
                "synthetic",
                Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
            )
            .wait()
            .unwrap()
            .unwrap();
        assert_eq!(effect(&kernel), before);
    }
}

fn await_effect(
    panels: &mut Builtins,
    kernel: &pm_kernel::KernelHandle,
    ready: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let value = effect(kernel);
        if ready(&value) {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "effect action did not receive its real actor acknowledgement: {:?}",
            panels.take_errors()
        );
        for (_, ticket) in panels.publish() {
            finish(ticket.unwrap());
        }
        thread::sleep(Duration::from_millis(1));
    }
}
fn rendered_project(
    kernel: &pm_kernel::KernelHandle,
    renderer: &mut pm_render::Renderer,
) -> Vec<f32> {
    let published = kernel.published("synthetic").unwrap();
    let document = &published.snapshot.document;
    let _turn = install_main_effects(renderer, document);
    let mut request = pm_render::RenderRequest::sized(
        pm_protocol::common::Size::new(160, 90),
        pm_protocol::color::Precision::Float16,
    );
    request.export = true;
    request.output_kind = pm_render::OutputKind::Final;
    let frame = pm_export::render::render_frame(
        renderer,
        document,
        "synthetic-root",
        pm_protocol::common::Ticks::ZERO,
        &request,
        &pm_export::render::MediaPaths::default(),
        &pm_export::render::Unrestricted,
        1,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    assert!(frame.failures.is_empty(), "{:?}", frame.failures);
    frame.rgba
}
#[test]
fn e07_application_ramp_swap_and_undo_render_the_published_project_offscreen() {
    let (actor, mut backend) = setup();
    let kernel = actor.handle();
    let request = backend
        .model
        .as_mut()
        .unwrap()
        .add_effect_at(Caller::native(), "a", "gradient", 0.)
        .unwrap();
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    let before = effect(&kernel);
    let mut renderer = pm_render::Renderer::headless().unwrap();
    let original = rendered_project(&kernel, &mut renderer);
    let center = (20 * 160 + 40) * 4;
    for channel in 0..3 {
        assert!(
            (f64::from(original[center + channel]) - 20.5 / 40.).abs() <= 1. / 1024.,
            "source-sized ramp output"
        );
    }
    assert_eq!(original[center + 3], 1.);
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("layer-effects").unwrap());
    let publication = panels.take_publications().pop().unwrap();
    let button = publication
        .surface
        .nodes()
        .values()
        .find(|n| n.props.get("label").and_then(Value::as_str) == Some("Swap Colors"))
        .unwrap();
    finish(
        panels
            .event(
                "layer-effects",
                publication.generation,
                publication.surface.revision(),
                button.id,
                "click",
                EventDetail::default(),
            )
            .unwrap(),
    );
    await_effect(&mut panels, &kernel, |value| {
        value["p"]["startColor"]["v"] == before["p"]["endColor"]["v"]
    });
    let swapped = rendered_project(&kernel, &mut renderer);
    for channel in 0..3 {
        assert!((f64::from(swapped[center + channel]) - (1. - 20.5 / 40.)).abs() <= 1. / 1024.);
    }
    kernel
        .call(
            "synthetic",
            Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(
        rendered_project(&kernel, &mut renderer),
        original,
        "Undo restores every rendered pixel from the published project"
    );
}

#[test]
fn e04_effect_control_requests_cannot_edit_a_reopened_document_with_reused_ids_and_revision() {
    use pm_panel_inspector::{Binding, PropertyId};
    for action in ["reset", "action", "add", "parameter"] {
        let (actor, mut backend) = setup();
        let kernel = actor.handle();
        let request = backend
            .model
            .as_mut()
            .unwrap()
            .add_effect_at(Caller::native(), "a", "gradient", 0.)
            .unwrap();
        kernel.call("synthetic", request).wait().unwrap().unwrap();
        backend.sync().unwrap();
        let id = effect(&kernel)["id"].as_str().unwrap().to_owned();
        let property = PropertyId::new("a", format!("{id}.startX"));
        let request = backend
            .model
            .as_mut()
            .unwrap()
            .set(
                Caller::native(),
                Binding::Property(property.clone()),
                pm_model::Value::Number(10.),
                0.,
            )
            .unwrap();
        kernel.call("synthetic", request).wait().unwrap().unwrap();
        let projection = backend.projection().unwrap();
        let intent = match action {
            "reset" => json!({"type":"reset","id":id}),
            "action" => json!({"type":"action","id":id,"index":0}),
            "add" => json!({"type":"add","definition":"gradient"}),
            _ => {
                json!({"type":"parameter","id":pm_model::json::to_canonical_string(&property.value()),"action":"diamond"})
            }
        };
        let args = json!({"documentId":projection["documentId"],"revision":projection["revision"],"layer":"a","intent":intent});
        let mut panel =
            pm_panel_inspector::v4_effects::EffectsPanel::new(Default::default(), 0..200);
        let mut plan = panel
            .plan(
                backend.model.as_mut().unwrap(),
                Caller::native(),
                &data::model(&args).unwrap(),
                0.,
            )
            .unwrap();
        let old = kernel.published("synthetic").unwrap();
        let revision = old.revision();
        let replacement = old.snapshot.document.to_value().unwrap();
        assert!(kernel.close("synthetic").wait().unwrap());
        kernel
            .open("synthetic", OpenSource::Untitled(replacement))
            .wait()
            .unwrap()
            .unwrap();
        while kernel.published("synthetic").unwrap().revision() < revision {
            let current_revision = kernel.published("synthetic").unwrap().revision();
            let request = Request::new(
                Caller::native(),
                pm_kernel::Call::Transact {
                    label: Some("Replacement revision".into()),
                    expected_revision: Some(current_revision),
                    body: pm_kernel::WriteBody::Commands(vec![pm_kernel::Command::Comp(
                        pm_kernel::CompCommand::Set {
                            patch: Box::new(pm_kernel::commands::comps::CompPatch {
                                name: Some(format!("Replacement {current_revision}")),
                                ..Default::default()
                            }),
                        },
                    )]),
                },
            );
            kernel.call("synthetic", request).wait().unwrap().unwrap();
        }
        let replacement = kernel.published("synthetic").unwrap();
        assert_ne!(replacement.snapshot.doc_id, old.snapshot.doc_id);
        assert_eq!(
            replacement.revision(),
            revision,
            "the revision guard alone cannot distinguish this lifetime"
        );
        assert_eq!(
            effect(&kernel)["id"],
            id,
            "the authored effect ID is reused"
        );
        assert_eq!(effect(&kernel)["p"]["startX"]["v"], 10.);
        let before = replacement.snapshot.document.to_value();
        let request = plan.request.take().unwrap();
        let mut current = request.clone();
        current.expected_document = Some(replacement.snapshot.doc_id);
        let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
        assert!(
            matches!(ack.reply, pm_kernel::Reply::Throw(_)),
            "stale {action} request must be refused by the actor: {:?}",
            ack.reply
        );
        let after = kernel.published("synthetic").unwrap();
        assert_eq!(after.revision(), revision);
        assert_eq!(
            after.snapshot.document.to_value(),
            before,
            "stale {action} must not mutate replacement artwork"
        );
        let ack = kernel.call("synthetic", current).wait().unwrap().unwrap();
        assert!(
            !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
            "the same {action} operation with current document authority must remain available: {:?}",
            ack.reply
        );
        assert_ne!(
            kernel
                .published("synthetic")
                .unwrap()
                .snapshot
                .document
                .to_value(),
            before
        );
    }
}

/// The inspector's mirror has no fonts, so it cannot measure a text layer.
/// Add and Reset take main's next sizes (layer, then composition) and work.
#[test]
fn ramp_on_a_text_layer_adds_and_resets_without_font_bounds() {
    use pm_panel_inspector::{Binding, PropertyId};
    let (actor, mut backend) = setup_project(|value| {
        value["layers"][0]["type"] = json!("text");
        value["layers"][0]["d"] = json!({"text":"Ramp","size":24,"color":"#FFFFFF"});
    });
    let kernel = actor.handle();
    backend.sync().unwrap();
    let request = backend
        .model
        .as_mut()
        .unwrap()
        .add_effect_at(Caller::native(), "a", "gradient", 0.)
        .unwrap();
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    let created = effect(&kernel);
    assert_eq!(created["p"]["startX"]["v"], 80.);
    assert_eq!(created["p"]["endY"]["v"], 90.);
    let id = created["id"].as_str().unwrap().to_owned();
    backend.sync().unwrap();
    let request = backend
        .model
        .as_mut()
        .unwrap()
        .set(
            Caller::native(),
            Binding::Property(PropertyId::new("a", format!("{id}.startX"))),
            pm_model::Value::Number(10.),
            0.,
        )
        .unwrap();
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert_eq!(effect(&kernel)["p"]["startX"]["v"], 10.);
    let projection = backend.projection().unwrap();
    let args = json!({"documentId":projection["documentId"],"revision":projection["revision"],"layer":"a","intent":{"type":"reset","id":id}});
    let mut panel = pm_panel_inspector::v4_effects::EffectsPanel::new(Default::default(), 0..200);
    let plan = panel
        .plan(
            backend.model.as_mut().unwrap(),
            Caller::native(),
            &data::model(&args).unwrap(),
            0.,
        )
        .unwrap();
    kernel
        .call("synthetic", plan.request.unwrap())
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(effect(&kernel)["p"]["startX"]["v"], 80.);
}

#[test]
fn a_missing_effect_names_its_parameters_in_words_and_shows_their_values_at_rest() {
    let saved = json!({"id":"lost","type":"ascii-magic-effects.characters","on":true,"open":true,"missing":true,
        "p":{"backgroundColor":{"v":"#112233","kf":[]},"dotGrid":{"v":4,"kf":[]},"amount":{"v":0.5,"kf":[{"t":0,"v":0},{"t":1,"v":1}]}}});
    let (actor, _) = setup_with_saved_effect(Some(saved));
    let kernel = actor.handle();
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("layer-effects").unwrap());
    let projection = panels
        .broker
        .entry("layer-effects")
        .unwrap()
        .lock()
        .unwrap()
        .backend
        .clone()
        .lock()
        .unwrap()
        .projection()
        .unwrap();
    let parameter = |label: &str| {
        projection["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["kind"] == "parameter" && r["parameter"]["label"] == label)
            .unwrap_or_else(|| panic!("{label}: {projection:#}"))["parameter"]
            .clone()
    };
    assert_eq!(parameter("Background Color")["display"], "#112233");
    assert_eq!(parameter("Dot Grid")["display"], 4.);
    assert_eq!(parameter("Amount")["display"], "Animated");
    // The stored data itself travels whole.
    assert_eq!(parameter("Dot Grid")["value"]["v"], 4.);
    assert_eq!(parameter("Amount")["readonly"], true);
}

/// One app-wide effect clipboard: Effect Controls in one window copies
/// through its own intent, another window's inspector service (v1's
/// `pasteCopiedEffects`) pastes onto its selected layers as one undo step,
/// `copySelectedEffects` reads Effect Controls' selection, and `clear` empties
/// it for every window.
#[test]
fn effect_controls_and_the_inspector_service_share_one_app_clipboard() {
    let (actor, _) = setup_with_saved_effect(Some(
        json!({"id":"saved-tint","type":"tint","on":true,"open":true,"p":{"amount":{"v":0.5,"kf":[]}}}),
    ));
    let kernel = actor.handle();
    let mut other = json!({"id":"other","name":"Other","compId":"other-root","w":160,"h":90,"fps":30,"dur":3,"bg":"#000000","assets":{},"comps":{},"layers":[
        {"id":"b","type":"solid","name":"Target","from":0,"dur":3,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[]}},"d":{"w":80,"h":40,"color":"#FFFFFF"},"fx":[]},
        {"id":"m","type":"audio","name":"Music","from":0,"dur":3,"on":true,"lock":false,"p":{},"d":{},"fx":[]}]});
    other["layers"][0]["p"]["position.x"] = json!({"v":0,"kf":[]});
    kernel
        .open("other", OpenSource::Untitled(data::model(&other).unwrap()))
        .wait()
        .unwrap()
        .unwrap();
    let select = |project: &str, ids: &[&str]| {
        kernel
            .call(
                project,
                Request::new(
                    Caller::native(),
                    SelectionCall::Layers {
                        ids: ids.iter().map(|id| (*id).into()).collect(),
                        add: false,
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
    };
    let clipboard = crate::EffectClipboard::default();
    let mut first = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    first.share_effect_clipboard(clipboard.clone());
    first.update_facts(json!({"time":0.,"playing":false,"stage":[160.,90.]}));
    finish(first.mount("layer-effects").unwrap());
    let mut second = Builtins::new(kernel.clone(), "other", || {}).unwrap();
    second.share_effect_clipboard(clipboard.clone());
    finish(second.mount("inspector").unwrap());
    let desk = second.effect_desk();
    assert_eq!(desk.run("paste").unwrap(), json!({"empty": true}));
    // Effect Controls (first window) copies its effect: Cmd+C on the row.
    let projection = first
        .broker
        .entry("layer-effects")
        .unwrap()
        .lock()
        .unwrap()
        .backend
        .clone()
        .lock()
        .unwrap()
        .projection()
        .unwrap();
    let args = json!({"documentId":projection["documentId"],"revision":projection["revision"],"layer":"a","intent":{"type":"copy","id":"saved-tint"}});
    finish(
        first
            .realms
            .lock()
            .unwrap()
            .get("layer-effects")
            .unwrap()
            .eval(format!(
                "__pmBuiltin.command('panel.effect-controls',{args})"
            ))
            .unwrap(),
    );
    assert_eq!(clipboard.len(), 1);
    // The other window's service: nothing pasteable selected, then a layer.
    select("other", &["m"]);
    assert_eq!(desk.run("paste").unwrap(), json!({"reason": "select"}));
    select("other", &["b", "m"]);
    assert_eq!(desk.run("paste").unwrap(), json!({"pasted": 1}));
    let p = kernel.published("other").unwrap();
    let fx = |p: &pm_kernel::Published, id: &str| {
        let root = p.snapshot.root().unwrap();
        let loc = pm_kernel::model::find_layer(root, id).unwrap();
        data::wire(
            &pm_kernel::model::layer_at(root, &loc)
                .unwrap()
                .get("fx")
                .unwrap()
                .to_value(),
        )
    };
    let pasted = fx(&p, "b");
    assert_eq!(pasted.as_array().unwrap().len(), 1);
    assert_eq!(pasted[0]["type"], "tint");
    assert_ne!(pasted[0]["id"], "saved-tint", "a new effect");
    assert_eq!(fx(&p, "m"), json!([]), "audio takes no effect");
    assert_eq!(p.history.undo_label.as_deref(), Some("Paste Effect"));
    // copySelectedEffects reads the first window's Effect Controls selection.
    assert_eq!(
        first.effect_desk().run("copy").unwrap(),
        json!({"copied": 1})
    );
    assert_eq!(
        desk.run("copy").unwrap(),
        json!({"copied": 0}),
        "no Effect Controls"
    );
    desk.run("clear").unwrap();
    assert!(clipboard.is_empty());
    assert_eq!(
        first.effect_desk().run("paste").unwrap(),
        json!({"empty": true})
    );
}

/// U2: Effect Controls sums a grade's instruments up (each wheel's master and
/// red, green and blue on one row, a curve's points on one) and leaves the
/// Color panel, which draws them, every row.
#[test]
fn effect_controls_folds_a_grades_wheels_and_curve_points_into_summary_rows() {
    let (actor, mut backend) = setup();
    let kernel = actor.handle();
    for (slot, definition) in ["colorWheels", "colorCurves"].into_iter().enumerate() {
        backend.sync().unwrap();
        let request = backend
            .model
            .as_mut()
            .unwrap()
            .add_effect_at(Caller::native(), "a", definition, slot as f64)
            .unwrap();
        kernel.call("synthetic", request).wait().unwrap().unwrap();
    }
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("layer-effects").unwrap());
    let projection = panels
        .broker
        .entry("layer-effects")
        .unwrap()
        .lock()
        .unwrap()
        .backend
        .clone()
        .lock()
        .unwrap()
        .projection()
        .unwrap();
    let rows = projection["rows"].as_array().unwrap();
    let summaries: Vec<(String, usize)> = rows
        .iter()
        .filter(|r| r["kind"] == "summary")
        .map(|r| {
            (
                r["group"].as_str().unwrap().to_owned(),
                r["parameters"].as_array().unwrap().len(),
            )
        })
        .collect();
    assert_eq!(
        summaries,
        [
            ("lift".to_owned(), 4),
            ("gamma".to_owned(), 4),
            ("gain".to_owned(), 4),
            ("offset".to_owned(), 4),
            ("curve".to_owned(), 31),
        ]
    );
    let key = |rows: &[Value], key: &str| {
        rows.iter()
            .any(|r| r["kind"] == "parameter" && r["parameter"]["key"] == key)
    };
    assert!(!key(rows, "liftRed") && !key(rows, "x3"));
    // Balance, Tone and the curve's Channel stay rows of their own.
    assert!(key(rows, "temperature") && key(rows, "channel"));
    // A summary row's wheel master is a field: its binding is the panel's.
    let lift = rows.iter().find(|r| r["group"] == "lift").unwrap();
    let master = lift["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["key"] == "liftMaster")
        .unwrap();
    assert!(
        data::effect_binding_rows(
            &projection,
            master["binding"].as_str().unwrap(),
            &[master["id"].as_str().unwrap().to_owned()],
        )
        .is_some()
    );
    // The Color panel draws the instruments: every row reaches it.
    let mut color = data::Backend::new(
        kernel.clone(),
        pm_surface::host_api::Identity {
            realm: "color-check".into(),
            generation: 1,
            project: "synthetic".into(),
        },
        "color",
        false,
    )
    .unwrap();
    color.sync().unwrap();
    let projection = color.projection().unwrap();
    let rows = projection["rows"].as_array().unwrap();
    assert!(key(rows, "liftRed") && key(rows, "x3"));
    assert!(!rows.iter().any(|r| r["kind"] == "summary"));
}

#[test]
fn parity_duplicate_effect_is_one_undo_step() {
    let (actor, mut backend) = setup();
    let kernel = actor.handle();
    let request = backend
        .model
        .as_mut()
        .unwrap()
        .add_effect_at(Caller::native(), "a", "gradient", 0.)
        .unwrap();
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    backend.sync().unwrap();
    let model = backend.model.as_mut().unwrap();
    let mut panel = pm_panel_inspector::v4_effects::EffectsPanel::new(Default::default(), 0..100);
    let projection = panel.project(model, 0.).unwrap();
    let before = effect(&kernel);
    let args = data::model(&json!({"documentId":projection.get("documentId").unwrap().as_f64().unwrap(),"revision":projection.get("revision").unwrap().as_f64().unwrap(),"layer":"a","intent":{"type":"duplicate","id":before["id"]}})).unwrap();
    let plan = panel.plan(model, Caller::native(), &args, 0.).unwrap();
    kernel
        .call("synthetic", plan.request.unwrap())
        .wait()
        .unwrap()
        .unwrap();
    let p = kernel.published("synthetic").unwrap();
    let root = p.snapshot.root().unwrap();
    let loc = pm_kernel::model::find_layer(root, "a").unwrap();
    let effects = data::wire(
        &pm_kernel::model::layer_at(root, &loc)
            .unwrap()
            .get("fx")
            .unwrap()
            .to_value(),
    );
    let fx = effects.as_array().unwrap();
    assert_eq!(fx.len(), 2);
    assert_ne!(fx[0]["id"], fx[1]["id"]);
    assert_eq!(fx[0]["p"], fx[1]["p"]);
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                pm_kernel::Call::History(pm_kernel::HistoryCall::Undo),
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(effect(&kernel), before);
    let p = kernel.published("synthetic").unwrap();
    let root = p.snapshot.root().unwrap();
    let loc = pm_kernel::model::find_layer(root, "a").unwrap();
    assert_eq!(
        pm_kernel::model::layer_at(root, &loc)
            .unwrap()
            .get("fx")
            .unwrap()
            .to_value()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    actor.shutdown();
}

/// Effect Controls lays an effect out as v1 did: Gradient's two authored
/// points and the bar over its colours come first, then its rows; Glow's
/// rarely used Threshold waits under a closed More, which its disclosure
/// opens, and a Threshold off its default marks the closed group.
#[test]
fn effect_controls_lays_out_points_the_gradient_bar_and_more_as_v1() {
    let (actor, mut backend) = setup();
    let kernel = actor.handle();
    register_effect(&kernel, "glow");
    for (slot, definition) in ["gradient", "glow"].into_iter().enumerate() {
        backend.sync().unwrap();
        let request = backend
            .model
            .as_mut()
            .unwrap()
            .add_effect_at(Caller::native(), "a", definition, slot as f64)
            .unwrap();
        kernel.call("synthetic", request).wait().unwrap().unwrap();
    }
    // Glow's Threshold off its default: the closed More says so.
    backend.sync().unwrap();
    let glow = effect_of(&kernel, "glow");
    let model = backend.model.as_mut().unwrap();
    let request = model
        .set(
            Caller::native(),
            pm_panel_inspector::Binding::Property(pm_panel_inspector::PropertyId::new(
                "a",
                format!("{}.threshold", glow["id"].as_str().unwrap()),
            )),
            pm_model::Value::Number(0.9),
            0.,
        )
        .unwrap();
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("layer-effects").unwrap());
    let projection = |panels: &Builtins| {
        panels
            .broker
            .entry("layer-effects")
            .unwrap()
            .lock()
            .unwrap()
            .backend
            .clone()
            .lock()
            .unwrap()
            .projection()
            .unwrap()
    };
    let shape = |p: &Value| -> Vec<String> {
        p["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| match r["kind"].as_str().unwrap() {
                "parameter" => r["parameter"]["key"].as_str().unwrap().to_owned(),
                "effect" => format!("[{}]", r["label"].as_str().unwrap()),
                "more" => format!("more {} {}", r["count"], r["changed"]),
                "spacer" => "pad".to_owned(),
                "action" => format!("action {}", r["label"].as_str().unwrap()),
                kind => {
                    let keys: Vec<&str> = r["parameters"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|p| p["key"].as_str().unwrap())
                        .collect();
                    format!("{kind} {} {}", r["label"].as_str().unwrap(), keys.join("+"))
                }
            })
            .collect()
    };
    let first = projection(&panels);
    assert_eq!(
        shape(&first),
        [
            "[Gradient Ramp]",
            "action Swap Colors",
            "point Start Of Ramp startX+startY",
            "pad",
            "point End Of Ramp endX+endY",
            "pad",
            "ramp Gradient startColor+endColor",
            "startColor",
            "endColor",
            "rampShape",
            "rampScatter",
            "blendWithOriginal",
            "[Glow]",
            "radius",
            "intensity",
            "more 1 true",
        ]
    );
    let glow = first["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == "more")
        .unwrap()["id"]
        .clone();
    let send = |panels: &Builtins, p: &Value, intent: Value| {
        let args = json!({"documentId":p["documentId"],"revision":p["revision"],"layer":"a","intent":intent});
        finish(
            panels
                .realms
                .lock()
                .unwrap()
                .get("layer-effects")
                .unwrap()
                .eval(format!(
                    "__pmBuiltin.command('panel.effect-controls',{args})"
                ))
                .unwrap(),
        );
    };
    send(
        &panels,
        &first,
        json!({"type":"disclose","id":glow,"open":true}),
    );
    let opened = projection(&panels);
    assert_eq!(
        shape(&opened)[13..],
        ["radius", "intensity", "more 1 true", "threshold"]
    );
}

/// The current Gradient Ramp's stops are one editor: each stop is written by
/// its own binding with the rest of the ramp left alone, the whole ramp turns
/// round, spaces out, loses a stop or takes a preset, and
/// the ramp's ends go while the layer's brightness picks its colours.
#[test]
fn a_ramp_of_stops_is_edited_in_the_panel() {
    use pm_surface::host_api::{HOST_API_VERSION, HostOperation, HostRequest};
    use pm_surface::host_data::KernelData;
    let (actor, mut backend) = setup();
    let kernel = actor.handle();
    let definition = pm_fx_defs::catalog::main_catalog().current("gradient").unwrap();
    kernel
        .state_transaction(pm_kernel::state::StateTransaction {
            expected_revision: None,
            ops: vec![pm_kernel::state::StateOp::Register {
                registry: "effects".into(),
                entry: pm_kernel::state::Registration {
                    project: None,
                    token: "test-current-gradient".into(),
                    owner: Caller::native().writer,
                    id: "gradient".into(),
                    definition: data::model(&serde_json::to_value(definition).unwrap()).unwrap(),
                },
            }],
        })
        .wait()
        .unwrap()
        .unwrap();
    backend.sync().unwrap();
    let request = backend
        .model
        .as_mut()
        .unwrap()
        .add_effect_at(Caller::native(), "a", "gradient", 0.)
        .unwrap();
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    backend.sync().unwrap();
    let identity = backend.identity.clone();
    let shared = std::sync::Arc::new(std::sync::Mutex::new(backend));
    let mut service = data::Data(shared.clone());
    let mut request_id = 0;
    let mut send = |operation: HostOperation| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        request_id += 1;
        shared.lock().unwrap().sync().unwrap();
        service
            .enqueue(
                HostRequest {
                    version: HOST_API_VERSION,
                    realm: identity.realm.clone(),
                    generation: identity.generation,
                    project: identity.project.clone(),
                    request_id,
                    expected_revision: kernel.published("synthetic").unwrap().revision(),
                    expected_state_revision: None,
                    operation,
                },
                tx,
            )
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            shared.lock().unwrap().tick().unwrap();
            if let Ok(ack) = rx.try_recv() {
                return ack;
            }
            assert!(std::time::Instant::now() < deadline, "no answer");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    let projection = || {
        let mut backend = shared.lock().unwrap();
        backend.sync().unwrap();
        backend.projection().unwrap()
    };
    let row = |p: &Value| {
        p["rows"].as_array().unwrap().iter().find(|r| r["kind"] == "stops").unwrap().clone()
    };
    let keys = |p: &Value| -> Vec<String> {
        p["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| match r["kind"].as_str().unwrap() {
                "parameter" => r["parameter"]["key"].as_str().unwrap().to_owned(),
                "point" => format!("point {}", r["label"].as_str().unwrap()),
                kind => kind.to_owned(),
            })
            .collect()
    };
    let stops = || -> Vec<(f64, String)> {
        pm_fx_defs::handles::validate_stops(&row(&projection())["parameters"][0]["value"])
            .unwrap()
            .iter()
            .map(|s| {
                let hex: String =
                    s.color.iter().map(|v| format!("{:02X}", (v * 255.).round() as u8)).collect();
                (s.position, hex)
            })
            .collect()
    };
    let first = projection();
    let editor = row(&first);
    assert_eq!(editor["label"], "Colors");
    assert_eq!(editor["parameters"][0]["readonly"], false);
    assert!(editor["presets"].as_array().unwrap().contains(&json!("Sunset")));
    let all = keys(&first);
    assert!(all.contains(&"point Start".into()) && all.contains(&"blend".into()), "{all:?}");
    let (id, binding) = (
        editor["parameters"][0]["id"].as_str().unwrap().to_owned(),
        editor["parameters"][0]["binding"].as_str().unwrap().to_owned(),
    );
    let mut write = |handle: &str, value: Value| -> std::result::Result<(), String> {
        let ack = send(HostOperation::RegisterBinding {
            handle: handle.into(),
            channels: vec![id.clone()],
        });
        if !ack.accepted {
            return Err(ack.error.unwrap());
        }
        let request = shared.lock().unwrap().parameter_write(handle, &value, 0.)?;
        kernel.call("synthetic", request).wait().unwrap().unwrap();
        Ok(())
    };
    write(&format!("{binding}#stop:1:color"), json!("#FF800080")).unwrap();
    write(&format!("{binding}#stop:1:position"), json!(40)).unwrap();
    write(&format!("{binding}#stop:0:color"), json!([0., 0., 1., 1.])).unwrap();
    assert_eq!(stops(), [(0., "0000FFFF".into()), (0.4, "FF800080".into())]);
    assert!(write(&format!("{binding}#stop:2:color"), json!("#FFFFFF")).is_err(), "no such stop");
    assert!(write(&format!("{binding}#stop:0:name"), json!("#FFFFFF")).is_err(), "no such field");
    assert!(write(&format!("{binding}#stop:0:color"), json!("blue")).is_err(), "no colour");
    let mut act = |intent: Value| {
        let p = projection();
        send(HostOperation::Command {
            command: "panel.effect-controls".into(),
            args: json!({"documentId":p["documentId"],"revision":p["revision"],"layer":"a","intent":intent}),
        })
    };
    let intent = |action: &str| json!({"type":"stops","id":id,"action":action});
    assert!(act(intent("reverse")).accepted);
    assert_eq!(stops(), [(1., "0000FFFF".into()), (0.6, "FF800080".into())]);
    assert!(act(intent("distribute")).accepted);
    assert_eq!(stops(), [(1., "0000FFFF".into()), (0., "FF800080".into())]);
    let mut remove = intent("remove");
    remove["index"] = json!(0);
    assert!(!act(remove.clone()).accepted, "a ramp keeps two");
    let mut preset = intent("preset");
    preset["preset"] = json!("Sunset");
    assert!(act(preset.clone()).accepted);
    assert_eq!(stops().len(), 4);
    preset["preset"] = json!("Nothing");
    assert!(!act(preset).accepted);
    assert!(act(remove).accepted);
    assert_eq!(stops().len(), 3);
    // The layer's brightness needs no ends.
    let shape = {
        let mut backend = shared.lock().unwrap();
        backend.sync().unwrap();
        let effect = effect(&kernel)["id"].as_str().unwrap().to_owned();
        backend
            .model
            .as_mut()
            .unwrap()
            .set(
                Caller::native(),
                pm_panel_inspector::Binding::Property(pm_panel_inspector::PropertyId::new(
                    "a",
                    format!("{effect}.rampShape"),
                )),
                pm_model::Value::Number(5.),
                0.,
            )
            .unwrap()
    };
    kernel.call("synthetic", shape).wait().unwrap().unwrap();
    let all = keys(&projection());
    assert!(!all.iter().any(|k| k.starts_with("point ")), "{all:?}");
    assert!(all.contains(&"stops".into()) && all.contains(&"rampShape".into()));
    actor.shutdown();
}

/// What the kernel need not run (collapsing an effect, opening its More) is
/// answered with the projection it changed: the panel adopts only an
/// acknowledged projection, so a bare reply left Effect Controls unchanged.
#[test]
fn a_ui_only_effect_controls_intent_is_answered_with_its_projection() {
    use pm_surface::host_api::{HOST_API_VERSION, HostOperation, HostRequest};
    use pm_surface::host_data::KernelData;
    let (actor, mut backend) = setup();
    let kernel = actor.handle();
    let request = backend
        .model
        .as_mut()
        .unwrap()
        .add_effect_at(Caller::native(), "a", "gradient", 0.)
        .unwrap();
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    let id = effect(&kernel)["id"].as_str().unwrap().to_owned();
    let first = backend.projection().unwrap();
    let identity = backend.identity.clone();
    let mut service = data::Data(std::sync::Arc::new(std::sync::Mutex::new(backend)));
    let mut send = |request_id: u64, intent: Value| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        service
            .enqueue(
                HostRequest {
                    version: HOST_API_VERSION,
                    realm: identity.realm.clone(),
                    generation: identity.generation,
                    project: identity.project.clone(),
                    request_id,
                    expected_revision: kernel.published("synthetic").unwrap().revision(),
                    expected_state_revision: None,
                    operation: HostOperation::Command {
                        command: "panel.effect-controls".into(),
                        args: json!({"documentId":first["documentId"],"revision":first["revision"],"layer":"a","intent":intent}),
                    },
                },
                tx,
            )
            .unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap()
    };
    let ack = send(1, json!({"type":"disclose","id":id,"open":false}));
    assert!(ack.accepted, "{:?}", ack.error);
    let value = ack.value.expect("a projection");
    let header = value["rows"]
        .as_array()
        .expect("a projection, not a bare reply")
        .iter()
        .find(|r| r["kind"] == "effect")
        .unwrap();
    assert_eq!(header["expanded"], false, "the reply shows it collapsed");
}

#[test]
fn words_effect_browser_adds_to_selected_layers_in_one_named_undo_step() {
    use pm_surface::host_api::{EditCommand, HOST_API_VERSION, HostOperation, HostRequest};
    use pm_surface::host_data::KernelData;
    let (actor, backend) = setup_project(|project| {
        let mut other = project["layers"][0].clone();
        other["id"] = json!("b");
        project["layers"].as_array_mut().unwrap().push(other);
    });
    let kernel = actor.handle();
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                pm_kernel::SelectionCall::Layers {
                    ids: vec!["a".into(), "b".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let before = kernel.published("synthetic").unwrap();
    let identity = backend.identity.clone();
    let mut service = data::Data(std::sync::Arc::new(std::sync::Mutex::new(backend)));
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    service
        .enqueue(
            HostRequest {
                version: HOST_API_VERSION,
                realm: identity.realm,
                generation: identity.generation,
                project: identity.project,
                request_id: 1,
                expected_revision: before.revision(),
                expected_state_revision: None,
                operation: HostOperation::Edit {
                    label: "Add Gradient".into(),
                    commands: vec![EditCommand {
                        command: "effect.add".into(),
                        args: json!({"target":"a","definition":"gradient"}),
                    }],
                },
            },
            tx,
        )
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let after = loop {
        let after = kernel.published("synthetic").unwrap();
        if after.revision() > before.revision() {
            break after;
        }
        if let Ok(ack) = rx.try_recv() {
            assert!(ack.accepted, "{:?}", ack.error);
        }
        assert!(std::time::Instant::now() < deadline, "the Effects edit did not reach the kernel");
        std::thread::sleep(std::time::Duration::from_millis(2));
    };
    assert_eq!(after.history.undo_label.as_deref(), Some("Add Gradient"));
    let root = after.snapshot.root().unwrap();
    for id in ["a", "b"] {
        let layer = pm_kernel::model::find_layer(root, id).unwrap();
        let fx = pm_kernel::model::layer_at(root, &layer).unwrap().get("fx").unwrap().to_value();
        assert_eq!(data::wire(&fx)[0]["type"], "gradient", "effect on {id}");
    }
}
