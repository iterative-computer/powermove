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

/// v1–3's `showLayerNumbers` (and v4 `timeline.chrome`): numbers show once
/// the workspace says true, and go again when the extension leaves.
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
    numbered(&panels, false);
    let graph = graph_of(
        "export function activate({ timeline }) { timeline.chrome({ showLayerNumbers: true }); }
        export const view = () => jsx('text', { children: 'Numbers on' });",
    );
    finish(panels.mount_extension("numbers-on", &graph, None).unwrap());
    chrome_when(&actor, Some(&panels), |c| c["timeline"]["showLayerNumbers"] == true);
    republish(&panels);
    numbered(&panels, true);
    panels.unmount_extension("numbers-on");
    chrome_when(&actor, Some(&panels), |c| c["timeline"].get("showLayerNumbers").is_none());
    republish(&panels);
    numbered(&panels, false);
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

/// A frame drawn while the canvas still showed Layers kept that mode in the
/// panel's own model, and the next intent (the timeline taking the keyboard
/// on a click or a drop) wrote it back over the Tracks just chosen.
#[test]
fn a_canvas_a_mode_behind_never_undoes_the_mode_chosen() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("timeline").unwrap());
    let published = || actor.handle().published("synthetic").unwrap();
    let mut canvas = pm_panel_timeline::TimelineModel::default();
    canvas.sync(&published());
    let canvas = std::sync::Arc::new(canvas);
    assert_eq!(canvas.mode, pm_panel_timeline::TimelineMode::Layers);
    panels.update_timeline_outline(canvas, false);
    finish(panels.timeline_action(json!({"type":"mode","mode":"Tracks"})).unwrap());
    for (_, ticket) in panels.publish() {
        finish(ticket.unwrap());
    }
    finish(panels.timeline_action(json!({"type":"panelFocus","focused":true})).unwrap());
    assert_eq!(
        published().ui_state.timeline.get("mode").and_then(pm_model::Value::as_str),
        Some("tracks")
    );
    panels.close();
    actor.shutdown();
}

#[test]
fn compact_timeline_columns_follow_the_model_without_document_edits() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("timeline").unwrap());
    let published = || actor.handle().published("synthetic").unwrap();
    let before = published().snapshot.revision;
    let mut model = pm_panel_timeline::TimelineModel::default();
    model.sync(&published());
    let count = model.rows().len();
    assert!(count > 0);
    finish(panels.timeline_action(json!({"type":"columns","columns":["visibility", "matte"]})).unwrap());
    model.sync(&published());
    assert_eq!(model.rows().len(), count);
    assert_eq!(model.visible_columns, Some(vec!["visibility".into(), "matte".into()]));
    finish(panels.timeline_action(json!({"type":"columns","columns":null})).unwrap());
    model.sync(&published());
    assert!(model.visible_columns.is_none());
    assert_eq!(model.rows().len(), count);
    assert_eq!(published().snapshot.revision, before);
    panels.close();
    actor.shutdown();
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
    let num = |node: &pm_model::Node| match node.kind() {
        pm_model::NodeKind::Number(n) => Some(*n),
        _ => None,
    };
    assert_eq!(
        num(&index.channel("a", "position.x").unwrap().value),
        Some(123.25)
    );
    assert_eq!(
        num(&index.channel("a", "position.y").unwrap().value),
        Some(180.)
    );
}

