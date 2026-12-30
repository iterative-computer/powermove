use super::*;
use pm_kernel::{
    Call, Command, WriteBody,
    commands::vector::{PathEdit, VectorCommand},
};
use pm_panel_inspector::Inspector;

fn setup() -> KernelActor {
    let actor = KernelActor::spawn(KernelConfig::default());
    let geometry = json!({"contours":[{"closed":false,"points":[
        {"id":"p1","x":2,"y":4,"mirroring":"none","cornerRadius":0},
        {"id":"p2","x":8,"y":4,"mirroring":"angle","cornerRadius":5}
    ]}]});
    let project = json!({
        "id":"synthetic","compId":"root","name":"Vector inspector","w":320,"h":180,"fps":30,"dur":5,
        "bg":"#000000","assets":{},"comps":{},"layers":[
            {"id":"a","type":"shape","name":"Path","from":0,"dur":5,"on":true,
                "p":{"opacity":{"v":100,"kf":[]}},"fx":[],
                "d":{"shape":"path","paths":[{"id":"p","name":"Outline","p":{
                    "path":{"v":geometry,"kf":[]},
                    "fillEnabled":{"v":false,"kf":[]},"strokeWidth":{"v":6,"kf":[]},
                    "stroke":{"v":"#abcdef","kf":[]},"strokeOpacity":{"v":100,"kf":[]}
                }}],"shapeAnimators":[
                    {"id":"repeat","kind":"repeater","copies":4,"x":40,"y":0,"rotation":0,
                     "scale":100,"fadeStart":100,"fadeEnd":15,"delayFrames":2}
                ]}},
            {"id":"svg","type":"group","name":"Linked","from":0,"dur":5,"on":true,
                "d":{"svgSource":{"path":"mark.svg","contentHash":"synthetic"},"importNotes":["Skipped a feature."]}}
        ],
    });
    actor
        .handle()
        .open(
            "synthetic",
            OpenSource::Untitled(data::model(&project).unwrap()),
        )
        .wait()
        .unwrap()
        .unwrap();
    select_layer(&actor.handle(), "a");
    actor
}

fn section<'a>(snapshot: &'a Value, id: &str) -> &'a Value {
    snapshot["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|section| section["id"] == id)
        .unwrap()
}

