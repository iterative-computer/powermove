//! Real bundled v4 entry + V8 worker + kernel actor, using synthetic documents.
use super::*;

#[test]
fn native_timeline_gestures_run_in_bundled_worker_and_dispose_cancels_preview() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("timeline").unwrap());
    finish(
        panels
            .timeline_action(json!({"type":"beginDrag","kind":"layers","ids":["a"]}))
            .unwrap(),
    );
    finish(
        panels
            .timeline_action(json!({"type":"drag","timeDelta":2.}))
            .unwrap(),
    );
    let moved = actor.handle().published("synthetic").unwrap();
    assert_eq!(
        pm_panel_timeline::TimelineIndex::from_snapshot(&moved.snapshot)
            .layer("a")
            .unwrap()
            .from,
        2.
    );
    finish(panels.timeline_action(json!({"type":"dispose"})).unwrap());
    let restored = actor.handle().published("synthetic").unwrap();
    assert_eq!(
        pm_panel_timeline::TimelineIndex::from_snapshot(&restored.snapshot)
            .layer("a")
            .unwrap()
            .from,
        0.
    );
}

#[test]
fn timeline_action_ack_waits_for_native_effect_reply_and_propagates_failure() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("timeline").unwrap());
    let ticket = panels.timeline_action(json!({"type":"play"})).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let request = loop {
        assert!(
            ticket.try_take().is_none(),
            "effect acknowledged before native reply"
        );
        if let Some(request) = panels
            .take_platform_requests()
            .into_iter()
            .find(|r| r.operation == "timeline.effect")
        {
            break request;
        }
        assert!(Instant::now() < deadline, "no platform effect");
        thread::sleep(Duration::from_millis(1));
    };
    assert_ne!(request.id, 0);
    assert_eq!(request.input, json!({"kind":"command","name":"play"}));
    panels.platform_reply(request.id, Err("synthetic transport refused".into()));
    let result = loop {
        if let Some(result) = ticket.try_take() {
            break result;
        }
        assert!(Instant::now() < deadline, "no effect rejection");
        thread::sleep(Duration::from_millis(1));
    };
    assert!(format!("{result:?}").contains("synthetic transport refused"));
}

#[test]
fn joined_position_projection_and_selection_keep_all_subframe_key_identities() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("timeline").unwrap());
    finish(
        panels
            .timeline_action(json!({"type":"separateDimensions","layer":"a","separate":false}))
            .unwrap(),
    );
    finish(
        panels
            .timeline_action(json!({"type":"keyToggle","layer":"a","path":"position"}))
            .unwrap(),
    );
    for (_, ticket) in panels.publish() {
        finish(ticket.unwrap());
    }
    let publication = panels
        .take_publications()
        .into_iter()
        .find(|p| p.panel == "timeline")
        .unwrap();
    let index = pm_panel_timeline::TimelineIndex::from_snapshot(
        &actor.handle().published("synthetic").unwrap().snapshot,
    );
    let keys: Vec<_> = ["position.x", "position.y"]
        .iter()
        .flat_map(|path| index.channel("a", path).unwrap().keys.iter())
        .collect();
    assert_eq!(keys.len(), 2, "coincident axes keep distinct stored ids");
    assert_ne!(keys[0].id, keys[1].id);
    finish(
        panels
            .timeline_key("a", "position", &keys[0].id, false)
            .unwrap(),
    );
    let published = actor.handle().published("synthetic").unwrap();
    assert_eq!(published.selection.keys().len(), 2);
    for value in [320., 180.] {
        assert!(
            publication.surface.nodes().values().any(|n| {
                n.props.get("id").and_then(Value::as_str)
                    .is_some_and(|id| id.starts_with("timeline:value:"))
                    && n.props.get("value").and_then(Value::as_f64) == Some(value)
            }),
            "joined position exposes native numeric value {value}"
        );
    }
}

#[test]
/// The empty composition's Import… and its other buttons reach the app as
/// its own commands (Import… was refused as an unavailable effect).
fn timeline_empty_state_buttons_run_the_apps_commands() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("timeline").unwrap());
    for (action, name) in [
        (json!({"type":"import"}), "import"),
        (json!({"type":"run","command":"newText"}), "newText"),
    ] {
        let _ticket = panels.timeline_action(action).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let request = loop {
            if let Some(r) = panels
                .take_platform_requests()
                .into_iter()
                .find(|r| r.operation == "timeline.effect")
            {
                break r;
            }
            assert!(Instant::now() < deadline, "no request for {name}");
            thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(request.input, json!({"kind":"command","name":name}));
        // The app ran it: the action is done.
        panels.platform_reply(request.id, Ok(Value::Null));
    }
}

