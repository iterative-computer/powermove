use super::*;

/// What an agent writes for a Properties-style panel: `powermove/live` alone.
const PANEL: &str = "import { jsx, jsxs } from 'powermove/jsx-runtime';
    import { Field, KeyButton, PropertySection, useFields, useProject, useSelection, usePlayhead, timecode } from 'powermove/live';
    function Clock() {
        const { time } = usePlayhead();
        const { composition } = useProject();
        return jsx('text', { id: 'clock', children: timecode(time, composition.fps) });
    }
    export function view() {
        const { layer } = useFields();
        const picked = useSelection();
        return jsxs('div', { children: [
            jsx('text', { id: 'name', children: layer ? layer.name + '/' + picked.length : 'Nothing' }),
            jsx(Clock, {}),
            jsx(Field, { row: 'position', axis: 0 }),
            jsx(Field, { row: 'no.such.row' }),
            jsx(KeyButton, { row: 'opacity' }),
            jsx(PropertySection, { id: 'transform' }),
        ] });
    }";

fn said(publication: &Publication, id: &str) -> String {
    let nodes = publication.surface.nodes();
    let node = nodes.values().find(|n| n.props.get("id") == Some(&json!(id))).unwrap();
    std::iter::once(node.text.clone())
        .chain(node.children.iter().map(|child| nodes[child].text.clone()))
        .collect()
}
fn prop(publication: &Publication, id: &str, name: &str) -> Value {
    publication
        .surface
        .nodes()
        .values()
        .find(|n| n.props.get("id") == Some(&json!(id)))
        .and_then(|n| n.props.get(name))
        .cloned()
        .unwrap_or_default()
}

#[test]
fn a_panel_of_live_fields_follows_the_selection_and_edits_it() {
    let actor = actor();
    let kernel = actor.handle();
    let panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    let graph = json!({
        "confined": false,
        "sources": {"powermove:bundle": "export * from './index.tsx';", "index.tsx": PANEL},
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {
                "powermove/jsx-runtime":"runtime:powermove/jsx-runtime",
                "powermove/live":"runtime:powermove/live"
            }
        }
    });
    finish(panels.mount_extension("props", &graph, None).unwrap());
    let empty = publication(&panels, |p| has(p, "id", "clock"));
    assert_eq!(said(&empty, "name"), "Nothing");

    select_layer(&kernel, "a");
    panels.emit_event("selection", &json!({}));
    let on = |p: &Publication, id: &str| has(p, "id", id) && prop(p, id, "disabled") != json!(true);
    let shown = publication(&panels, |p| on(p, "field:position:0") && on(p, "field:opacity:0"));
    assert_eq!(said(&shown, "name"), "Headline/1");
    assert_eq!(said(&shown, "clock"), "0:00:00:00");
    // One axis alone, then both in the whole section.
    assert_eq!(prop(&shown, "field:position:0", "value"), json!(320));
    assert_eq!(prop(&shown, "field:position:1", "value"), json!(180));

    // The field writes the kernel as the Properties panel's own does.
    let handle = prop(&shown, "field:opacity:0", "binding");
    finish(panels.write("props", handle.as_str().unwrap(), json!(42.)).unwrap());
    panels.emit_event("document", &json!({}));
    let faded = publication(&panels, |p| prop(p, "field:opacity:0", "value").as_f64() == Some(42.));

    // Its diamond keys it.
    let nodes = faded.surface.nodes();
    let key = nodes.values().find(|n| n.props.get("id") == Some(&json!("key:opacity"))).unwrap();
    finish(
        panels
            // As the app presses: by its name, so a newer publication is no matter.
            .activate("props", faded.generation, faded.surface.revision(), key.id, Some("key:opacity"), "click", EventDetail::default())
            .unwrap(),
    );
    publication(&panels, |p| {
        p.surface.nodes().values().any(|n| {
            n.props.get("id") == Some(&json!("key:opacity"))
                && n.props.get("attr").is_some_and(|a| a["symbol"] == "diamond.fill")
        })
    });

    panels.emit_event("time", &json!({"time": 1.5, "playing": false}));
    publication(&panels, |p| has(p, "id", "clock") && said(p, "clock") == "0:00:01:15");
    assert!(panels.take_errors().is_empty());
    panels.close();
    actor.shutdown();
}