#[test]
fn vector_panels_point_position_keys_whole_path_and_multi_edit_is_atomic() {
    let actor = setup();
    let kernel = actor.handle();
    let mut inspector = Inspector::new(kernel.published("synthetic").unwrap(), Default::default());
    let mut properties = properties::Properties::default();
    properties.vector_selection(&json!({"layer":"a","path":"p","points":[]}));
    let unselected = properties.snapshot(&mut inspector, 0.5, false).unwrap();
    assert!(
        unselected["sections"]
            .as_array()
            .unwrap()
            .iter()
            .all(|section| section["id"] != "vector-point")
    );
    let edit_selection = json!({"layer":"a","path":"p",
        "matrix":[0,2,-3,0,100,200],"points":[{"contour":0,"id":"p1"},{"contour":0,"id":"p2"}]});
    properties.vector_selection(&edit_selection);
    let snapshot = properties.snapshot(&mut inspector, 0.5, false).unwrap();
    let point = section(&snapshot, "vector-point");
    assert_eq!(point["title"], "2 points selected");
    let pos = &point["rows"][0];
    assert_eq!(pos["id"], "vector-point.position");
    assert_eq!(pos["animation"], "static");
    assert_eq!(pos["control"]["axes"][0]["value"], 88.);
    assert_eq!(pos["control"]["axes"][0]["mixed"], false);
    assert_eq!(pos["control"]["axes"][1]["value"], 204.);
    assert_eq!(pos["control"]["axes"][1]["mixed"], true);
    assert_eq!(point["rows"][1]["control"]["mixed"], true);
    assert_eq!(point["rows"][1]["control"]["kind"], "choice");
    assert_eq!(
        point["rows"][1]["control"]["options"][2]["label"],
        "Angle and length"
    );

    let key = properties
        .intent(
            &mut inspector,
            Caller::native(),
            &json!({"type":"key","row":"vector-point.position","removeAnimation":false}),
            0.5,
        )
        .unwrap()
        .unwrap();
    assert!(
        matches!(&key.call, Call::Transact { body: WriteBody::Commands(commands), .. }
        if matches!(&commands[..], [Command::Vector(VectorCommand::EditPath {
            layer_id, path_id, time, edit: PathEdit::Key
        })] if *time == 0.5 && layer_id == "a" && path_id == "p"))
    );
    kernel.call("synthetic", key).wait().unwrap().unwrap();

    let mut inspector = Inspector::new(kernel.published("synthetic").unwrap(), Default::default());
    let snapshot = properties.snapshot(&mut inspector, 0.5, false).unwrap();
    let pos = &section(&snapshot, "vector-point")["rows"][0];
    assert_eq!(pos["animation"], "key-at-playhead");
    assert_eq!(
        section(&snapshot, "vector-path")["rows"][0]["animation"],
        "key-at-playhead"
    );
    let handle = pos["control"]["axes"][0]["binding"]["handle"]
        .as_str()
        .unwrap();
    let edit = properties
        .write(&mut inspector, Caller::native(), handle, 100.0.into(), 0.5)
        .unwrap();
    assert!(
        matches!(&edit.call, Call::Transact { body: WriteBody::Commands(commands), .. }
        if matches!(&commands[..], [Command::Vector(VectorCommand::EditPath {
            edit: PathEdit::EditPoints(edits), ..
        })] if edits.len() == 2 && edits[0].patch.x == Some(2.) && edits[1].patch.x == Some(8.)
            && edits.iter().all(|edit| edit.patch.y == Some(0.))))
    );
    kernel.call("synthetic", edit).wait().unwrap().unwrap();
    kernel
        .call(
            "synthetic",
            Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
        )
        .wait()
        .unwrap()
        .unwrap();
    let mut inspector = Inspector::new(kernel.published("synthetic").unwrap(), Default::default());
    let after_undo = properties.snapshot(&mut inspector, 0.5, false).unwrap();
    let position = &section(&after_undo, "vector-point")["rows"][0];
    assert_eq!(position["control"]["axes"][0]["value"], 88.);
    assert_eq!(position["animation"], "key-at-playhead");
    assert_eq!(
        section(&after_undo, "vector-path")["vectorDisclosure"]["collapsed"],
        true
    );
    properties
        .intent(
            &mut inspector,
            Caller::native(),
            &json!({
                "type":"collapse","section":"vector-path-positions","collapsed":false,
            }),
            0.5,
        )
        .unwrap();
    let expanded = properties.snapshot(&mut inspector, 0.5, false).unwrap();
    let positions = section(&expanded, "vector-path")["vectorDisclosure"]["rows"]
        .as_array()
        .unwrap();
    assert_eq!(positions.len(), 2);
    assert_eq!(positions[1]["id"], "vector-path.position.0.p2");
    let one_point_handle = positions[1]["control"]["axes"][0]["binding"]["handle"]
        .as_str()
        .unwrap();
    let one_point = properties
        .write(
            &mut inspector,
            Caller::native(),
            one_point_handle,
            100.0.into(),
            0.5,
        )
        .unwrap();
    assert!(
        matches!(&one_point.call, Call::Transact { body: WriteBody::Commands(commands), .. }
        if matches!(&commands[..], [Command::Vector(VectorCommand::EditPath {
            edit: PathEdit::EditPoints(edits), ..
        })] if edits.len() == 1 && edits[0].point_id == "p2"))
    );
    let old_handle = position["control"]["axes"][0]["binding"]["handle"]
        .as_str()
        .unwrap();
    let mut new_selection = edit_selection;
    new_selection["points"] = json!([{"contour":0,"id":"p2"}]);
    properties.vector_selection(&new_selection);
    let snapshot = properties.snapshot(&mut inspector, 0.5, false).unwrap();
    assert_eq!(
        section(&snapshot, "vector-point")["title"],
        "Point 2 of 2"
    );
    assert!(
        properties
            .write(
                &mut inspector,
                Caller::native(),
                old_handle,
                40.0.into(),
                0.5
            )
            .is_err()
    );
}

#[test]
fn vector_panels_show_selected_morph_controls_before_paint() {
    use pm_model::schema::{Codec, PathGeometry};

    let actor = setup();
    let kernel = actor.handle();
    let target = PathGeometry::decode(
        data::model(&json!({
            "contours":[{"closed":true,"points":[
                {"id":"a","x":0,"y":0},{"id":"b","x":10,"y":5},{"id":"c","x":0,"y":10}
            ]}]
        }))
        .unwrap(),
    )
    .unwrap();
    let command = |time, edit| {
        VectorCommand::EditPath {
            layer_id: "a".into(),
            path_id: "p".into(),
            time,
            edit,
        }
        .into()
    };
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                Call::Transact {
                    label: None,
                    expected_revision: None,
                    body: WriteBody::Commands(vec![
                        command(0., PathEdit::Key),
                        command(1., PathEdit::SetMorphGeometry { geometry: target }),
                    ]),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let mut inspector = Inspector::new(kernel.published("synthetic").unwrap(), Default::default());
    let layer = data::wire(&inspector.layer("a").unwrap());
    let key = layer["d"]["paths"][0]["p"]["path"]["kf"][0]["i"]
        .as_str()
        .unwrap();
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                pm_kernel::SelectionCall::LayerKeys(vec![("a".into(), key.into())]),
            ),
        )
        .wait()
        .unwrap()
        .unwrap();

    let mut inspector = Inspector::new(kernel.published("synthetic").unwrap(), Default::default());
    let snapshot = properties::Properties::default()
        .snapshot(&mut inspector, 0.5, false)
        .unwrap();
    let sections: Vec<_> = snapshot["sections"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|section| section["id"].as_str())
        .collect();
    assert!(
        sections
            .windows(3)
            .any(|ids| ids == ["vector-path", "vector-morph", "vector-fill"])
    );
    let matching = &section(&snapshot, "vector-morph")["rows"][2]["control"];
    assert_eq!(matching["kind"], "choice");
    assert_eq!(matching["options"][0]["label"], "Auto (1 point added)");
    assert_eq!(section(&snapshot, "vector-path")["rows"][1]["label"], "Ghosts");
}