fn library_source() -> Value {
    let point = |t: f64, v: f64| json!({"t":t,"v":v,"inInterp":"bezier","outInterp":"bezier","inEase":{"speed":0,"influence":33},"outEase":{"speed":0,"influence":33}});
    json!({"version":1,"active":"group","groups":[{"id":"group","name":"Authored Group","presets":[{"id":"preset","name":"Authored Curve","color":"#123456","curve":{"points":[point(0.,0.),point(1.,1.)]},"future":{"retain":true}}]}],"futureLibrary":{"retain":[1,2,3]}})
}
fn library_action(panels: &Builtins, actor: &KernelActor, mut input: Value) -> Ticket<Evaluation> {
    input["type"] = json!("easingLibrary");
    input["stateRevision"] = json!(actor.handle().state().revision.to_string());
    panels.timeline_action(input).unwrap()
}
#[test]
fn easing_service_edits_publish_with_exact_before_images_in_kernel_settings() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("timeline").unwrap());
    let source = library_source();
    finish(library_action(
        &panels,
        &actor,
        json!({"action":"import","source":source}),
    ));
    // Compare exact values at the kernel boundary; JavaScript has one Number type.
    let source = data::wire(&actor.handle().state().settings[crate::timeline_easing::STORAGE])
        [pm_services::surfaces::easing::STORAGE_KEY]
        .clone();
    let revision = actor.handle().published("synthetic").unwrap().revision();
    finish(library_action(
        &panels,
        &actor,
        json!({"action":"rename","id":"preset","name":"Renamed"}),
    ));
    let state = actor.handle().state();
    let current = data::wire(&state.settings[crate::timeline_easing::STORAGE])
        [pm_services::surfaces::easing::STORAGE_KEY]
        .clone();
    let archives = data::wire(&state.settings[crate::timeline_easing::STORAGE])
        [crate::timeline_easing::ARCHIVES]
        .clone();
    assert_eq!(archives, json!([source]));
    assert_eq!(current["futureLibrary"], source["futureLibrary"]);
    assert_eq!(
        current["groups"][0]["presets"][0]["future"],
        source["groups"][0]["presets"][0]["future"]
    );
    assert_eq!(current["groups"][0]["presets"][0]["name"], "Renamed");
    finish(library_action(
        &panels,
        &actor,
        json!({"action":"archive","id":"preset"}),
    ));
    let state = actor.handle().state();
    assert_eq!(
        data::wire(&state.settings[crate::timeline_easing::STORAGE])
            [crate::timeline_easing::ARCHIVES]
            .clone(),
        json!([source, current])
    );
    assert_eq!(
        actor.handle().published("synthetic").unwrap().revision(),
        revision,
        "library is not document history"
    );
    let inspected = finish(panels.timeline_easing_library().unwrap());
    let inspected: Value = serde_json::from_str(&inspected.value).unwrap();
    assert_eq!(
        inspected["stateRevision"],
        actor.handle().state().revision.to_string()
    );
}

#[test]
fn stale_and_malformed_easing_libraries_refuse_without_replacing_source_or_archive() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("timeline").unwrap());
    finish(library_action(
        &panels,
        &actor,
        json!({"action":"import","source":library_source()}),
    ));
    let state = actor.handle().state();
    let before = data::wire(&state.settings[crate::timeline_easing::STORAGE])
        [pm_services::surfaces::easing::STORAGE_KEY]
        .clone();
    let archives = data::wire(&state.settings[crate::timeline_easing::STORAGE])
        [crate::timeline_easing::ARCHIVES]
        .clone();
    for input in [
        json!({"type":"easingLibrary","action":"rename","id":"preset","name":"stale","stateRevision":"0"}),
        json!({"type":"easingLibrary","action":"import","source":{"version":99},"ids":[],"stateRevision":state.revision.to_string()}),
    ] {
        let ticket = panels.timeline_action(input).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(result) = ticket.try_take() {
                assert!(result.is_err());
                break;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
    }
    let state = actor.handle().state();
    assert_eq!(
        data::wire(&state.settings[crate::timeline_easing::STORAGE])
            [pm_services::surfaces::easing::STORAGE_KEY]
            .clone(),
        before
    );
    assert_eq!(
        data::wire(&state.settings[crate::timeline_easing::STORAGE])
            [crate::timeline_easing::ARCHIVES]
            .clone(),
        archives
    );
}