/// What a whole-window interface needs beside fields: layers' values with
/// their keyframes, the system's menu, and a drag as one Undo step.
const LIST: &str = "import { jsx, jsxs } from 'powermove/jsx-runtime';
    import { gesture, openMenu, useProject, useTool, useValues } from 'powermove/live';
    let chosen = 'none';
    export function view() {
        const { layers } = useProject();
        const { layers: values } = useValues(layers.map((l) => l.id), ['opacity']);
        return jsxs('div', { children: [
            jsx('text', { id: 'values', children: layers.map((l) => l.id + '=' + (values[l.id]?.opacity?.value ?? '?')).join(' ') }),
            jsx('text', { id: 'chosen', children: chosen }),
            jsx('text', { id: 'tool', children: useTool() }),
            jsx('button', { id: 'menu', label: 'Menu', onClick: () => openMenu([
                { label: 'Split', command: 'split' }, '-',
                { label: 'More', items: [{ label: 'Pick', checked: true, run: () => { chosen = 'picked'; } }] },
            ]) }),
            jsx('button', { id: 'drag', label: 'Drag', onClick: async () => {
                const drag = gesture('Fade');
                for (const value of [90, 60, 30]) drag.step({ type: 'set_property', target: 'a', path: 'opacity', value });
                await drag.commit();
            } }),
        ] });
    }";

#[test]
fn a_list_reads_values_opens_a_menu_and_drags_in_one_undo_step() {
    // The app plans typed edits; here only the one this panel makes.
    let _ = crate::EDIT_PLANNER.set(Box::new(|_, _, typed, time, _| {
        Ok(typed
            .iter()
            .map(|c| {
                let (target, path) = (c["target"].as_str().unwrap(), c["path"].as_str().unwrap());
                let set = pm_kernel::commands::properties::SetProperty::new(target, path, c["value"].as_f64().unwrap(), time);
                pm_kernel::PropertyCommand::Set(set).into()
            })
            .collect())
    }));
    let actor = actor();
    let kernel = actor.handle();
    let panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    let graph = json!({
        "confined": false,
        "sources": {"powermove:bundle": "export * from './index.tsx';", "index.tsx": LIST},
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {
                "powermove/jsx-runtime":"runtime:powermove/jsx-runtime",
                "powermove/live":"runtime:powermove/live"
            }
        }
    });
    finish(panels.mount_extension("props", &graph, None).unwrap());
    publication(&panels, |p| has(p, "id", "values") && said(p, "values").contains("a=100"));
    let press = |p: &Publication, name: &str| {
        let nodes = p.surface.nodes();
        let node = nodes.values().find(|n| n.props.get("id") == Some(&json!(name))).unwrap();
        finish(
            panels
                .activate("props", p.generation, p.surface.revision(), node.id, Some(name), "click", EventDetail::default())
                .unwrap(),
        );
    };

    // The tool in hand is followed too: no edit moves when it changes.
    panels.emit_event("tool", &json!({"tool": "toolHand"}));
    let shown = publication(&panels, |p| said(p, "tool") == "hand");

    press(&shown, "menu");
    let request = (0..200)
        .find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            panels.take_platform_requests().into_iter().find(|r| r.operation == "contextMenu")
        })
        .expect("the menu was asked for");
    // Named after its command, so the host shows its key.
    assert_eq!(request.input[0]["id"], "split");
    assert_eq!(request.input[1]["separator"], true);
    let pick = &request.input[2]["children"][0];
    assert_eq!((&pick["label"], &pick["checked"]), (&json!("Pick"), &json!(true)));
    panels.platform_reply(request.id, Ok(pick["id"].clone()));

    press(&shown, "drag");
    // Its last step is what stays, as one Undo step; the values follow it.
    panels.emit_event("document", &json!({}));
    let faded = publication(&panels, |p| {
        panels.emit_event("document", &json!({}));
        has(p, "id", "values") && said(p, "values").contains("a=30")
    });
    assert_eq!(said(&faded, "chosen"), "picked");
    assert_eq!(kernel.published("synthetic").unwrap().history.undo_label.as_deref(), Some("Fade"));
    assert!(panels.take_errors().is_empty());
    panels.close();
    actor.shutdown();
}