#[test]
fn vector_panels_repeater_fade_has_two_independent_scrubs_and_linked_svg_has_no_notes_ui() {
    let actor = setup();
    let kernel = actor.handle();
    let mut inspector = Inspector::new(kernel.published("synthetic").unwrap(), Default::default());
    let mut properties = properties::Properties::default();
    let snapshot = properties.snapshot(&mut inspector, 0., false).unwrap();
    let card = &section(&snapshot, "vector-animators")["vectorAnimators"][0];
    assert_eq!(card["repeater"], true);
    let rows = card["rows"].as_array().unwrap();
    let fade = rows
        .iter()
        .find(|row| row["id"] == "sa.repeat.fade")
        .unwrap();
    let axes = fade["control"]["axes"].as_array().unwrap();
    assert_eq!(axes.len(), 2);
    assert_eq!(
        axes[0]["binding"]["channels"],
        json!(["sa.repeat.fadeStart"])
    );
    assert_eq!(axes[1]["binding"]["channels"], json!(["sa.repeat.fadeEnd"]));
    assert_eq!(axes[0]["value"], 100.);
    assert_eq!(axes[1]["value"], 15.);
    assert!(rows.iter().any(|row| row["id"] == "sa.repeat.delayFrames"));
    let key = properties
        .intent(
            &mut inspector,
            Caller::native(),
            &json!({"type":"key","row":"sa.repeat.fade","removeAnimation":false}),
            0.5,
        )
        .unwrap()
        .unwrap();
    assert!(
        matches!(&key.call, Call::Transact { body: WriteBody::Commands(commands), .. } if commands.len() == 2)
    );

    select_layer(&kernel, "svg");
    let mut inspector = Inspector::new(kernel.published("synthetic").unwrap(), Default::default());
    let snapshot = properties.snapshot(&mut inspector, 0., false).unwrap();
    // A linked SVG lists no Source section, and Animators follow Transform.
    let ids: Vec<_> = snapshot["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|section| section["id"].as_str().unwrap_or_default())
        .collect();
    assert!(!ids.contains(&"vector-source"));
    if let (Some(transform), Some(animators)) = (
        ids.iter().position(|id| *id == "transform"),
        ids.iter().position(|id| *id == "vector-animators"),
    ) {
        assert_eq!(animators, transform + 1, "{ids:?}");
    }
    assert!(!snapshot.to_string().contains("Skipped a feature."));
    assert!(!snapshot.to_string().contains("Import notes"));
    // Update from file is gone from the app: the old action queues nothing.
    let _ = properties.intent(
        &mut inspector,
        Caller::native(),
        &json!({"type":"vector-action","action":"update-svg"}),
        0.,
    );
    assert!(
        !properties
            .commands
            .iter()
            .any(|(name, _)| name == "vector.updateSvg")
    );
}

#[test]
fn vector_panels_controls_build_typed_commands_and_ghosts_stay_view_only() {
    use pm_kernel::commands::vector::{StaggerOrder, VectorStylePatch};
    let actor = setup();
    let kernel = actor.handle();
    let mut inspector = Inspector::new(kernel.published("synthetic").unwrap(), Default::default());
    let mut properties = properties::Properties::default();
    let snapshot = properties.snapshot(&mut inspector, 0., false).unwrap();
    let path = section(&snapshot, "vector-path");
    assert_eq!(path["vectorActions"][1]["id"], "close");
    assert_eq!(path["rows"].as_array().unwrap().len(), 1);
    assert!(
        section(&snapshot, "vector-fill")["rows"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let stroke = section(&snapshot, "vector-stroke");
    assert_eq!(stroke["vectorDisclosure"]["collapsed"], true);
    assert_eq!(stroke["vectorDisclosure"]["rows"][2]["animation"], "static");

    let action =
        |properties: &mut properties::Properties, inspector: &mut Inspector, command, value| {
            properties
                .intent(
                    inspector,
                    Caller::native(),
                    &json!({
                        "type":"vector-action","action":command,"value":value,
                    }),
                    0.,
                )
                .unwrap()
        };
    let vector = |request: Request| {
        let Call::Transact {
            body: WriteBody::Commands(commands),
            ..
        } = request.call
        else {
            panic!("Expected a document transaction");
        };
        let [Command::Vector(command)] = commands.as_slice() else {
            panic!("Expected one Vector command");
        };
        command.clone()
    };
    for (label, expected) in [
        (
            "close",
            PathEdit::SetClosed {
                contour: 0,
                closed: true,
            },
        ),
        ("reverse", PathEdit::Reverse),
        ("outline", PathEdit::OutlineStroke),
    ] {
        let edit = action(&mut properties, &mut inspector, label, Value::Null).unwrap();
        assert!(
            matches!(vector(edit), VectorCommand::EditPath { edit, path_id, .. }
            if edit == expected && path_id == "p")
        );
    }
    let fill = action(&mut properties, &mut inspector, "add-fill", Value::Null).unwrap();
    assert!(matches!(
        vector(fill),
        VectorCommand::SetStyle {
            patch: VectorStylePatch {
                fill_enabled: Some(true),
                ..
            },
            ..
        }
    ));
    let dash = &stroke["vectorDisclosure"]["rows"][0]["control"]["axes"][0]["binding"]["handle"];
    let dash = properties
        .write(
            &mut inspector,
            Caller::native(),
            dash.as_str().unwrap(),
            8.0.into(),
            0.,
        )
        .unwrap();
    assert!(
        matches!(vector(dash), VectorCommand::SetStyle { patch: VectorStylePatch {
        stroke_style: Some(style), .. }, .. } if style.dash_array == Some(vec![8., 0.]))
    );
    assert!(
        properties
            .intent(
                &mut inspector,
                Caller::native(),
                &json!({
                    "type":"set-value","row":"vector-control.ghosts","value":"both",
                }),
                0.
            )
            .unwrap()
            .is_none()
    );
    assert_eq!(
        properties.commands.pop().unwrap(),
        ("vector.setGhosts".into(), vec![json!("a"), json!("both")])
    );

    let add = action(&mut properties, &mut inspector, "menu", json!("add:wiggle")).unwrap();
    assert!(
        matches!(vector(add), VectorCommand::AddAnimator { animator, .. }
        if animator.kind == Some(pm_model::schema::ShapeAnimatorKind::Wiggle))
    );
    let remove = action(
        &mut properties,
        &mut inspector,
        "remove-animator",
        json!("repeat"),
    )
    .unwrap();
    assert!(
        matches!(vector(remove), VectorCommand::RemoveAnimator { animator_id, .. } if animator_id == "repeat")
    );

    select_layer(&kernel, "svg");
    let mut inspector = Inspector::new(kernel.published("synthetic").unwrap(), Default::default());
    properties.snapshot(&mut inspector, 0., false).unwrap();
    assert!(action(&mut properties, &mut inspector, "menu", json!("stagger")).is_none());
    assert!(action(&mut properties, &mut inspector, "stagger.frames", json!(1)).is_none());
    properties
        .intent(
            &mut inspector,
            Caller::native(),
            &json!({
                "type":"set-value","row":"vector-control.stagger.order","value":"random",
            }),
            0.,
        )
        .unwrap();
    assert!(action(&mut properties, &mut inspector, "stagger.seed", json!(4)).is_none());
    let stagger = action(
        &mut properties,
        &mut inspector,
        "apply-stagger",
        Value::Null,
    )
    .unwrap();
    assert!(matches!(vector(stagger), VectorCommand::StaggerChildren {
        layer_id, frames: 3, order: StaggerOrder::Random { seed: 4 }
    } if layer_id == "svg"));
}

#[test]
fn properties_reset_vector_width_to_its_inspector_default() {
    let actor = setup();
    let kernel = actor.handle();
    let mut model = Inspector::new(kernel.published("synthetic").unwrap(), Default::default());
    let mut properties = properties::Properties::default();
    let width = |snapshot: Value| {
        section(&snapshot, "vector-stroke")["rows"].as_array().unwrap().iter()
            .find(|r| r["id"] == "g.p.strokeWidth").unwrap()["control"]["axes"][0]["value"]
            .as_f64().unwrap()
    };
    assert_eq!(width(properties.snapshot(&mut model, 0., false).unwrap()), 6.);
    let request = properties.intent(&mut model, Caller::native(),
        &json!({"type":"row-action","row":"g.p.strokeWidth","action":"reset"}), 0.)
        .unwrap().unwrap();
    let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)), "{:?}", ack.reply);
    model.sync(kernel.published("synthetic").unwrap());
    assert_eq!(width(properties.snapshot(&mut model, 0., false).unwrap()), 0.);
}