#[test]
fn position_scrubs_move_selected_layers_together_from_either_panel() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let layer = |id: &str, y: f64, locked: bool| {
        json!({"id":id,"name":id,"type":"shape","from":0,"dur":10,"on":true,"lock":locked,
            "separateDimensions":true,"p":{"position.x":{"v":320,"kf":[]},"position.y":{"v":y,"kf":[]}},
            "d":{"w":40,"h":40},"fx":[]})
    };
    let mut animated = layer("d", 347., false);
    animated["p"]["position.y"]["kf"] = json!([{"i":"first","t":0,"v":347.},{"i":"last","t":2,"v":400.}]);
    let project = json!({"id":"synthetic","name":"Synthetic","compId":"c","w":640,"h":360,
        "fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[
            layer("a",41.,false),layer("b",127.,false),layer("c",213.,false),animated,
            layer("locked",250.,true),layer("outside",300.,false)]});
    kernel
        .open(
            "synthetic",
            OpenSource::Untitled(pm_model::json::parse(&project.to_string()).unwrap()),
        )
        .wait()
        .unwrap()
        .unwrap();
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: ["a", "b", "c", "d", "locked"].map(String::from).to_vec(),
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("timeline").unwrap());
    finish(panels.mount("inspector").unwrap());
    finish(
        panels
            .timeline_action(json!({"type":"keyDown","event":{"key":"p"}}))
            .unwrap(),
    );
    for (_, ticket) in panels.publish() {
        finish(ticket.unwrap());
    }
    let publications = panels.take_publications();
    let positions = || {
        let p = kernel.published("synthetic").unwrap();
        let mut mirror = pm_kernel::QueryMirror::new(&p);
        ["a", "b", "c", "d", "locked", "outside"].map(|id| {
            mirror
                .queries()
                .evaluate(None, id, "position.y", 0.)
                .unwrap()
                .as_f64()
                .unwrap()
        })
    };
    let before = kernel.published("synthetic").unwrap().history.entries;
    for (panel, start, commit) in [
        ("timeline", 127., true),
        ("timeline", 41., false),
        ("inspector", 41., true),
    ] {
        let publication = publications
            .iter()
            .rev()
            .find(|p| p.panel == panel)
            .unwrap();
        let binding = publication
            .surface
            .nodes()
            .values()
            .find(|node| node.props.get("value").and_then(Value::as_f64) == Some(start))
            .unwrap_or_else(|| panic!("no {panel} field at {start}"))
            .props["binding"]
            .as_str()
            .unwrap();
        let pm_kernel::Reply::Gesture(gesture) = panels
            .scrub_begin(panel, None)
            .unwrap()
            .wait()
            .unwrap()
            .unwrap()
            .reply
        else {
            panic!("no gesture")
        };
        for delta in [25., -10.] {
            panels
                .scrub_step(panel, binding, gesture, json!(start + delta))
                .unwrap()
                .wait()
                .unwrap()
                .unwrap();
            assert_eq!(
                positions(),
                [41. + delta, 127. + delta, 213. + delta, 347. + delta, 250., 300.],
                "{panel}"
            );
        }
        panels
            .scrub_finish(panel, gesture, commit)
            .unwrap()
            .wait()
            .unwrap()
            .unwrap();
        if commit {
            assert_eq!(positions(), [31., 117., 203., 337., 250., 300.]);
            assert_eq!(
                kernel.published("synthetic").unwrap().history.entries,
                before + 1
            );
            kernel
                .call(
                    "synthetic",
                    Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
                )
                .wait()
                .unwrap()
                .unwrap();
        }
        assert_eq!(positions(), [41., 127., 213., 347., 250., 300.]);
    }
}

#[test]
fn expanding_a_group_with_3d_code_controls_publishes_its_whole_outline() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let project = pm_model::json::parse(r##"{
        "id":"synthetic","name":"Controls","w":640,"h":360,"fps":30,"dur":5,"assets":{},"comps":{},
        "layers":[
            {"id":"g","type":"group","name":"Group","from":0,"dur":5,"on":true,"collapsed":true,
             "p":{"opacity":{"v":100,"kf":[]}},"d":{},"fx":[],
             "smartControls":[{"layer":"a","path":"code.tint","label":"Tint"},
                              {"layer":"a","path":"code.width","label":"Width"}]},
            {"id":"a","group":"g","type":"extension","name":"Outline","from":0,"dur":5,"on":true,
             "p":{},"fx":[],"d":{"definition":"powermove.3d.object","data":{"object":{"source":{"code":"tint=#ff8800\nwidth=4\nbox(width,1,1,{color:tint})"},"code":{"p":{
                 "tint":{"v":"#ff8800","kf":[]},"width":{"v":4,"kf":[]}
             }}}}}},
            {"id":"b","type":"shape","name":"Below","from":0,"dur":5,"on":true,"p":{},"d":{},"fx":[]}
        ]
    }"##).unwrap();
    let kernel = actor.handle();
    kernel.open("synthetic", OpenSource::Untitled(project)).wait().unwrap().unwrap();
    select_layer(&kernel, "g");
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("timeline").unwrap());
    panels.take_publications();

    let mut canvas = pm_panel_timeline::TimelineModel::default();
    canvas.sync(&kernel.published("synthetic").unwrap());
    for open in [true, false, true] {
        canvas.toggle_disclosure("g").unwrap();
        let ids = canvas.rows().iter()
            .map(|r| pm_panel_timeline::v4::row_id(&r.id))
            .collect::<Vec<_>>();
        assert_eq!(ids.iter().any(|id| id.contains("code.tint")), open);
        assert!(panels.update_timeline_outline(std::sync::Arc::new(canvas.clone()), true));
        let panel = publication(&panels, |p| {
            p.panel == "timeline" && has(p, "id", r#"timeline:row:["layer","a"]"#) == open
        });
        let nodes = panel.surface.nodes();
        for id in &ids {
            assert!(nodes.values().any(|node| node.props.get("metadata")
                .and_then(|m| m.get("nativeRow")).and_then(Value::as_str) == Some(id)), "{id}");
        }
        if open {
            assert!(has(&panel, "label", "Tint, #ff8800"));
            assert!(has(&panel, "label", "Width, 4"));
        }
    }
    panels.close();
    actor.shutdown();
}