#[test]
fn easing_library_actions_share_service_validation_and_never_drop_prior_versions() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("timeline").unwrap());
    finish(library_action(
        &panels,
        &actor,
        json!({"action":"import","source":library_source()}),
    ));
    let curve = library_source()["groups"][0]["presets"][0]["curve"].clone();
    let mut versions = Vec::new();
    for input in [
        json!({"action":"addGroup","id":"destination","name":"Destination"}),
        json!({"action":"save","group":"destination","id":"saved","name":"Saved","curve":curve}),
        json!({"action":"duplicate","id":"preset","newId":"copy","name":"Copy"}),
        json!({"action":"color","id":"copy","color":"#aabbcc"}),
        json!({"action":"move","id":"copy","group":"destination","before":"saved"}),
        json!({"action":"import","source":library_source(),"ids":["import-group","import-preset"]}),
    ] {
        let state = actor.handle().state();
        versions.push(
            data::wire(&state.settings[crate::timeline_easing::STORAGE])
                [pm_services::surfaces::easing::STORAGE_KEY]
                .clone(),
        );
        finish(library_action(&panels, &actor, input));
        let state = actor.handle().state();
        let stored = data::wire(&state.settings[crate::timeline_easing::STORAGE]);
        assert_eq!(stored[crate::timeline_easing::ARCHIVES], json!(versions));
        pm_services::surfaces::easing::Library::read(
            stored[pm_services::surfaces::easing::STORAGE_KEY].clone(),
        )
        .unwrap();
    }
    let state = actor.handle().state();
    let source = &data::wire(&state.settings[crate::timeline_easing::STORAGE])
        [pm_services::surfaces::easing::STORAGE_KEY];
    assert_eq!(source["groups"].as_array().unwrap().len(), 3);
    let destination = source["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "destination")
        .unwrap();
    assert_eq!(destination["presets"][0]["id"], "copy");
    assert_eq!(destination["presets"][0]["color"], "#aabbcc");
}

/// v1–3's `showLayerNumbers` (and v4 `timeline.chrome`): numbers show until
/// the workspace says false, and come back when the extension leaves.
#[test]
fn layer_numbers_follow_the_workspace_chrome() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("timeline").unwrap());
    // The app republishes its panels on each kernel publication.
    let republish = |panels: &Builtins| {
        for (_, ticket) in panels.publish() {
            finish(ticket.unwrap());
        }
    };
    let numbered = |panels: &Builtins, want: bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let shown = panels
                .take_publications()
                .into_iter()
                .rev()
                .find(|p| p.panel == "timeline")
                .map(|p| p.surface.nodes().values().any(|n| n.text == "01"));
            if shown == Some(want) {
                return;
            }
            assert!(Instant::now() < deadline, "layer number shown != {want}");
            thread::sleep(Duration::from_millis(2));
        }
    };
    numbered(&panels, true);
    let graph = graph_of(
        "export function activate({ timeline }) { timeline.chrome({ showLayerNumbers: false }); }
        export const view = () => jsx('text', { children: 'Numbers off' });",
    );
    finish(panels.mount_extension("numbers-off", &graph, None).unwrap());
    chrome_when(&actor, |c| c["timeline"]["showLayerNumbers"] == false);
    republish(&panels);
    numbered(&panels, false);
    panels.unmount_extension("numbers-off");
    chrome_when(&actor, |c| c["timeline"].get("showLayerNumbers").is_none());
    republish(&panels);
    numbered(&panels, true);
    panels.close();
    actor.shutdown();
}