/// An export button of an extension's own: `startExport` and `useExports` in
/// its panel, `ctx.exports.run` in its code.
const EXPORTER: &str = "import { jsx, jsxs } from 'powermove/jsx-runtime';
    import { startExport, useExports } from 'powermove/live';
    let exports, ran = 'idle', told = [];
    export function activate(ctx) { exports = ctx.exports; }
    export function view() {
        const [job] = useExports();
        return jsxs('div', { children: [
            jsx('text', { id: 'job', children: job ? job.name + ' ' + job.status + ' ' + Math.round((job.progress?.fraction ?? 1) * 100) : 'none' }),
            jsx('text', { id: 'ran', children: ran + ' ' + told.join(',') }),
            jsx('button', { id: 'gif', label: 'GIF', onClick: () => startExport({ format: 'gif', layers: ['a'] }) }),
            jsx('button', { id: 'film', label: 'Film', onClick: () => {
                exports.run({ path: '~/Film.mov' }, (job) => told.push(job.status)).then((job) => { ran = job.path; }, (error) => { ran = error.message; });
            } }),
        ] });
    }";

#[test]
fn an_extension_starts_and_follows_exports() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = json!({
        "confined": false,
        "sources": {"powermove:bundle": "export * from './index.tsx';", "index.tsx": EXPORTER},
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {
                "powermove/jsx-runtime":"runtime:powermove/jsx-runtime",
                "powermove/live":"runtime:powermove/live"
            }
        }
    });
    finish(panels.mount_extension("exporter", &graph, None).unwrap());
    // The app's side: what it is asked, and what every list answers.
    let rows = std::cell::RefCell::new(json!([]));
    let asked = |operation: &str| {
        (0..400)
            .find_map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(5));
                let mut found = None;
                for request in panels.take_platform_requests() {
                    if request.operation == "ext.exports.list" {
                        panels.platform_reply(request.id, Ok(rows.borrow().clone()));
                    } else if request.operation == operation {
                        found = Some(request);
                    }
                }
                found
            })
            .unwrap_or_else(|| panic!("{operation} was not asked"))
    };
    // What is on screen: a publication is only handed out once.
    let shown = std::cell::RefCell::new(publication(&panels, |p| has(p, "id", "gif")));
    let press = |name: &str| {
        let p = shown.borrow();
        let node = p.surface.nodes().values().find(|n| n.props.get("id") == Some(&json!(name))).unwrap().id;
        finish(panels.activate("exporter", p.generation, p.surface.revision(), node, Some(name), "click", EventDetail::default()).unwrap());
    };

    press("gif");
    let start = asked("ext.exports.start");
    assert_eq!(start.input, json!({"format": "gif", "layers": ["a"]}));
    let going = json!({"id": "export-1", "name": "Loop", "status": "running", "progress": {"frames": 5, "totalFrames": 10, "fraction": 0.5}});
    *rows.borrow_mut() = json!([going]);
    panels.platform_reply(start.id, Ok(going.clone()));
    let follow = |event: &Value, wanted: &str| {
        for _ in 0..400 {
            panels.emit_event("export", event);
            for request in panels.take_platform_requests() {
                assert_eq!(request.operation, "ext.exports.list");
                panels.platform_reply(request.id, Ok(rows.borrow().clone()));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            if let Some(p) = panels.take_publications().into_iter().rfind(|p| p.panel == "exporter") {
                *shown.borrow_mut() = p;
            }
            if said(&shown.borrow(), "job") == wanted {
                return;
            }
        }
        panic!("the panel never said {wanted}: {:?}", panels.take_errors());
    };
    follow(&going, "Loop running 50");
    let done = json!({"id": "export-1", "name": "Loop", "status": "done", "path": "/tmp/Loop.gif"});
    *rows.borrow_mut() = json!([done]);
    follow(&done, "Loop done 100");

    // `run` hears its own export's progress alone, and answers with the file.
    press("film");
    let start = asked("ext.exports.start");
    assert_eq!(start.input, json!({"path": "~/Film.mov"}));
    panels.platform_reply(start.id, Ok(json!({"id": "export-2", "status": "queued"})));
    let wait = asked("ext.exports.wait");
    assert_eq!(wait.input, json!({"id": "export-2"}));
    // Redrawn by a list that moves, so the text shows what `run` has heard.
    let ran = |wanted: &str| {
        for turn in 0..400 {
            *rows.borrow_mut() = json!([done, {"id": format!("turn-{turn}"), "status": "done"}]);
            panels.emit_event("export", &json!({"id": "export-9", "status": "failed"}));
            for request in panels.take_platform_requests() {
                panels.platform_reply(request.id, Ok(rows.borrow().clone()));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            if let Some(p) = panels.take_publications().into_iter().rfind(|p| p.panel == "exporter") {
                *shown.borrow_mut() = p;
            }
            if said(&shown.borrow(), "ran") == wanted {
                return;
            }
        }
        panic!("wanted {wanted}, shown {}", said(&shown.borrow(), "ran"));
    };
    panels.emit_event("export", &json!({"id": "export-2", "status": "running"}));
    ran("idle queued,running");
    panels.platform_reply(wait.id, Ok(json!({"id": "export-2", "status": "done", "path": "/tmp/Film.mov"})));
    ran("/tmp/Film.mov queued,running");
    assert!(panels.take_errors().is_empty());
    panels.close();
    actor.shutdown();
}

/// A panel that brings files in: its picker, and a drop's paths.
const IMPORTER: &str = "import { jsx, jsxs } from 'powermove/jsx-runtime';
    import { useState } from 'powermove/hooks';
    import { importMedia } from 'powermove/live';
    export function view() {
        const [got, setGot] = useState('none');
        const bring = async (paths, options) => setGot((await importMedia(paths, options)).map((a) => a.id).join() || 'nothing');
        return jsxs('div', { children: [
            jsx('text', { id: 'got', children: got }),
            jsx('button', { id: 'pick', label: 'Pick', onClick: () => bring() }),
            jsx('button', { id: 'drop', label: 'Drop', onClick: () => bring(['/b.mov'], { addToTimeline: true }) }),
        ] });
    }";

#[test]
fn a_panel_imports_media_and_gets_it_back_or_the_reason() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = json!({
        "confined": false,
        "sources": {"powermove:bundle": "export * from './index.tsx';", "index.tsx": IMPORTER},
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {
                "powermove/jsx-runtime":"runtime:powermove/jsx-runtime",
                "powermove/hooks":"runtime:powermove/hooks",
                "powermove/live":"runtime:powermove/live"
            }
        }
    });
    finish(panels.mount_extension("importer", &graph, None).unwrap());
    // What is on screen: a publication is only handed out once.
    let shown = std::cell::RefCell::new(publication(&panels, |p| has(p, "id", "pick")));
    let press = |name: &str| {
        let p = shown.borrow();
        let node = p.surface.nodes().values().find(|n| n.props.get("id") == Some(&json!(name))).unwrap().id;
        finish(panels.activate("importer", p.generation, p.surface.revision(), node, Some(name), "click", EventDetail::default()).unwrap());
    };
    let answer = |operation: &str, result: std::result::Result<Value, String>| {
        let request = (0..400)
            .find_map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(5));
                panels.take_platform_requests().into_iter().find(|r| r.operation == operation)
            })
            .unwrap_or_else(|| panic!("{operation} was not asked"));
        panels.platform_reply(request.id, result);
        request.input
    };
    press("pick");
    let asked = answer("ext.dialogs.openFiles", Ok(json!(["/a.png"])));
    assert_eq!(asked["multiple"], true);
    let asked = answer(
        "ext.media.importFiles",
        Ok(json!({"assets": [{"id": "asset-1", "name": "a.png", "kind": "image"}], "failed": []})),
    );
    assert_eq!(asked, json!({"paths": ["/a.png"]}));
    let got = |wanted: &str| {
        let p = publication(&panels, |p| has(p, "id", "got") && said(p, "got") == wanted);
        *shown.borrow_mut() = p;
    };
    got("asset-1");
    assert!(panels.take_errors().is_empty());

    press("drop");
    let asked = answer("ext.media.importFiles", Err("b.mov: no picture in it".into()));
    assert_eq!(asked, json!({"paths": ["/b.mov"], "addToTimeline": true}));
    got("nothing");
    // The person is told why nothing came.
    let told = format!("{:?}", panels.take_errors());
    assert!(told.contains("no picture in it"), "{told}");
    panels.close();
    actor.shutdown();
}