/// v1–3's `timeline.graph = shown` (the compat service sends this intent):
/// the timeline panel's view is shown or hidden as asked, never toggled, and
/// a combined view stays combined.
#[test]
fn the_graph_intent_sets_the_panels_view_as_asked() {
    use pm_panel_timeline::GraphDisplay::{Combined, DopeSheet, Graph};
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("timeline").unwrap());
    let view = |panels: &Builtins| {
        let entry = panels.broker.entry("timeline").unwrap();
        let entry = entry.lock().unwrap();
        let backend = entry.backend.lock().unwrap();
        backend
            .native
            .timeline
            .as_ref()
            .unwrap()
            .model
            .graph_display
    };
    let ask = |intent: Value| {
        finish(panels.timeline_action(intent).unwrap());
        view(&panels)
    };
    assert_eq!(ask(json!({"type":"graph","shown":true})), Graph);
    assert_eq!(ask(json!({"type":"graph","shown":true})), Graph);
    assert_eq!(ask(json!({"type":"graph","shown":false})), DopeSheet);
    assert_eq!(ask(json!({"type":"graph","shown":false})), DopeSheet);
    assert_eq!(ask(json!({"type":"view","view":"Combined"})), Combined);
    assert_eq!(ask(json!({"type":"graph","shown":true})), Combined);
}

#[test]
fn timeline_axis_value_typing_changes_only_that_axis() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("timeline").unwrap());
    finish(
        panels
            .timeline_action(json!({"type":"propertyEdit","layer":"a","path":"position.x"}))
            .unwrap(),
    );
    finish(
        panels
            .timeline_action(json!({"type":"editDone","value":"123.25"}))
            .unwrap(),
    );
    let p = actor.handle().published("synthetic").unwrap();
    let index = pm_panel_timeline::TimelineIndex::from_snapshot(&p.snapshot);
    assert_eq!(
        index.channel("a", "position.x").unwrap().value.as_f64(),
        Some(123.25)
    );
    assert_eq!(
        index.channel("a", "position.y").unwrap().value.as_f64(),
        Some(180.)
    );
}

/// The header's tool picker shows the tool the editor reports in its facts,
/// lit while it is not Selection, and a picked row runs the app's own
/// `timeline.tool:*` command (the keys' and Timeline ▸ Tools' route).
#[test]
fn the_header_tool_picker_follows_the_tool_and_runs_the_tool_command() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("timeline").unwrap());
    let picker = |panels: &mut Builtins, tool: &str| {
        panels.update_facts(json!({"time":0,"playing":false,"stage":[640.,360.],"editTool":tool}));
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            for (_, ticket) in panels.publish() {
                finish(ticket.unwrap());
            }
            let found = panels.take_publications().into_iter().rev().find_map(|p| {
                let nodes = p.surface.nodes();
                let picker = nodes
                    .values()
                    .find(|n| n.props.get("id").is_some_and(|id| id == "timeline:tool"))?
                    .clone();
                let glyphs: Vec<String> = picker
                    .children
                    .iter()
                    .filter_map(|child| nodes.get(child))
                    .filter_map(|n| n.props["metadata"]["symbol"].as_str().map(str::to_owned))
                    .collect();
                Some((picker, glyphs))
            });
            if let Some((picker, glyphs)) = found
                && picker.props["metadata"]["editTool"] == tool
            {
                return (picker, glyphs);
            }
            assert!(Instant::now() < deadline, "the picker never showed {tool}");
            thread::sleep(Duration::from_millis(5));
        }
    };
    let (split, glyphs) = picker(&mut panels, "split");
    assert_eq!(glyphs, ["timeline.blade", "chevron.up.chevron.down"]);
    assert_eq!(
        split.props["style"]["background"]["token"],
        "colors.accent_wash"
    );
    assert_eq!(split.props["title"], "Split Tool (C)");
    let (selection, glyphs) = picker(&mut panels, "selection");
    assert_eq!(glyphs, ["cursorarrow", "chevron.up.chevron.down"]);
    assert!(selection.props["style"].get("background").is_none());
    let (roll, glyphs) = picker(&mut panels, "roll");
    assert_eq!(glyphs[0], "timeline.trim");
    assert_eq!(
        roll.props["style"]["background"]["token"],
        "colors.accent_wash"
    );

    let ticket = panels
        .timeline_action(json!({"type":"tool","tool":"split"}))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let request = loop {
        if let Some(request) = panels
            .take_platform_requests()
            .into_iter()
            .find(|r| r.operation == "timeline.effect")
        {
            break request;
        }
        assert!(Instant::now() < deadline, "no platform effect");
        thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(
        request.input,
        json!({"kind":"command","name":"timeline.tool:split"})
    );
    panels.platform_reply(request.id, Ok(Value::Null));
    finish(ticket);
    panels.close();
    actor.shutdown();
}
