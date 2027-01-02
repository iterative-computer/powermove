use super::*;
use pm_kernel::{Caller, KernelActor, KernelConfig, OpenSource, Request, SelectionCall};
use std::{
    thread,
    time::{Duration, Instant},
};
/// Render tests take turns: hold the guard until the frame is drawn.
fn install_main_effects(
    renderer: &mut pm_render::Renderer,
    document: &pm_model::Document,
) -> std::sync::MutexGuard<'static, ()> {
    static RENDER: Mutex<()> = Mutex::new(());
    let turn = RENDER.lock().unwrap_or_else(|e| e.into_inner());
    renderer.set_main_effects_for_document(document).unwrap();
    turn
}
#[track_caller]
pub(crate) fn finish(ticket: Ticket<Evaluation>) -> Evaluation {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(result) = ticket.try_take() {
            return result.expect("v4 worker execution");
        }
        assert!(Instant::now() < deadline, "v4 ticket timed out");
        thread::sleep(Duration::from_millis(1));
    }
}
/// The next publication a panel sends that `ready` accepts. The panel's worker
/// publishes on its own time, after the ticket of what asked for it is done.
#[track_caller]
pub(crate) fn publication(
    panels: &Builtins,
    ready: impl Fn(&Publication) -> bool,
) -> Publication {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(publication) = panels.take_publications().into_iter().rev().find(&ready) {
            return publication;
        }
        assert!(Instant::now() < deadline, "no such publication: {:?}", panels.take_errors());
        thread::sleep(Duration::from_millis(1));
    }
}
/// Whether a publication has a node with this `prop`.
pub(crate) fn has(publication: &Publication, prop: &str, value: &str) -> bool {
    let nodes = publication.surface.nodes();
    nodes.values().any(|n| n.props.get(prop).and_then(Value::as_str) == Some(value))
}
pub(crate) fn actor() -> KernelActor {
    let actor = KernelActor::spawn(KernelConfig::default());
    let project=pm_model::json::parse(r##"{"id":"synthetic","name":"Synthetic Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[{"id":"a","type":"shape","name":"Headline","from":0,"dur":10,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[]},"position.x":{"v":320,"kf":[]},"position.y":{"v":180,"kf":[]}},"d":{"w":100,"h":100},"fx":[]}]}"##).unwrap();
    actor
        .handle()
        .open("synthetic", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    actor
}
// Keep the owner inside a bounded evaluation while filling the production queue.
fn saturate_script_queue(realm: &Realm) -> Ticket<Evaluation> {
    let held = realm
        .eval("new Promise(resolve => setTimeout(resolve, 1000))")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !realm
        .active_execution()
        .is_some_and(|active| active.execution == held.execution)
    {
        assert!(Instant::now() < deadline, "script owner did not start");
        thread::sleep(Duration::from_millis(1));
    }
    for _ in 0..Limits::default().queue_capacity {
        realm.eval("0").unwrap();
    }
    assert!(matches!(realm.eval("0"), Err(Error::Busy)));
    held
}

#[test]
fn queue_busy_builtin_publication_arrives_without_another_change() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("layer-effects").unwrap());
    panels.take_publications();
    let realm = panels.realm_of("layer-effects").unwrap();
    let held = saturate_script_queue(&realm);
    actor
        .handle()
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec!["a".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let (_, update) = panels.publish().pop().unwrap();
    finish(held);
    finish(update.expect("publication survives a full queue"));
    publication(&panels, |updated| {
        updated
            .surface
            .nodes()
            .values()
            .any(|node| node.text == "Headline")
    });
    panels.close();
    actor.shutdown();
}

const QUEUE_PANEL: &str = "synthetic-queue";

fn queue_panel() -> (KernelActor, Builtins, Publication, u64, Realm) {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = json!({
        "confined": false,
        "sources": {
            "powermove:bundle": "export * from './index.tsx';",
            "index.tsx": "import { jsx } from 'powermove/jsx-runtime';
                globalThis.received = [];
                export function view() {
                    return jsx('div', { id: 'queue-target',
                        onPointerDown: () => received.push('down'),
                        onPointerUp: () => received.push('up'),
                        onPointerMove: e => received.push(e.x),
                        onRangeChange: e => received.push(e.range)
                    });
                }"
        },
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {"powermove/jsx-runtime":"runtime:powermove/jsx-runtime"}
        }
    });
    finish(panels.mount_extension(QUEUE_PANEL, &graph, None).unwrap());
    let publication = publication(&panels, |p| has(p, "id", "queue-target"));
    let id = publication
        .surface
        .nodes()
        .values()
        .find(|node| node.props.get("id") == Some(&json!("queue-target")))
        .unwrap()
        .id;
    let realm = panels.realm_of(QUEUE_PANEL).unwrap();
    (actor, panels, publication, id, realm)
}

fn pointer_barriers(saturated: bool) {
    let (actor, panels, publication, id, realm) = queue_panel();
    let held = saturated.then(|| saturate_script_queue(&realm));
    let send = |event, x| {
        panels.pointer_event(
            QUEUE_PANEL,
            publication.generation,
            id,
            event,
            EventDetail {
                pointer_id: Some(1),
                x,
                ..Default::default()
            },
        )
    };
    let down = send("pointerdown", None);
    for x in [1., 2., 3.] {
        let _ = send("pointermove", Some(x));
    }
    let drag_end = send("pointermove", Some(4.));
    let up = send("pointerup", None);
    for x in [5., 6., 7.] {
        let _ = send("pointermove", Some(x));
    }
    let hover_end = send("pointermove", Some(8.));
    if let Some(held) = held {
        finish(held);
    }
    finish(down.expect("pointerdown survives a full queue"));
    finish(drag_end.expect("last drag move survives a full queue"));
    finish(up.expect("pointerup survives a full queue"));
    finish(hover_end.expect("last post-release move survives a full queue"));
    let value = finish(realm.eval("JSON.stringify(received)").unwrap()).value;
    let events: Vec<Value> = serde_json::from_str(&value).unwrap();
    if saturated {
        assert_eq!(events, [json!("down"), json!(4), json!("up"), json!(8)]);
    } else {
        assert_eq!(events.first(), Some(&json!("down")));
        let up = events.iter().position(|event| event == "up").unwrap();
        assert_eq!(events[up - 1], json!(4));
        assert_eq!(events.last(), Some(&json!(8)));
        assert!(
            events[1..up]
                .iter()
                .all(|x| matches!(x.as_u64(), Some(1..=4)))
        );
        assert!(
            events[up + 1..]
                .iter()
                .all(|x| matches!(x.as_u64(), Some(5..=8)))
        );
    }
    panels.close();
    actor.shutdown();
}

#[test]
fn queue_busy_pointer_barriers_seal_the_latest_move() {
    pointer_barriers(true);
}

#[test]
fn queue_pointer_barriers_preserve_order_without_saturation() {
    pointer_barriers(false);
}

#[test]
fn queue_busy_final_range_arrives_with_no_new_observation() {
    let (actor, panels, publication, id, realm) = queue_panel();
    let held = saturate_script_queue(&realm);
    let send = |range| {
        panels.pointer_event(
            QUEUE_PANEL,
            publication.generation,
            id,
            "rangechange",
            EventDetail {
                range: Some(range),
                ..Default::default()
            },
        )
    };
    let _ = send((0, 5));
    let final_range = send((5, 15));
    finish(held);
    finish(final_range.expect("final range survives a full queue"));
    let value = finish(realm.eval("JSON.stringify(received)").unwrap()).value;
    assert_eq!(
        serde_json::from_str::<Value>(&value).unwrap(),
        json!([[5, 15]])
    );
    panels.close();
    actor.shutdown();
}

#[test]
fn a_panic_holding_a_panel_lock_never_stops_the_v8_owner_thread() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("layer-effects").unwrap());
    panels.take_publications();
    // A host thread panics while it holds the panel's backend.
    let backend = panels
        .broker
        .entry("layer-effects")
        .unwrap()
        .lock()
        .unwrap()
        .backend
        .clone();
    let held = backend.clone();
    let panicked = thread::spawn(move || {
        let _guard = held.lock().unwrap();
        panic!("a host thread fails while holding panel state");
    })
    .join();
    assert!(panicked.is_err() && backend.is_poisoned());
    // The owner thread still serves the panel: a selection republishes it.
    actor
        .handle()
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec!["a".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    for (_, ticket) in panels.publish() {
        finish(ticket.unwrap());
    }
    let next = panels.take_publications().pop().unwrap();
    assert!(next.surface.nodes().values().any(|n| n.text == "Headline"));
    assert!(!backend.is_poisoned());
    assert!(panels.take_errors().is_empty());
}
#[test]
fn authored_effect_controls_mount_and_follow_kernel_selection() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("layer-effects").unwrap());
    let first = panels.take_publications().pop().unwrap();
    assert!(
        first
            .surface
            .nodes()
            .values()
            .any(|n| n.text == "Select a layer to see its effects."),
        "{:?}",
        first.surface.nodes()
    );
    actor
        .handle()
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec!["a".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    for (_, ticket) in panels.publish() {
        finish(ticket.unwrap());
    }
    let next = panels.take_publications().pop().unwrap();
    assert!(next.surface.nodes().values().any(|n| n.text == "Headline"));
    let prepared = pm_surface::kit::Panel::prepare(
        next.surface,
        &pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()),
        &Default::default(),
        None,
    );
    assert!(
        prepared
            .accessibility
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Effect Controls"))
    );
    assert!(panels.take_errors().is_empty());
}
/// Another layer's rows wait until their fields are bound, its effects do
/// not: Properties shows both in one commit, never a mix of two layers, and
/// builds one tree per selection.
#[test]
fn a_selection_changes_properties_in_one_commit() {
    let actor = actor();
    let project = pm_model::json::parse(r##"{"id":"synthetic","name":"Synthetic Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[
        {"id":"a","type":"shape","name":"Headline","from":0,"dur":10,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[]}},"d":{"w":100,"h":100},"fx":[]},
        {"id":"b","type":"text","name":"Caption","from":0,"dur":10,"on":true,"lock":false,"p":{"opacity":{"v":50,"kf":[]}},"d":{"text":"Hello","size":40},"fx":[{"id":"f","type":"blur","on":true,"p":{}}]}]}"##).unwrap();
    actor.handle().open("two", OpenSource::Untitled(project)).wait().unwrap().unwrap();
    let select = |id: &str| {
        let call = SelectionCall::Layers { ids: vec![id.into()], add: false };
        actor.handle().call("two", Request::new(Caller::native(), call)).wait().unwrap().unwrap();
    };
    select("a");
    let mut panels = Builtins::new(actor.handle(), "two", || {}).unwrap();
    finish(panels.mount("inspector").unwrap());
    let mut shown = publication(&panels, |p| p.panel == "inspector");
    for (id, name, others, blurred) in [("b", "Caption", "Headline", true), ("a", "Headline", "Caption", false)] {
        select(id);
        for (_, ticket) in panels.publish() {
            finish(ticket.unwrap());
        }
        let next = publication(&panels, |p| p.panel == "inspector");
        let texts: Vec<_> = next.surface.nodes().values().map(|n| n.text.as_str()).collect();
        assert!(texts.iter().any(|t| t.contains(name)), "{texts:?}");
        assert!(!texts.iter().any(|t| t.contains(others)), "{texts:?}");
        assert_eq!(texts.contains(&"Gaussian Blur"), blurred, "{texts:?}");
        assert_eq!(next.surface.revision(), shown.surface.revision() + 1, "one commit for {id}");
        shown = next;
    }
    assert!(panels.take_errors().is_empty());
}
#[test]
fn effects_mounts_in_a_separate_v4_isolate() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("layer-effects").unwrap());
    finish(panels.mount("fxbrowser").unwrap());
    let publications = panels.take_publications();
    assert_eq!(publications.len(), 2);
    assert_ne!(publications[0].generation, publications[1].generation);
    assert!(panels.take_errors().is_empty());
}
#[test]
fn status_bar_shell_facts_and_generation_health() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    panels.update_status_bar(json!({
        "state": "Shell state", "dimensions": "Preview 24 fps · 640×360", "rate": "Preview 24 fps",
        "offline": "2 files offline",
        "workspace": "Editing", "visible": true,
        "items": [{"id":"custom","side":"right","text":"Details","tone":"accent",
                   "clickable":true,"command":"synthetic.status","icon":"info.circle"}]
    }));
    let generation = finish(panels.mount("status-bar").unwrap()).generation.number;
    assert!(panels.status_bar_healthy(generation));
    let texts = |p: &Publication| p.surface.nodes().values().map(|n| n.text.clone()).collect::<Vec<_>>();
    let initial = panels.take_publications().into_iter().find(|p| p.panel == "status-bar").unwrap();
    assert!(texts(&initial).contains(&"Shell state".to_owned()));
    // The app writes the rate in its own node; the facts go on after it.
    assert!(texts(&initial).contains(&" · 640×360".to_owned()));
    let rate = initial.surface.nodes().values()
        .find(|n| n.props.get("id").and_then(Value::as_str) == Some("status-rate")).unwrap();
    assert_eq!(initial.surface.node(rate.children[0]).unwrap().text, "Preview 24 fps");
    let kit = pm_surface::kit::Panel::prepare(
        initial.surface.clone(),
        &pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()),
        &Default::default(), None);
    assert!(kit.diagnostics.is_empty(), "{:?}", kit.diagnostics);
    for (id, kind) in [
        ("status-workspace", "workspace"),
        ("status-alert", "offline"),
        ("status-item.right.custom.0", "command"),
    ] {
        let target = initial.surface.nodes().values()
            .find(|node| node.props.get("id").and_then(Value::as_str) == Some(id)).unwrap().id;
        finish(panels.event("status-bar", generation, initial.surface.revision(),
            target, "click", EventDetail::default()).unwrap());
        let request = panels.take_platform_requests().into_iter()
            .find(|r| r.operation == "chrome.statusBar.action").unwrap();
        assert_eq!(request.input["kind"], kind);
        if kind == "command" {
            assert_eq!(request.input["command"], "synthetic.status");
        }
        panels.platform_reply(request.id, Ok(Value::Null));
    }
    panels.update_status_bar(json!({"state":"Updated shell state","items":[],"visible":true}));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if panels.take_publications().iter().any(|p| texts(p).contains(&"Updated shell state".to_owned())) {
            break;
        }
        assert!(Instant::now() < deadline, "status facts never arrived");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(panels.take_errors().is_empty());
    panels.update_status_bar(json!({
        "state":"Replaced by mount","items":[],"visible":true,
        "leadingMount":{"mode":"replace","component":{"id":"custom"}},
        "slots":["statusBar.center"]
    }));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(publication) = panels.take_publications().into_iter().find(|p| {
            p.surface.nodes().values().any(|n| n.props.get("id").and_then(Value::as_str) == Some("statusBar.leading"))
        }) {
            assert!(!texts(&publication).contains(&"Replaced by mount".to_owned()));
            assert!(publication.surface.nodes().values().any(|n| n.props.get("id").and_then(Value::as_str) == Some("statusBar.center")));
            break;
        }
        assert!(Instant::now() < deadline, "native mount placeholders never arrived");
        thread::sleep(Duration::from_millis(5));
    }
    finish(panels.realm_of("status-bar").unwrap()
        .eval(r#"runtime.engine("report", "synthetic failure")"#).unwrap());
    assert!(!panels.status_bar_healthy(generation));
    assert!(panels.take_errors().iter().any(|e| e.contains("synthetic failure")));
    let restored = finish(panels.restore("status-bar").unwrap()).generation.number;
    assert_ne!(restored, generation);
    assert!(panels.status_bar_healthy(restored));
    panels.retire("status-bar");
    assert!(!panels.status_bar_healthy(restored));
}

#[test]
fn every_authored_entry_mounts_and_publishes_an_accessible_native_tree() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    for panel in BUILTIN_PANELS.iter() {
        let id = &panel.id;
        let ticket = panels.mount(id).unwrap();
        finish(ticket);
        if panel.window {
            finish(panels.show(id).unwrap());
        }
    }
    let publications = panels.take_publications();
    assert_eq!(publications.len(), BUILTIN_PANELS.len() - 1); // Toolbar declares native chrome, not a surface tree.
    for p in publications {
        assert!(p.surface.nodes().len() > 1, "{} empty tree", p.panel);
        let kit = pm_surface::kit::Panel::prepare(
            p.surface,
            &pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()),
            &Default::default(),
            None,
        );
        assert!(kit.accessibility.nodes.len() > 1, "{} missing AX", p.panel);
        assert!(
            kit.diagnostics.is_empty(),
            "{}: {:?}",
            p.panel,
            kit.diagnostics
        );
    }
    assert!(panels.take_errors().is_empty());
}

#[test]
fn properties_native_binding_writes_kernel_and_retired_selection_rejects_lease() {
    let actor = actor();
    let kernel = actor.handle();
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec!["a".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("inspector").unwrap());
    let publication = panels.take_publications().pop().unwrap();
    let field = publication
        .surface
        .nodes()
        .values()
        .find(|n| n.props.get("id").and_then(Value::as_str) == Some("value:opacity:0"))
        .expect("native opacity field");
    let handle = field.props["binding"].as_str().unwrap().to_owned();
    finish(panels.write("inspector", &handle, json!(42.)).unwrap());
    let p = kernel.published("synthetic").unwrap();
    let layer = p
        .snapshot
        .layers(None)
        .into_iter()
        .find(|l| l.id == "a")
        .unwrap();
    let mut inspector = pm_panel_inspector::Inspector::new(p, Default::default());
    assert_eq!(
        inspector
            .binding_state(
                &pm_panel_inspector::Binding::Property(pm_panel_inspector::PropertyId::new(
                    &layer.id, "opacity"
                )),
                0.
            )
            .unwrap()
            .value
            .as_f64(),
        Some(42.)
    );
    kernel
        .call(
            "synthetic",
            Request::new(Caller::native(), SelectionCall::Clear),
        )
        .wait()
        .unwrap()
        .unwrap();
    for (_, ticket) in panels.publish() {
        finish(ticket.unwrap());
    }
    let stale = panels.write("inspector", &handle, json!(99.)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(result) = stale.try_take() {
            assert!(result.is_err(), "retired selection lease accepted");
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
    assert!(
        panels
            .event(
                "inspector",
                publication.generation,
                publication.surface.revision(),
                field.id,
                "change",
                EventDetail {
                    value: Some(json!(99.)),
                    ..Default::default()
                }
            )
            .is_err()
    );
    panels.close();
}

#[test]
fn a_finder_drop_on_the_project_panel_imports_into_that_target_without_a_layer() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    #[derive(Debug)]
    struct CopyLease;
    impl crate::media_import::ReceivedMedia for CopyLease {
        fn owns(&self, path: &std::path::Path) -> bool {
            path == std::path::Path::new("/synthetic/clip.mov")
        }
        fn keep(&self, _: &[std::path::PathBuf]) {
            panic!("the platform request has not registered a source");
        }
    }
    panels.set_drop_lookup(|paths| {
        let lease: Arc<dyn crate::media_import::ReceivedMedia> = Arc::new(CopyLease);
        paths.iter().any(|path| lease.owns(path)).then_some(lease)
    });
    finish(panels.mount("assets").unwrap());
    let mut publication = None;
    let deadline = Instant::now() + Duration::from_secs(20);
    while publication.is_none() {
        assert!(Instant::now() < deadline, "the panel publishes a tree");
        publication = panels
            .take_publications()
            .into_iter()
            .rfind(|p| p.panel == "assets");
        thread::sleep(Duration::from_millis(1));
    }
    let publication = publication.unwrap();
    let target = publication
        .surface
        .nodes()
        .values()
        .find(|node| node.listeners.contains_key("drop"))
        .expect("the panel declares a drop target")
        .id;
    let files = json!(["/synthetic/clip.mov"]);
    let ticket = panels
        .event(
            "assets",
            publication.generation,
            publication.surface.revision(),
            target,
            "drop",
            EventDetail {
                alt_key: Some(false),
                drag: Some(pm_surface::events::DragData {
                    types: vec!["public.file-url".into()],
                    data: std::collections::BTreeMap::from([("public.file-url".to_owned(), files)]),
                    effect: pm_surface::events::DragEffect::Copy,
                }),
                ..Default::default()
            },
        )
        .unwrap();
    finish(ticket);
    let deadline = Instant::now() + Duration::from_secs(20);
    let request = loop {
        if let Some(request) = panels
            .take_platform_requests()
            .into_iter()
            .find(|r| r.operation == "project.effect")
        {
            break request;
        }
        assert!(Instant::now() < deadline, "{:?}", panels.take_errors());
        thread::sleep(Duration::from_millis(1));
    };
    assert!(
        request.received.is_some(),
        "the queued effect carries the drop lease"
    );
    let Some(PlatformAction::Project(effect)) = request.typed else {
        panic!("expected typed project.effect, got {:?}", request.typed);
    };
    assert_eq!(
        effect.effect,
        pm_panel_media::Effect::Import {
            files: vec!["/synthetic/clip.mov".into()],
            folder: None,
            as_folder: false,
        }
    );
    panels.close();
}

#[test]
fn application_agent_and_settings_mount_without_creating_a_project() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let mut panels = Builtins::application(actor.handle(), || {}, None).unwrap();
    assert!(panels.mount("inspector").is_err());
    for id in ["agent", "settings"] {
        finish(panels.mount(id).unwrap());
        finish(panels.show(id).unwrap());
    }
    let publications = panels.take_publications();
    assert_eq!(publications.len(), 2);
    let settings = publications.iter().find(|p| p.panel == "settings").unwrap();
    assert!(
        !settings
            .surface
            .nodes()
            .values()
            .any(|n| n.props.get("id").and_then(Value::as_str) == Some("settings.section.project"))
    );
    assert!(actor.handle().published("builtin-application").is_none());
    assert!(panels.take_errors().is_empty());
    panels.close();
}

#[test]
fn bring_my_workspace_opens_a_thread_with_the_request_and_sends_the_agent_its_steps() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let mut panels = Builtins::application(actor.handle(), || {}, None).unwrap();
    // The Agent panel is what carries it: closed, there is nowhere to ask.
    assert!(panels.bring_workspace().is_err());
    finish(panels.mount("agent").unwrap());
    finish(panels.show("agent").unwrap());
    let agent = {
        let backend = panels.backend("agent").unwrap();
        let backend = backend.shared();
        backend.native.agent.clone().unwrap()
    };
    // No agent is signed in: the request waits in the composer of the
    // visible thread (a blank one is reused, as New Thread reuses it).
    assert_eq!(panels.bring_workspace(), Ok(false));
    {
        let state = agent.shared();
        let thread = state.panel.active_id();
        let session = state.panel.session(thread).unwrap();
        assert_eq!(session.draft.text(), agent_host::WORKSPACE_IMPORT_LABEL);
        assert_eq!(session.settings.access, pm_agents::Access::Project);
        assert!(session.run.is_none());
    }
    // Sent, the conversation shows the one line and the agent gets the steps.
    let sent = agent_host::expand_request(agent_host::WORKSPACE_IMPORT_LABEL);
    assert!(sent.starts_with(agent_host::WORKSPACE_IMPORT_LABEL));
    for tool in [
        "inspect_creative_workspace",
        "inspect_creative_extension",
        "get_panel_layout",
        "set_panel_layout",
    ] {
        assert!(sent.contains(tool), "{tool}");
    }
    assert_eq!(agent_host::expand_request("Make it blue"), "Make it blue");
    panels.close();

    // The Settings row's button hands the transfer to the app's window.
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "builtin-application".into(),
    };
    let mut settings = data::Backend::new(actor.handle(), identity, "settings", true).unwrap();
    let revision = settings.settings_snapshot().unwrap()["revision"].clone();
    settings
        .native_command(
            "panel.settings",
            &json!({"revision":revision,"action":{"type":"row","id":"workspace","action":"workspace.import"}}),
        )
        .expect("the button no longer ends in an error");
    assert!(
        settings
            .native
            .platform
            .iter()
            .any(|(kind, request)| kind == "command" && request["name"] == "bringWorkspace")
    );
}

#[test]
fn application_profile_writes_are_actor_owned_and_document_commands_refuse() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "builtin-application".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "settings", true).unwrap();
    let models::NativeCommand::State(tx) = backend
        .native_command("profile.set", &json!({"key":"themeMode","value":"light"}))
        .unwrap()
    else {
        panic!("state transaction expected")
    };
    actor
        .handle()
        .state_transaction(tx)
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(
        backend
            .native_command("profile.get", &json!({"key":"themeMode"}))
            .map(|v| match v {
                models::NativeCommand::Value(v) => v,
                _ => Value::Null,
            })
            .unwrap()["value"],
        "light"
    );
    assert!(
        backend
            .native_command(
                "panel.inspector",
                &json!({"type":"align","alignment":"left"})
            )
            .is_err()
    );
    assert!(
        backend
            .settings_snapshot()
            .unwrap()
            .get("project")
            .is_none()
    );
}

#[test]
fn properties_publish_applicable_content_and_mixed_type_without_rewriting_data() {
    let actor = actor();
    let kernel = actor.handle();
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec!["a".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let published = kernel.published("synthetic").unwrap();
    let revision = published.revision();
    let mut inspector = pm_panel_inspector::Inspector::new(published, Default::default());
    let mut presenter = properties::Properties::default();
    let snapshot = presenter.snapshot(&mut inspector, 0., false).unwrap();
    let rows = snapshot["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["rows"].as_array().unwrap());
    let width = rows.into_iter().find(|r| r["id"] == "content.w").unwrap();
    assert_eq!(width["label"], "Width");
    assert_eq!(width["control"]["axes"][0]["value"], 100.);
    assert_eq!(kernel.published("synthetic").unwrap().revision(), revision);
}

#[test]
fn a_chosen_font_and_a_chosen_colour_reach_the_layer_through_their_rows() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let project = pm_model::json::parse(r##"{"id":"synthetic","name":"Synthetic Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[{"id":"a","type":"text","name":"Title","from":0,"dur":10,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[]}},"d":{"text":"Title","font":"Helvetica","color":"#112233"},"fx":[]}]}"##).unwrap();
    kernel
        .open("synthetic", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec!["a".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let mut model = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    );
    let mut presenter = properties::Properties::default();
    let publication = presenter.snapshot(&mut model, 0., false).unwrap();
    let rows: Vec<_> = publication["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["rows"].as_array().unwrap())
        .collect();
    let font = rows
        .iter()
        .find(|r| r["control"]["kind"] == "font")
        .expect("font row");
    assert_ne!(font["control"]["disabled"], true);
    let request = presenter
        .intent(
            &mut model,
            Caller::native(),
            &json!({"type":"set-value","row":font["id"],"value":"Avenir"}),
            0.,
        )
        .unwrap()
        .unwrap();
    let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
    let colour = rows
        .iter()
        .find(|r| r["control"]["kind"] == "colour")
        .expect("colour row");
    model.sync(kernel.published("synthetic").unwrap());
    let request = presenter
        .write(
            &mut model,
            Caller::native(),
            colour["control"]["binding"]["handle"].as_str().unwrap(),
            "#ABCDEF".into(),
            0.,
        )
        .unwrap();
    let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
    model.sync(kernel.published("synthetic").unwrap());
    let written = model.layer("a").unwrap().to_owned();
    let text = pm_model::json::to_canonical_string(&written);
    assert!(text.contains("Avenir"), "{text}");
    assert!(text.contains("#ABCDEF"), "{text}");
    // The hex field beside the swatch is its own lease on the same property:
    // typed hex reaches the layer, and the row shows it.
    let publication = presenter.snapshot(&mut model, 0., false).unwrap();
    let colour = publication["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["rows"].as_array().unwrap())
        .find(|r| r["control"]["kind"] == "colour")
        .expect("colour row")
        .clone();
    assert_eq!(colour["control"]["hex"], "#ABCDEF");
    let hex = colour["control"]["hexBinding"]["handle"].as_str().unwrap();
    assert_ne!(
        hex,
        colour["control"]["binding"]["handle"].as_str().unwrap()
    );
    let request = presenter
        .write(&mut model, Caller::native(), hex, "#FF5A36".into(), 0.)
        .unwrap();
    let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
    model.sync(kernel.published("synthetic").unwrap());
    let text = pm_model::json::to_canonical_string(&model.layer("a").unwrap().to_owned());
    assert!(text.contains("#FF5A36"), "{text}");
    // Its opacity is the other half of the same value: each field keeps what
    // the other says.
    let opacity = colour["control"]["opacityBinding"]["handle"]
        .as_str()
        .unwrap();
    assert_eq!(colour["control"]["opacity"], 100.);
    for (handle, value, stored) in [
        (opacity, pm_model::Value::Number(50.), "#FF5A3680"),
        (hex, "34c759".into(), "#34C75980"),
        (opacity, pm_model::Value::Number(100.), "#34C759\""),
    ] {
        let request = presenter
            .write(&mut model, Caller::native(), handle, value, 0.)
            .unwrap();
        let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
        assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
        model.sync(kernel.published("synthetic").unwrap());
        let text = pm_model::json::to_canonical_string(&model.layer("a").unwrap().to_owned());
        assert!(text.contains(stored), "{stored}: {text}");
    }
}

#[test]
fn unsupported_agent_submission_keeps_the_draft_and_does_not_start_a_run() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "agent".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "agent", false).unwrap();
    let agent = backend.native.agent.clone().unwrap();
    let thread = agent.lock().unwrap().panel.active_id().to_owned();
    agent
        .lock()
        .unwrap()
        .panel
        .draft_mut(&thread)
        .unwrap()
        .insert_text("Keep authored 日本🙂", 0, false);
    let result=backend.native_command("panel.agent.dispatch",&json!({"sequence":backend.native.agent_link.sequence(),"target":{"project":"synthetic","thread":thread,"run":null},"action":{"type":"submit"}}));
    assert!(result.is_err());
    let state = agent.lock().unwrap();
    assert_eq!(
        state.panel.session(&thread).unwrap().draft.text(),
        "Keep authored 日本🙂"
    );
    assert!(state.panel.session(&thread).unwrap().run.is_none());
}

#[test]
fn settings_project_services_validate_and_publish_only_after_actor_ack() {
    let actor = actor();
    let kernel = actor.handle();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "settings", false).unwrap();
    let publication = backend.settings_snapshot().unwrap();
    let args = json!({"revision":publication["revision"],"action":{"type":"write","id":"project.name","value":"New authored name"}});
    let models::NativeCommand::Kernel(request) =
        backend.native_command("panel.settings", &args).unwrap()
    else {
        panic!("typed kernel request expected")
    };
    assert_eq!(
        backend.settings_snapshot().unwrap()["project"]["name"],
        "Synthetic Film"
    );
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    let updated = backend.settings_snapshot().unwrap();
    assert_eq!(updated["project"]["name"], "New authored name");
    assert!(backend.native_command("panel.settings", &args).is_err());
    for value in [json!(0), json!(241), json!("30")] {
        assert!(backend.native_command("panel.settings",&json!({"revision":updated["revision"],"action":{"type":"write","id":"project.fps","value":value}})).is_err());
    }
    let models::NativeCommand::Kernel(request) = backend.native_command("panel.settings", &json!({"revision":updated["revision"],"action":{"type":"write","id":"project.fps","value":29.97}})).unwrap() else { panic!("typed kernel request") };
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    let published = kernel.published("synthetic").unwrap();
    let root = published.snapshot.root().unwrap();
    let comp =
        pm_kernel::model::comp_node(root, published.snapshot.open_comp().as_deref()).unwrap();
    assert_eq!(comp.get("fps").unwrap().to_value().as_f64(), Some(29.97));
}

/// Settings › Project shows a duration as every duration field does: two
/// places, so 73.53 s never reads "74 s".
#[test]
fn settings_show_a_duration_to_two_places() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend =
        data::Backend::new(actor.handle(), identity, "settings", false).unwrap();
    let publication = backend.settings_snapshot().unwrap();
    let row = publication["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "project.duration")
        .expect("a duration row");
    assert_eq!(row["precision"], json!(2), "{row}");
    assert_eq!(row["unit"], json!("s"), "{row}");
}

/// Settings › Extensions places an extension as v1 did, by what it
/// contributes: its content before a companion panel, command or hook.
#[test]
fn an_extension_is_placed_by_what_it_contributes() {
    let kind = |c: &[&str]| {
        models::extension_kind(&c.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    };
    assert_eq!(kind(&["effects"]), "Effects");
    assert_eq!(kind(&["effects", "hooks"]), "Effects");
    assert_eq!(kind(&["panels", "commands"]), "Panels");
    assert_eq!(kind(&["themes", "panels", "commands"]), "Appearance");
    assert_eq!(kind(&["window", "commands"]), "Appearance");
    assert_eq!(kind(&["layers", "commands"]), "Layer Types");
    assert_eq!(kind(&["panels", "hooks"]), "Panels");
    assert_eq!(kind(&["hooks"]), "Editor Tools");
    assert_eq!(kind(&[]), "Other");
    // Every kind it can give is one the page lists.
    for c in [&["media"][..], &["inspector"], &["transitions"]] {
        assert!(models::EXTENSION_KINDS.contains(&kind(c)));
    }
}

#[test]
fn application_scope_never_exposes_a_real_document_with_the_transport_id() {
    let actor = actor();
    let root = actor
        .handle()
        .published("synthetic")
        .unwrap()
        .snapshot
        .root()
        .unwrap()
        .to_value();
    actor
        .handle()
        .open("builtin-application", OpenSource::Untitled(root))
        .wait()
        .unwrap()
        .unwrap();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "builtin-application".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "settings", true).unwrap();
    assert!(backend.published().is_none());
    let revision = backend.settings_snapshot().unwrap()["revision"].clone();
    assert!(backend.native_command("panel.settings", &json!({"revision":revision,"action":{"type":"write","id":"project.name","value":"Must not write"}})).is_err());
    assert!(
        backend
            .settings_snapshot()
            .unwrap()
            .get("project")
            .is_none()
    );
    assert!(
        backend
            .native_command(
                "panel.inspector",
                &json!({"type":"align","alignment":"left"})
            )
            .is_err()
    );
}

#[test]
fn the_distribute_buttons_space_three_selected_layers_as_one_undo_step() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let layer = |id: &str, x: f64| {
        json!({"id":id,"type":"shape","name":id,"from":0,"dur":10,"on":true,"lock":false,
        "p":{"opacity":{"v":100,"kf":[]},"position.x":{"v":x,"kf":[]},"position.y":{"v":180,"kf":[]}},
        "d":{"w":40,"h":40},"fx":[]})
    };
    let project = json!({"id":"synthetic","name":"Synthetic","compId":"c","w":640,"h":360,"fps":30,"dur":10,
        "bg":"#000000","assets":{},"comps":{},"layers":[layer("a",100.),layer("b",150.),layer("c",500.)]});
    let kernel = actor.handle();
    kernel
        .open(
            "synthetic",
            OpenSource::Untitled(pm_model::json::parse(&project.to_string()).unwrap()),
        )
        .wait()
        .unwrap()
        .unwrap();
    let select = |ids: &[&str]| {
        kernel
            .call(
                "synthetic",
                Request::new(
                    Caller::native(),
                    SelectionCall::Layers {
                        ids: ids.iter().map(|id| (*id).to_owned()).collect(),
                        add: false,
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
    };
    let identity = pm_surface::host_api::Identity {
        realm: "inspector".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "inspector", false).unwrap();
    let press = |backend: &mut data::Backend| {
        backend.native_command(
            "panel.inspector",
            &json!({"type":"distribute","axis":"horizontal"}),
        )
    };
    // Two layers: nothing to distribute, and the panel says why.
    select(&["a", "b"]);
    backend.inspector_snapshot().unwrap();
    assert!(press(&mut backend).is_err());
    select(&["a", "b", "c"]);
    backend.inspector_snapshot().unwrap();
    let Ok(models::NativeCommand::Kernel(request)) = press(&mut backend) else {
        panic!("the button edits the project")
    };
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    let published = kernel.published("synthetic").unwrap();
    let x = |id: &str| {
        pm_kernel::QueryMirror::new(&published)
            .queries()
            .evaluate(None, id, "position.x", 0.)
            .unwrap()
            .as_f64()
            .unwrap()
    };
    // The outer two stay; the middle one takes the midpoint.
    assert_eq!((x("a"), x("b"), x("c")), (100., 300., 500.));
    assert_eq!(
        published.history.undo_label.as_deref(),
        Some("Distribute Horizontally")
    );
}

/// Properties ▸ Time (`RetimingSection.svelte`): Time Remap, Freeze Frame
/// and Reverse on a video layer, then its remapping rows.
#[test]
fn the_time_section_remaps_freezes_and_reverses_a_video_layer() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let project = json!({"id":"synthetic","name":"Synthetic","compId":"c","w":640,"h":360,"fps":30,"dur":10,
        "bg":"#000000","assets":{"v1":{"id":"v1","kind":"video","name":"clip.mov","dur":20}},"comps":{},
        "layers":[
            {"id":"clip","type":"video","name":"Clip","from":2,"dur":3,"on":true,
             "d":{"asset":"v1","fit":"cover","trim":5,"speed":1,"w":64,"h":36},"p":{"opacity":{"v":100,"kf":[]}},"fx":[]},
            {"id":"box","type":"shape","name":"Box","from":0,"dur":10,"on":true,
             "d":{"w":40,"h":40},"p":{"opacity":{"v":100,"kf":[]}},"fx":[]}]});
    let kernel = actor.handle();
    kernel
        .open(
            "synthetic",
            OpenSource::Untitled(pm_model::json::parse(&project.to_string()).unwrap()),
        )
        .wait()
        .unwrap()
        .unwrap();
    let select = |id: &str| {
        kernel
            .call(
                "synthetic",
                Request::new(
                    Caller::native(),
                    SelectionCall::Layers {
                        ids: vec![id.to_owned()],
                        add: false,
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
    };
    let identity = pm_surface::host_api::Identity {
        realm: "inspector".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "inspector", false).unwrap();
    let time_section = |backend: &mut data::Backend| {
        let snapshot = backend.inspector_snapshot().unwrap();
        snapshot["sections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "time")
            .cloned()
    };
    // A shape has no Time section.
    select("box");
    assert!(time_section(&mut backend).is_none());
    select("clip");
    let section = time_section(&mut backend).expect("a video layer has Time");
    assert_eq!(section["title"], "Time");
    assert_eq!(
        section["actions"],
        json!(["time-remap", "freeze-frame", "reverse"])
    );
    assert_eq!(
        section["rows"],
        json!([]),
        "no remapping rows before remapping"
    );
    let Ok(models::NativeCommand::Kernel(request)) = backend.native_command(
        "panel.inspector",
        &json!({"type":"section-action","section":"time","action":"freeze-frame"}),
    ) else {
        panic!("Freeze Frame edits the project")
    };
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    let published = kernel.published("synthetic").unwrap();
    assert_eq!(
        published.history.undo_label.as_deref(),
        Some("Freeze Frame")
    );
    let root = published.snapshot.root().unwrap();
    let at = pm_kernel::model::find_layer(root, "clip").unwrap();
    let clip = pm_kernel::model::layer_at(root, &at).unwrap().to_value();
    let keys = clip
        .get("d")
        .and_then(|d| d.get("sourceTime"))
        .and_then(|s| s.get("kf"));
    assert_eq!(
        keys.and_then(pm_model::Value::as_array).map(Vec::len),
        Some(1)
    );
    let section = time_section(&mut backend).unwrap();
    let rows: Vec<&str> = section["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["label"].as_str())
        .collect();
    assert_eq!(rows, ["Time Remap", "Source Time"]);
}

#[test]
fn render_presets_use_the_legacy_actor_key_and_archive_same_name_records() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "export".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "export", false).unwrap();
    let options = backend.export_snapshot().unwrap()["options"].clone();
    for _ in 0..2 {
        let models::NativeCommand::State(tx) = backend
            .native_command(
                "export.preset.save",
                &json!({"name":"Master","options":options}),
            )
            .unwrap()
        else {
            panic!("actor write")
        };
        actor
            .handle()
            .state_transaction(tx)
            .wait()
            .unwrap()
            .unwrap();
    }
    let state = actor.handle().state();
    let saved = data::wire(state.settings.get("renderPresets").unwrap());
    assert_eq!(saved.as_array().unwrap().len(), 2);
    assert_eq!(saved[0]["archived"], true);
    assert_ne!(saved[0]["id"], saved[1]["id"]);
    assert_eq!(
        backend.export_snapshot().unwrap()["presets"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(!state.settings.contains_key("exportPresets"));
}

#[test]
fn a_card_that_refuses_3d_leaves_the_export_sheet_with_just_the_flat_estimate() {
    let actor = actor();
    let kernel = actor.handle();
    let identity = pm_surface::host_api::Identity {
        realm: "export".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "export", false).unwrap();
    let flat = backend.export_snapshot().unwrap()["project"].clone();
    let published = kernel.published("synthetic").unwrap();
    let (_, cmds, _) = pm_panel_studio3d::view::add_layer(&published, 0., "box", "cube-3d").unwrap();
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                pm_kernel::EditCall::Apply {
                    body: pm_kernel::WriteBody::Commands(cmds),
                    base_revision: None,
                    label: Some("Add Cube".into()),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    backend.native.facts = json!({"studioRefused":true}).into();
    let refused = backend.export_snapshot().unwrap()["project"].clone();
    assert!(refused.get("studio").is_none());
    assert_eq!(refused["summary"], flat["summary"]);
    assert!(!backend.native.platform.iter().any(|(name, _)| name == "export.estimate"));

    backend.native.facts = json!({}).into();
    let draws = backend.export_snapshot().unwrap()["project"].clone();
    assert!(draws["studio"]["estimate"].is_string());
    assert!(draws["summary"].as_str().unwrap().contains(crate::delivery::ESTIMATE));
    assert!(backend.native.platform.iter().any(|(name, _)| name == "export.estimate"));

    // An estimate the previous card was working on must disappear too.
    backend.native.facts = json!({"studioRefused":true,"studioExportEstimate":{"status":"measuring"}}).into();
    assert_eq!(backend.export_snapshot().unwrap()["project"], refused);
}

#[test]
fn export_follows_the_project_title_and_keeps_a_chosen_filename() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "export".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "export", false).unwrap();
    let title = |name: &str| json!({"exportDraft":{"id":"synthetic","name":name}});
    backend.native.facts = title("Untitled").into();
    assert_eq!(backend.export_snapshot().unwrap()["project"]["name"], "Untitled");
    backend.native.facts = title("Holiday film").into();
    let saved = backend.export_snapshot().unwrap();
    assert_eq!(saved["project"]["name"], "Holiday film");
    assert!(saved.get("destination").is_none());

    let chosen = json!({"format":"mp4","path":"/Exports/My cut.mp4"});
    backend.native.export["destination"] = chosen.clone();
    let mut renamed = title("Holiday film 2");
    renamed["exportDraft"]["destination"] = chosen.clone();
    backend.native.facts = renamed.into();
    assert_eq!(backend.export_snapshot().unwrap()["destination"], chosen);
    // A parked sheet mounts again with no previous projection.
    backend.native.export = Value::Null;
    assert_eq!(backend.export_snapshot().unwrap()["destination"], chosen);
}

#[test]
fn the_export_sheet_opens_on_the_projects_output() {
    let actor = actor();
    let kernel = actor.handle();
    let backend = |realm: &str, panel: &str| {
        let identity = pm_surface::host_api::Identity {
            realm: realm.into(),
            generation: 1,
            project: "synthetic".into(),
        };
        data::Backend::new(kernel.clone(), identity, panel, false).unwrap()
    };
    let opened = |realm: &str| {
        let mut export = backend(realm, "export");
        let snapshot = export.export_snapshot().unwrap();
        // Absent is SDR (options leave the default out).
        let range = snapshot["options"]["dynamicRange"]
            .as_str()
            .unwrap_or("sdr");
        (json!(range), snapshot["project"]["hdr"].clone())
    };
    assert_eq!(opened("export-sdr"), (json!("sdr"), json!(false)));
    let mut settings = backend("settings-output", "settings");
    for (choice, realm) in [("hlg", "export-hlg"), ("pq", "export-pq")] {
        let revision = settings.settings_snapshot().unwrap()["revision"].clone();
        let models::NativeCommand::Kernel(request) = settings
            .native_command(
                "panel.settings",
                &json!({"revision":revision,"action":{"type":"write","id":"project.output","value":choice}}),
            )
            .unwrap()
        else {
            panic!("actor request")
        };
        kernel.call("synthetic", request).wait().unwrap().unwrap();
        assert_eq!(opened(realm), (json!(choice), json!(true)), "{choice}");
    }
}

#[test]
fn running_export_refuses_replacement_or_reset_without_mutating_its_run() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "export".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "export", false).unwrap();
    backend.export_snapshot().unwrap();
    let run = json!({"phase":"rendering","frame":2,"total":300,"elapsed":1});
    backend.native.export["run"] = run.clone();
    for command in [
        "export.destination.choose",
        "export.queue.add",
        "export.begin",
        "export.retry",
        "export.without",
        "export.plan",
        "export.reset",
        "export.closeFailure",
        "export.preset.save",
    ] {
        assert!(backend.native_command(command, &json!({})).is_err());
        assert_eq!(backend.native.export["run"], run);
    }
    assert!(backend.native.platform.is_empty());
}

/// An export whose destination is chosen and that waits to start (for the
/// window's extensions to load) is shown as preparing: its panel's Cancel is
/// live and reaches the coordinator. While the destination is being chosen
/// the form's Cancel is off, so a wait left in that phase could not be
/// cancelled from the panel.
#[test]
fn an_export_waiting_to_start_is_cancelled_from_its_panel() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("export").unwrap());
    finish(panels.show("export").unwrap());
    let shown = std::cell::RefCell::new(None::<Publication>);
    // Presses the panel's control `id` as the view does: a disabled one
    // sends nothing. Returns whether it was pressed.
    let press = |panels: &Builtins, id: &str| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(p) = panels
                .take_publications()
                .into_iter()
                .rfind(|p| p.panel == "export")
            {
                *shown.borrow_mut() = Some(p);
            }
            let p = shown.borrow().clone();
            let found = p.as_ref().and_then(|p| {
                p.surface.nodes().iter().find_map(|(target, n)| {
                    (n.props.get("id").and_then(Value::as_str) == Some(id))
                        .then(|| (*target, n.props.get("disabled") == Some(&Value::Bool(true))))
                })
            });
            if let (Some(p), Some((target, disabled))) = (p, found) {
                if disabled {
                    return false;
                }
                finish(
                    panels
                        .activate(
                            "export",
                            p.generation,
                            p.surface.revision(),
                            target,
                            Some(id),
                            "click",
                            Default::default(),
                        )
                        .unwrap(),
                );
                return true;
            }
            assert!(Instant::now() < deadline, "no {id} in the export panel");
            thread::sleep(Duration::from_millis(2));
        }
    };
    // What the panel asked of the coordinator so far; waits up to `wait`
    // for `operation` to be among it.
    let seen = std::cell::RefCell::new(Vec::<String>::new());
    let asked = |panels: &Builtins, operation: &str, wait: Duration| {
        let deadline = Instant::now() + wait;
        loop {
            seen.borrow_mut().extend(
                panels
                    .take_platform_requests()
                    .into_iter()
                    .map(|r| r.operation),
            );
            if seen.borrow().iter().any(|o| o == operation) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(2));
        }
    };
    // The encoders are checked on a worker; Export is enabled once they
    // are (the app publishes again when the check wakes it).
    let checked = Instant::now() + Duration::from_secs(60);
    loop {
        for (_, ticket) in panels.publish() {
            finish(ticket.unwrap());
        }
        let p = panels
            .take_publications()
            .into_iter()
            .rfind(|p| p.panel == "export");
        let enabled = p.as_ref().is_some_and(|p| {
            p.surface.nodes().values().any(|n| {
                n.props.get("id").and_then(Value::as_str) == Some("export.start")
                    && n.props.get("disabled") != Some(&Value::Bool(true))
            })
        });
        if p.is_some() {
            *shown.borrow_mut() = p;
        }
        if enabled {
            break;
        }
        assert!(Instant::now() < checked, "Export never enabled");
        thread::sleep(Duration::from_millis(20));
    }
    assert!(press(&panels, "export.start"));
    assert!(
        asked(&panels, "export.begin", Duration::from_secs(10)),
        "{:?} {:?}",
        seen.borrow(),
        panels.take_errors()
    );
    // Choosing the destination: the slim progress row and its Cancel are
    // absent until work can be cancelled. The save panel owns this choice.
    finish(panels.observe_export(json!({"phase":"choosingDestination"})).unwrap());
    let choosing = panels.take_publications().into_iter().rfind(|p| p.panel == "export").unwrap();
    assert!(!choosing.surface.nodes().values().any(|n| n.props.get("id").and_then(Value::as_str) == Some("export.cancel")));
    *shown.borrow_mut() = Some(choosing);
    assert!(!asked(&panels, "export.cancel", Duration::from_millis(300)));
    // The destination is chosen and the export waits: the coordinator says
    // so before it waits, and Cancel reaches it.
    finish(panels.observe_export(json!({"phase":"preparing"})).unwrap());
    thread::sleep(Duration::from_millis(100));
    assert!(press(&panels, "export.cancel"), "Cancel while it waits");
    assert!(asked(&panels, "export.cancel", Duration::from_secs(10)));
    assert!(panels.take_errors().is_empty());
}

#[test]
fn a_finished_export_reopens_as_a_fresh_sheet() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("export").unwrap());
    finish(panels.show("export").unwrap());
    panels.take_publications();
    // The coordinator's observations, in its order: progress up to the last
    // frame, then the terminal run once the file is written.
    for run in [
        json!({"phase":"preparing"}),
        json!({"phase":"rendering","frame":150,"total":300,"elapsed":1}),
        json!({"phase":"rendering","frame":300,"total":300,"elapsed":2}),
        json!({"phase":"done","path":"/tmp/Synthetic Film.mp4"}),
    ] {
        finish(panels.observe_export(run).unwrap());
    }
    panels.take_publications();
    finish(panels.show("export").unwrap());
    let text = text_of(&panels, "export");
    assert!(!text.iter().any(|t| t.starts_with("Exporting")), "{text:?}");
    assert!(text.iter().any(|t| t == "Export"), "{text:?}");
    assert!(panels.take_errors().is_empty());
}
#[path = "timeline_tests.rs"]
mod timeline;
fn select_layer(kernel: &pm_kernel::KernelHandle, id: &str) {
    let ack = kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec![id.into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
}

#[test]
fn the_output_setting_reaches_the_kernel_and_unlocks_its_peak() {
    use pm_protocol::color::ProjectOutput;
    let actor = actor();
    let kernel = actor.handle();
    let identity = pm_surface::host_api::Identity {
        realm: "settings-output".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "settings", false).unwrap();
    let row = |publication: &serde_json::Value, id: &str| {
        publication["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()
            .clone()
    };
    let publication = backend.settings_snapshot().unwrap();
    let output = row(&publication, "project.output");
    assert_eq!(output["value"], json!("sdr"));
    assert_eq!(output["control"], json!("choice"));
    assert_eq!(
        output["options"],
        json!([{"v":"sdr","label":"SDR Rec. 709"},{"v":"pq","label":"HDR PQ"},{"v":"hlg","label":"HDR HLG"}])
    );
    assert_eq!(
        row(&publication, "project.masteringPeak")["disabled"],
        json!(true)
    );
    let mut revision = publication["revision"].clone();
    for (id, choice) in [
        ("hlg", ProjectOutput::Hlg),
        ("pq", ProjectOutput::Pq),
        ("sdr", ProjectOutput::Sdr),
    ] {
        let models::NativeCommand::Kernel(request) = backend.native_command("panel.settings", &json!({"revision":revision,"action":{"type":"write","id":"project.output","value":id}})).unwrap() else { panic!("actor request") };
        let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
        assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
        let root = kernel.published("synthetic").unwrap();
        let root = root.snapshot.root().unwrap();
        assert_eq!(
            pm_render::composite::project_color(root).unwrap().output(),
            choice
        );
        let publication = backend.settings_snapshot().unwrap();
        revision = publication["revision"].clone();
        assert_eq!(row(&publication, "project.output")["value"], json!(id));
        assert_eq!(
            row(&publication, "project.masteringPeak")["disabled"],
            json!(!choice.hdr())
        );
        if choice.hdr() {
            assert_eq!(row(&publication, "project.colorDepth")["value"], json!(32));
        }
    }
    assert!(backend.native_command("panel.settings", &json!({"revision":revision,"action":{"type":"write","id":"project.output","value":"aces"}})).is_err());
}

#[test]
fn project_color_depth_uses_real_kernel_receipts_and_one_undo() {
    let actor = actor();
    let kernel = actor.handle();
    let identity = pm_surface::host_api::Identity {
        realm: "settings-depth".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "settings", false).unwrap();
    let publication = backend.settings_snapshot().unwrap();
    let row = publication["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "project.colorDepth")
        .unwrap();
    assert_eq!(row["options"][2], json!({"v":32,"label":"32-bit float"}));
    // A project without a depth renders at 16 bits: the row says so.
    assert_eq!(row["value"], json!(16));
    for value in [json!(12), json!("16"), json!(16.5), json!(null)] {
        assert!(backend.native_command("panel.settings", &json!({"revision":publication["revision"],"action":{"type":"write","id":"project.colorDepth","value":value}})).is_err());
    }
    let before = kernel
        .published("synthetic")
        .unwrap()
        .snapshot
        .root()
        .unwrap()
        .to_value();
    let models::NativeCommand::Kernel(request) = backend.native_command("panel.settings", &json!({"revision":publication["revision"],"action":{"type":"write","id":"project.colorDepth","value":32}})).unwrap() else { panic!("actor request") };
    assert_eq!(
        kernel
            .published("synthetic")
            .unwrap()
            .snapshot
            .root()
            .unwrap()
            .to_value(),
        before
    );
    let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
    assert_eq!(
        kernel
            .published("synthetic")
            .unwrap()
            .snapshot
            .root()
            .unwrap()
            .get("colorDepth")
            .unwrap()
            .to_value(),
        pm_model::Value::Number(32.)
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
        kernel
            .published("synthetic")
            .unwrap()
            .snapshot
            .root()
            .unwrap()
            .to_value(),
        before
    );
}

#[test]
fn properties_independent_corners_seed_from_uniform_radius_in_one_actor_edit() {
    let actor = actor();
    let kernel = actor.handle();
    select_layer(&kernel, "a");
    let mut patch = pm_model::Map::new();
    patch.insert("shape", "rect".into());
    patch.insert("radius", 17.5.into());
    patch.insert("independentCorners", false.into());
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                pm_kernel::Call::Transact {
                    label: None,
                    expected_revision: None,
                    body: pm_kernel::WriteBody::Commands(vec![
                        pm_kernel::ContentCommand::Set {
                            layer_id: "a".into(),
                            patch,
                            time: 0.,
                        }
                        .into(),
                    ]),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let mut model = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    );
    let mut presenter = properties::Properties::default();
    let publication = presenter.snapshot(&mut model, 0., false).unwrap();
    let row = publication["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["rows"].as_array().unwrap())
        .find(|r| r["id"] == "content.independentCorners")
        .unwrap();
    let request = presenter
        .write(
            &mut model,
            Caller::native(),
            row["control"]["binding"]["handle"].as_str().unwrap(),
            true.into(),
            0.,
        )
        .unwrap();
    let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
    model.sync(kernel.published("synthetic").unwrap());
    let layer = model.layer("a").unwrap();
    for field in ["radiusTL", "radiusTR", "radiusBL", "radiusBR"] {
        assert_eq!(
            layer.get("d").unwrap().get(field).unwrap().as_f64(),
            Some(17.5)
        );
    }
    let publication = presenter.snapshot(&mut model, 0., false).unwrap();
    assert_eq!(
        publication["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["rows"].as_array().unwrap())
            .filter(|r| r["id"]
                .as_str()
                .is_some_and(|s| s.starts_with("content.radius")))
            .count(),
        4
    );
    kernel
        .call(
            "synthetic",
            Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
        )
        .wait()
        .unwrap()
        .unwrap();
    model.sync(kernel.published("synthetic").unwrap());
    assert_eq!(
        model
            .layer("a")
            .unwrap()
            .get("d")
            .unwrap()
            .get("independentCorners")
            .unwrap()
            .as_bool(),
        Some(false)
    );
}

fn register_synthetic_effect(kernel: &pm_kernel::KernelHandle) {
    kernel.state_transaction(pm_kernel::state::StateTransaction {
        expected_revision: None,
        ops: vec![pm_kernel::state::StateOp::Register { registry:"effects".into(), entry: pm_kernel::state::Registration {
            project: None,
            token:"synthetic-effect-token".into(), owner:Caller::native().writer,
            id:"synthetic.glow".into(), definition: data::model(&json!({"label":"Synthetic Glow","version":1,"params":[{"k":"amount","label":"Amount","type":"number","def":5,"step":0.25},{"k":"tint","label":"Tint","type":"color","def":"#FF0000"},{"k":"enabled","label":"Enabled","type":"toggle","def":true},{"k":"mode","label":"Mode","type":"select","def":"a","options":[{"v":"a","label":"A"},{"v":"b","label":"B"}]},{"k":"label","label":"Label","type":"text","def":"Authored"}]})).unwrap(),
        }}],
    }).wait().unwrap().unwrap();
}

#[test]
fn palette_effect_loads_the_viewer_catalog_on_first_use() {
    let actor = actor();
    let kernel = actor.handle();
    register_synthetic_effect(&kernel);
    let mut panels = Builtins::new(kernel, "synthetic", || {}).unwrap();
    finish(panels.mount("viewer").unwrap());
    // Simulate a viewer mounted without an inspector or effect catalog.
    panels.backend("viewer").unwrap().shared().model = None;
    let commands = panels
        .effect_commands("viewer", "a", "synthetic.glow", 0.)
        .unwrap();
    assert_eq!(commands.len(), 1);
}

#[test]
fn properties_header_add_effect_uses_native_menu_then_real_actor_transaction() {
    let actor = actor();
    let kernel = actor.handle();
    register_synthetic_effect(&kernel);
    select_layer(&kernel, "a");
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("inspector").unwrap());
    let publication = panels.take_publications().pop().unwrap();
    let button = publication
        .surface
        .nodes()
        .values()
        .find(|n| n.props.get("id").and_then(Value::as_str) == Some("inspector:add-effect"))
        .unwrap();
    finish(
        panels
            .event(
                "inspector",
                publication.generation,
                publication.surface.revision(),
                button.id,
                "click",
                EventDetail::default(),
            )
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    let request = loop {
        if let Some(request) = panels
            .take_platform_requests()
            .into_iter()
            .find(|r| r.operation == "effectMenu")
        {
            break request;
        }
        assert!(Instant::now() < deadline, "native menu was not enqueued");
        thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(request.panel, "inspector");
    let effect_count = || {
        let p = kernel.published("synthetic").unwrap();
        let root = p.snapshot.root().unwrap();
        let loc = pm_kernel::model::find_layer(root, "a").unwrap();
        pm_kernel::model::layer_at(root, &loc)
            .unwrap()
            .get("fx")
            .unwrap()
            .to_value()
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(effect_count(), 0);
    panels.platform_reply(request.id, Ok(json!("synthetic.glow")));
    loop {
        if effect_count() == 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "chosen effect did not reach the kernel: {:?}",
            panels.take_errors()
        );
        // Publish on the worker also polls actual actor receipts.
        for (_, ticket) in panels.publish() {
            finish(ticket.unwrap());
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(panels.take_errors().is_empty());
}

#[test]
fn effect_controls_native_binding_and_diamond_use_published_playhead() {
    let actor = actor();
    let kernel = actor.handle();
    register_synthetic_effect(&kernel);
    select_layer(&kernel, "a");
    let mut setup = data::Backend::new(
        kernel.clone(),
        pm_surface::host_api::Identity {
            realm: "effect-setup".into(),
            generation: 1,
            project: "synthetic".into(),
        },
        "layer-effects",
        false,
    )
    .unwrap();
    setup.sync().unwrap();
    let request = setup
        .model
        .as_mut()
        .unwrap()
        .add_effect_at(Caller::native(), "a", "synthetic.glow", 0.)
        .unwrap();
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    panels.update_facts(json!({"time":2.25,"playing":false,"stage":[640.,360.]}));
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
    let parameter = projection["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == "parameter")
        .unwrap()["parameter"]
        .clone();
    let handle = parameter["binding"].as_str().unwrap();
    finish(panels.write("layer-effects", handle, json!(7.5)).unwrap());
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
    let args = json!({"documentId":projection["documentId"],"revision":projection["revision"],"layer":"a","intent":{"type":"parameter","id":parameter["id"],"action":"diamond"}});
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
    let p = kernel.published("synthetic").unwrap();
    let mut model = pm_panel_inspector::Inspector::new(p, Default::default());
    let id = pm_panel_inspector::PropertyId::from_value(
        &pm_model::json::parse(parameter["id"].as_str().unwrap()).unwrap(),
    )
    .unwrap();
    let state = model
        .binding_state(&pm_panel_inspector::Binding::Property(id.clone()), 2.25)
        .unwrap();
    assert_eq!(state.value.as_f64(), Some(7.5));
    assert!(state.key_at_playhead);
    assert!(
        !model
            .binding_state(&pm_panel_inspector::Binding::Property(id), 0.)
            .unwrap()
            .key_at_playhead
    );
    // A selection change invalidates the registered native field lease.
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec![],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let ticket = panels.write("layer-effects", handle, json!(99.)).unwrap();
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

#[test]
fn properties_row_menu_separators_do_not_replace_the_following_actions() {
    let (operation, options) = inspector_platform("inspector", &json!({"operation":"inspector","input":{"type":"row-menu","items":[
        {"action":"add-key","label":"Add Keyframe at Playhead","enabled":true},
        {"action":"edit-expression","label":"Add Expression…","enabled":true,"separatorBefore":true},
        {"action":"reset","label":"Reset","enabled":false,"separatorBefore":true}
    ]}})).map(|(op, input)| (op.to_owned(), input)).unwrap();
    assert_eq!(operation, "contextMenu");
    assert_eq!(options.as_array().unwrap().len(), 5);
    assert!(options[1].is_null());
    assert_eq!(options[2]["id"], "edit-expression");
    assert!(options[3].is_null());
    assert_eq!(options[4]["id"], "reset");
    assert_eq!(options[4]["disabled"], true);
}

#[test]
fn viewer_repeated_publications_keep_usable_native_tickets_until_model_changes() {
    let actor = actor();
    let kernel = actor.handle();
    let identity = pm_surface::host_api::Identity {
        realm: "viewer-tickets".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "viewer", false).unwrap();
    let first = backend.viewer_snapshot().unwrap();
    for _ in 0..10 {
        assert_eq!(backend.viewer_snapshot().unwrap(), first);
    }
    let args = json!({"ticket":first["model"]["ticket"],"element":"viewer.zoom","argument":2});
    let models::NativeCommand::State(tx) = backend
        .native_command("viewer.chrome.drive", &args)
        .unwrap()
    else {
        panic!("actor state write")
    };
    kernel.state_transaction(tx).wait().unwrap().unwrap();
    let updated = backend.viewer_snapshot().unwrap();
    assert_ne!(updated["model"]["ticket"], first["model"]["ticket"]);
    assert_eq!(updated["model"]["shownZoom"], 2.);
    assert!(
        backend
            .native_command("viewer.chrome.drive", &args)
            .is_err()
    );
    std::sync::Arc::make_mut(&mut backend.native.facts)["stage"] = json!([800., 600.]);
    assert_ne!(
        backend.viewer_snapshot().unwrap()["model"]["ticket"],
        updated["model"]["ticket"]
    );
    // Auto's measured playing resolution reaches the Preview Resolution menu.
    assert_eq!(
        backend.viewer_snapshot().unwrap()["model"]["quality"],
        "auto"
    );
    std::sync::Arc::make_mut(&mut backend.native.facts)["effectiveQuality"] = json!(0.5);
    assert_eq!(
        backend.viewer_snapshot().unwrap()["model"]["effectiveQuality"],
        0.5
    );
}

/// One set of play controls on screen: with a timeline in the workspace the
/// viewer publishes no transport (no play buttons, no timecode); without one,
/// it carries both. Unknown (before the first layout) keeps the viewer's.
#[test]
fn viewer_studio_badge_requires_active_work_even_without_a_progress_report() {
    let actor = actor();
    let kernel = actor.handle();
    let call = pm_kernel::Call::Transact {
        label: None,
        expected_revision: None,
        body: pm_kernel::WriteBody::Commands(vec![pm_kernel::Scene3dCommand::Apply {
            comp: None,
            args: data::model(&json!({
                "operation":"add_object","id":"box","object":{"source":{"primitive":"box"}}
            })).unwrap(),
            selection: vec![],
            time: 0.,
            autokey: false,
        }.into()]),
    };
    kernel.call("synthetic", Request::new(Caller::native(), call)).wait().unwrap().unwrap();
    let identity = pm_surface::host_api::Identity {
        realm: "viewer-render-status".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel, identity, "viewer", false).unwrap();
    let mut publish = |facts: Value| {
        backend.native.facts = Arc::new(facts);
        backend.viewer_snapshot().unwrap()["model"]["studio"].clone()
    };
    let idle = publish(json!({"playing":false}));
    assert_eq!(idle["hasScene"], true);
    assert!(idle["render"].is_null());
    let job = json!({"id":1,"width":1920,"height":1080});
    let active = publish(json!({"studioRender":job}));
    assert_eq!(active["render"], job);
    assert_eq!(publish(json!({"studioRender":job,"playing":true})), idle);
    assert_eq!(publish(json!({"studioRefineProgress":{"stage":"sampling"}})), idle);
    assert_eq!(publish(json!({})), idle);
}

#[test]
fn the_viewer_shows_transport_only_when_no_timeline_is_shown() {
    let actor = actor();
    let kernel = actor.handle();
    let identity = pm_surface::host_api::Identity {
        realm: "viewer-transport".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "viewer", false).unwrap();
    assert!(backend.viewer_snapshot().unwrap()["host"]["transport"].is_object());
    std::sync::Arc::make_mut(&mut backend.native.facts)["timelineShown"] = json!(true);
    assert!(backend.viewer_snapshot().unwrap()["host"]["transport"].is_null());
    std::sync::Arc::make_mut(&mut backend.native.facts)["timelineShown"] = json!(false);
    let shown = backend.viewer_snapshot().unwrap();
    assert!(shown["host"]["transport"]["timecode"].is_string());
}

/// "When I adjust position of the camera, it rotates the view" (Chike,
/// 2026-11-14): a camera aims at its point of interest, so moving it re-aims
/// it. Properties shows the point in target mode and rotation in both modes.
/// The Studio command still switches modes without moving the view.
#[test]
fn camera_position_only_translates_once_auto_orient_is_off() {
    let actor = actor();
    let kernel = actor.handle();
    let run = |args: Value| {
        let call = pm_kernel::Call::Transact {
            label: None,
            expected_revision: None,
            body: pm_kernel::WriteBody::Commands(vec![
                pm_kernel::Scene3dCommand::Apply {
                    comp: None,
                    args: data::model(&args).unwrap(),
                    selection: vec![],
                    time: 0.,
                    autokey: false,
                }
                .into(),
            ]),
        };
        let ack = kernel
            .call("synthetic", Request::new(Caller::native(), call))
            .wait()
            .unwrap()
            .unwrap();
        if let pm_kernel::Reply::Throw(e) = &ack.reply {
            panic!("{args}: {e}");
        }
    };
    run(json!({"operation":"add_object","id":"ui","object":{"source":{"primitive":"box"}}}));
    run(
        json!({"operation":"add_camera","id":"cam","camera":{"p":{"x":0,"y":0,"z":50,"targetX":0,"targetY":0,"targetZ":0,"fov":13}}}),
    );
    let mut presenter = properties::Properties::default();
    select_layer(&kernel, "cam");
    let publish = |presenter: &mut properties::Properties| {
        let mut model = pm_panel_inspector::Inspector::new(
            kernel.published("synthetic").unwrap(),
            Default::default(),
        );
        let publication = presenter.snapshot(&mut model, 0., false).unwrap();
        (model, publication)
    };
    let row = |p: &Value, id: &str| {
        p["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["rows"].as_array().unwrap())
            .find(|r| r["id"] == id)
            .cloned()
    };
    let transform = |p: &Value| -> Vec<String> {
        p["sections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "transform")
            .unwrap()["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["label"].as_str().unwrap().to_owned())
            .collect()
    };
    let write = |presenter: &properties::Properties,
                 model: &mut pm_panel_inspector::Inspector,
                 row: &Value,
                 axis: usize,
                 value: Value| {
        let handle = row["control"]["binding"]["handle"]
            .as_str()
            .or(row["control"]["axes"][axis]["binding"]["handle"].as_str())
            .unwrap();
        let request = presenter
            .write(
                model,
                Caller::native(),
                handle,
                data::model(&value).unwrap(),
                0.,
            )
            .unwrap();
        let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
        if let pm_kernel::Reply::Throw(e) = &ack.reply {
            panic!("{value}: {e}");
        }
    };
    let orient = |mode: &str| {
        let published = kernel.published("synthetic").unwrap();
        let (label, commands) =
            pm_panel_studio3d::properties::command(&published, 0., "3d.autoOrient", json!(mode))
                .unwrap();
        let request = Request::new(
            Caller::native(),
            pm_kernel::Call::Transact {
                label: Some(label),
                expected_revision: None,
                body: pm_kernel::WriteBody::Commands(commands),
            },
        );
        let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
        assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
    };
    // Where the shot camera stands and which way it looks.
    let view = || {
        let p = kernel.published("synthetic").unwrap();
        let r = pm_kernel::commands::scene3d::resolve_scene(
            &p.snapshot,
            p.snapshot.open_comp().as_deref(),
            0.,
        )
        .unwrap();
        let at = r.camera_position.unwrap();
        let t = r.targets[r.camera_id.as_ref().unwrap()];
        let d = [t[0] - at[0], t[1] - at[1], t[2] - at[2]];
        let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        (at, [d[0] / l, d[1] / l, d[2] / l])
    };
    let close = |a: [f64; 3], b: [f64; 3]| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-9);

    // Cameras are rotation-only (no Point of Interest): Position only slides
    // the camera without re-aiming it.
    let (mut model, p) = publish(&mut presenter);
    assert_eq!(transform(&p), ["Position", "Rotation"]);
    assert!(row(&p, "3d.autoOrient").is_none());
    let rotation = row(&p, "rotation3d").unwrap();
    let axes = rotation["control"]["axes"].as_array().unwrap();
    assert_eq!(axes.len(), 3);
    for (axis, (label, path)) in
        axes.iter()
            .zip([("X", "rotation.x"), ("Y", "rotation.y"), ("Z", "rotation")])
    {
        assert_eq!(axis["axis"], label);
        assert_eq!(axis["binding"]["channels"], json!([path]));
        assert_eq!(axis["unit"], "°");
        assert_eq!(axis["precision"], 2);
    }
    let before = view();
    write(
        &presenter,
        &mut model,
        &row(&p, "position").unwrap(),
        0,
        json!(8.25),
    );
    let moved = view();
    assert!(
        close(moved.1, before.1),
        "orientation unchanged when moving camera: {:?} -> {:?}",
        before.1,
        moved.1
    );
    assert!(
        close(moved.0, [8.25, before.0[1], before.0[2]]),
        "{:?}",
        moved.0
    );

    let (_, p) = publish(&mut presenter);
    let position = row(&p, "position").unwrap();
    assert_eq!(position["control"]["axes"][0]["value"], 8.25);
    assert_eq!(position["control"]["axes"][0]["precision"], 2);
    assert_eq!(position["control"]["axes"][2]["axis"], "Z");

    // Legacy autoOrient command still keeps the view without jumping, while
    // Properties stays rotation-only without Point of Interest.
    orient("target");
    let back = view();
    assert!(
        close(back.0, moved.0) && close(back.1, moved.1),
        "{moved:?} -> {back:?}"
    );
    let (_, p) = publish(&mut presenter);
    assert_eq!(transform(&p), ["Position", "Rotation"]);

    let (mut model, _) = publish(&mut presenter);
    let request = presenter
        .intent(
            &mut model,
            Caller::native(),
            &json!({"type":"key","row":"rotation3d"}),
            0.,
        )
        .unwrap()
        .unwrap();
    let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
    let (_, p) = publish(&mut presenter);
    let rotation = row(&p, "rotation3d").unwrap();
    assert_eq!(rotation["animation"], "key-at-playhead");
    assert!(
        rotation["control"]["axes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|axis| axis["animation"] == "key-at-playhead")
    );

    let request = Request::new(
        Caller::native(),
        pm_kernel::Call::Transact {
            label: None,
            expected_revision: None,
            body: pm_kernel::WriteBody::Commands(
                ["position.x", "rotation.y"]
                    .into_iter()
                    .map(|channel| {
                        pm_kernel::PropertyCommand::SetExpression {
                            layer_id: "cam".into(),
                            channel: channel.into(),
                            expression: Some("value + 0.25".into()),
                        }
                        .into()
                    })
                    .collect(),
            ),
        },
    );
    let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert!(
        !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
        "{:?}",
        ack.reply
    );
    let (mut model, p) = publish(&mut presenter);
    for id in ["position", "rotation3d"] {
        assert_eq!(row(&p, id).unwrap()["expression"]["source"], "value + 0.25");
    }
    let request = presenter
        .intent(
            &mut model,
            Caller::native(),
            &json!({"type":"row-action","row":"position","action":"separate-dimensions"}),
            0.,
        )
        .unwrap()
        .unwrap();
    let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert!(
        !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
        "{:?}",
        ack.reply
    );
    let (_, p) = publish(&mut presenter);
    assert_eq!(row(&p, "position").unwrap()["separateDimensions"], true);
}

#[test]
fn media_completion_reaches_actor_with_actual_originals_and_relink_undo_keeps_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let actor = KernelActor::spawn(KernelConfig {
        journal_root: Some(dir.path().join("journals")),
        ..Default::default()
    });
    let kernel = actor.handle();
    let profile = dir.path().join("profile");
    kernel
        .shell(pm_kernel::session::ShellCall::AttachLibrary {
            profile: profile.clone(),
            format: pm_kernel::persistence::DiskFormat::V1_2,
            electron_profile: None,
        })
        .wait()
        .unwrap()
        .unwrap();
    let project=pm_model::json::parse(r#"{"id":"synthetic","name":"Synthetic","w":640,"h":360,"fps":30,"dur":5,"layers":[],"comps":{},"assets":{}}"#).unwrap();
    kernel
        .open("synthetic", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    let archive = pm_kernel::media_archive::Archive::open(&profile).unwrap();
    let original = |name: &str, bytes: &[u8]| {
        let source = dir.path().join(name);
        std::fs::write(&source, bytes).unwrap();
        archive
            .retain_path(
                &source,
                "application/octet-stream",
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap()
    };
    let panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    let catalog =
        pm_panel_media::Catalog::published(&kernel.published("synthetic").unwrap()).unwrap();
    let first = original("first.bin", b"first complete original");
    let stored_version = first.version().to_owned();
    let stored=RetainedAsset{id:"imported-image".into(),metadata:data::model(&json!({"name":"Synthetic.bin","kind":"image","mimeType":"application/octet-stream","w":80,"h":40,"future":{"keep":true}})).unwrap(),original:first,previous:None};
    let ack = panels
        .admit_media(
            &catalog.stamp,
            vec![stored],
            &Default::default(),
            None,
            vec![],
            Caller::native(),
        )
        .unwrap()
        .wait()
        .unwrap()
        .unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)), "{ack:?}");
    assert!(ack.notice.is_none(), "{ack:?}");
    let imported = kernel.published("synthetic").unwrap();
    let catalog = pm_panel_media::Catalog::published(&imported).unwrap();
    use pm_panel_media::MediaRuntime;
    let unknown = pm_panel_media::readiness::ObservedRuntime::default();
    assert_eq!(
        unknown.state(&catalog.stamp, "imported-image").availability,
        pm_panel_media::Availability::Unknown
    );
    let prior = archive
        .retain_entry(imported.media.get("imported-image").unwrap())
        .unwrap();
    let replacement = original("replacement.bin", b"replacement complete original");
    let replacement_version = replacement.version().to_owned();
    let ack=panels.admit_media(&catalog.stamp,vec![RetainedAsset{id:"worker-temp-id".into(),metadata:data::model(&json!({"name":"Relinked.bin","kind":"image","mimeType":"application/octet-stream","w":100,"h":50})).unwrap(),original:replacement,previous:Some(prior)}],&Default::default(),Some("imported-image".into()),vec![],Caller::native()).unwrap().wait().unwrap().unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)), "{ack:?}");
    assert!(ack.notice.is_none(), "{ack:?}");
    let relinked = kernel.published("synthetic").unwrap();
    let meta = relinked
        .snapshot
        .root()
        .unwrap()
        .get("assets")
        .unwrap()
        .get("imported-image")
        .unwrap()
        .to_value();
    assert_eq!(
        meta.get("originalVersion")
            .and_then(pm_model::Value::as_str),
        Some(replacement_version.as_str())
    );
    assert_eq!(
        meta.get("future").unwrap().get("keep"),
        Some(&pm_model::Value::Bool(true))
    );
    let copied = dir.path().join("new-copy");
    relinked
        .media
        .get("imported-image")
        .unwrap()
        .copy_to(&copied)
        .unwrap();
    assert_eq!(
        std::fs::read(copied).unwrap(),
        b"replacement complete original"
    );
    let stale = original("stale.bin", b"stale original");
    let retained_path = stale.path();
    assert!(
        panels
            .admit_media(
                &catalog.stamp,
                vec![RetainedAsset {
                    id: "stale".into(),
                    metadata: data::model(&json!({"name":"Stale.bin","kind":"image"})).unwrap(),
                    original: stale,
                    previous: None
                }],
                &Default::default(),
                None,
                vec![],
                Caller::native()
            )
            .is_err()
    );
    assert_eq!(std::fs::read(retained_path).unwrap(), b"stale original");
    kernel
        .call(
            "synthetic",
            Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
        )
        .wait()
        .unwrap()
        .unwrap();
    let undone = kernel.published("synthetic").unwrap();
    let copied = dir.path().join("old-copy");
    undone
        .media
        .get("imported-image")
        .unwrap()
        .copy_to(&copied)
        .unwrap();
    assert_eq!(std::fs::read(copied).unwrap(), b"first complete original");
    assert_eq!(
        undone
            .snapshot
            .root()
            .unwrap()
            .get("assets")
            .unwrap()
            .get("imported-image")
            .unwrap()
            .get("originalVersion")
            .and_then(|n| match n.kind() {
                pm_model::NodeKind::String(s) => s.as_str(),
                _ => None,
            }),
        Some(stored_version.as_str())
    );
    assert!(
        undone
            .snapshot
            .root()
            .unwrap()
            .get("nativeMediaVersions")
            .is_some()
    );
}

#[test]
fn effect_controls_edits_every_supported_scalar_type_through_registered_native_fields() {
    let actor = actor();
    let kernel = actor.handle();
    register_synthetic_effect(&kernel);
    select_layer(&kernel, "a");
    let mut setup = data::Backend::new(
        kernel.clone(),
        pm_surface::host_api::Identity {
            realm: "effect-scalars".into(),
            generation: 1,
            project: "synthetic".into(),
        },
        "layer-effects",
        false,
    )
    .unwrap();
    setup.sync().unwrap();
    let request = setup
        .model
        .as_mut()
        .unwrap()
        .add_effect_at(Caller::native(), "a", "synthetic.glow", 0.)
        .unwrap();
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("layer-effects").unwrap());
    for (label, value) in [
        ("Amount", json!(8.25)),
        ("Tint", json!("#123456")),
        ("Enabled", json!(false)),
        ("Mode", json!("b")),
        ("Label", json!("日本🙂\nSecond line")),
    ] {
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
        let parameter = projection["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["kind"] == "parameter" && r["parameter"]["label"] == label)
            .unwrap()["parameter"]
            .clone();
        assert_eq!(parameter["readonly"], false);
        finish(
            panels
                .write(
                    "layer-effects",
                    parameter["binding"].as_str().unwrap(),
                    value.clone(),
                )
                .unwrap(),
        );
        let after = panels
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
        let actual = after["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["kind"] == "parameter" && r["parameter"]["label"] == label)
            .unwrap()["parameter"]["value"]
            .clone();
        assert_eq!(actual, value);
    }
    assert!(panels.take_errors().is_empty());
}

#[test]
fn collapsed_properties_dispose_native_binding_capabilities() {
    let actor = actor();
    let kernel = actor.handle();
    select_layer(&kernel, "a");
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("inspector").unwrap());
    let act = |panels: &mut Builtins, intent: Value| {
        let script = format!("__pmBuiltin.command('panel.inspector',{intent})");
        finish(panels.realms.lock().unwrap().get("inspector").unwrap().eval(&script).unwrap());
    };
    let handle = |panels: &mut Builtins, field: &dyn Fn(&str) -> bool| {
        panels
            .take_publications()
            .pop()
            .unwrap()
            .surface
            .nodes()
            .values()
            .find(|n| n.props.get("id").and_then(Value::as_str).is_some_and(field))
            .unwrap()
            .props["binding"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let write = |panels: &mut Builtins, handle: &str| {
        let ticket = panels.write("inspector", handle, json!(77.)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(result) = ticket.try_take() {
                return result.is_ok();
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
    };
    let collapse = |section: &str| json!({"type":"collapse","section":section,"collapsed":true});
    // Opacity is Transform's in the model and stands in Appearance, which folds
    // by itself: it can still be edited.
    let opacity = handle(&mut panels, &|id| id == "value:opacity:0");
    act(&mut panels, collapse("transform"));
    assert!(write(&mut panels, &opacity));
    act(&mut panels, json!({"type":"section-action","section":"masks","action":"mask"}));
    let feather = handle(&mut panels, &|id| id.starts_with("value:m.") && id.contains(".feather"));
    act(&mut panels, collapse("masks"));
    let before = kernel.published("synthetic").unwrap().revision();
    assert!(!write(&mut panels, &feather));
    assert_eq!(kernel.published("synthetic").unwrap().revision(), before);
}

/// Composition and the parts the panel cuts out of a section (Background,
/// Stroke) stay closed however often Properties is read or drawn again.
#[test]
fn closed_property_sections_stay_closed() {
    let actor = actor();
    let published = actor.handle().published("synthetic").unwrap();
    let mut model = pm_panel_inspector::Inspector::new(published, Default::default());
    let mut presenter = properties::Properties::default();
    let first = presenter.snapshot(&mut model, 0., false).unwrap();
    assert_eq!(first["sections"][0]["id"], "composition");
    assert_eq!(first["sections"][0]["collapsed"], false);
    assert!(first.get("folds").is_none());
    for section in ["composition", "part:background"] {
        let closed = json!({"type":"collapse","section":section,"collapsed":true});
        assert!(presenter.intent(&mut model, pm_kernel::Caller::native(), &closed, 0.).unwrap().is_none());
    }
    for _ in 0..2 {
        let next = presenter.snapshot(&mut model, 0., false).unwrap();
        assert_eq!(next["sections"][0]["collapsed"], true);
        assert_eq!(next["folds"], json!({"background": true}));
    }
}

/// An opened sound shows its gain and fades, an effect its registered name
/// and settings: rows with a value to edit, though nothing has keys yet.
#[test]
fn timeline_groups_name_and_bind_what_they_hold() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let project = pm_model::json::parse(&json!({
        "id": "P", "name": "Groups", "w": 32, "h": 18, "fps": 30, "dur": 4, "comps": {},
        "assets": {"s": {"id":"s","type":"audio","name":"Song.wav","duration":4}},
        "layers": [
            {"id":"song","type":"audio","name":"Song","from":0,"dur":4,"d":{"asset":"s"}},
            {"id":"plate","type":"solid","name":"Plate","from":0,"dur":4,"d":{"w":8,"h":8,"color":"#ff0000"},
             "p":{"opacity":{"v":100,"kf":[]},"rotation":{"v":0,"kf":[]}},
             "fx":[{"id":"f1","type":"blur","on":true,"p":{"amount":{"v":4,"kf":[]}}}]}]
    }).to_string()).unwrap();
    kernel.open("P", OpenSource::Untitled(project)).wait().unwrap().unwrap();
    let identity = pm_surface::host_api::Identity {
        realm: "groups-timeline".into(), generation: 1, project: "P".into(),
    };
    let mut backend = data::Backend::new(kernel, identity, "timeline", false).unwrap();
    let request = json!({"first": 0, "visible": 40});
    backend.timeline_frame(&request).unwrap();
    {
        let model = &mut backend.native.timeline.as_mut().unwrap().model;
        for (layer, sections) in [("song", vec!["audio"]), ("plate", vec!["effects", "fx:f1"])] {
            model.toggle_disclosure(layer).unwrap();
            for section in sections {
                model.set_section_open(layer, section, true).unwrap();
            }
        }
    }
    let frame = backend.timeline_frame(&request).unwrap();
    let rows = frame["window"]["rows"].as_array().unwrap();
    let row = |label: &str| rows.iter().find(|r| r["label"] == label)
        .unwrap_or_else(|| panic!("no {label}: {rows:?}"));
    for (label, section) in [("Audio", "audio"), ("Effects", "effects"), ("Gaussian Blur", "fx:f1")] {
        assert_eq!(row(label)["section"], section);
    }
    for label in ["Gain", "Fade In", "Fade Out", "Blurriness"] {
        assert!(row(label)["axes"][0]["numeric"]["value"].is_number(), "{label}: {}", row(label));
    }
    actor.shutdown();
}

#[test]
fn legacy_project_notes_are_neither_published_nor_editable_in_settings() {
    let dir = tempfile::tempdir().unwrap();
    let actor = KernelActor::spawn(KernelConfig {
        journal_root: Some(dir.path().join("journals")),
        ..Default::default()
    });
    let kernel = actor.handle();
    let project = pm_model::json::parse(r#"{"id":"P","name":"Notes","w":320,"h":180,"fps":30,"dur":2,"layers":[],"assets":{},"comps":{},"memoryEnabled":false,"memory":[{"id":"keep","kind":"fact","text":"Keep this"},{"id":"remove","kind":"fact","text":"Forget this"}]}"#).unwrap();
    kernel
        .open("P", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    let identity = pm_surface::host_api::Identity {
        realm: "settings-forget".into(),
        generation: 1,
        project: "P".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "settings", false).unwrap();
    let before = backend.settings_snapshot().unwrap();
    assert!(before.get("memory").is_none());
    assert!(before["rows"].as_array().unwrap().iter().all(|r| r["id"] != "memory.enabled"));
    for action in [
        json!({"type":"row","id":"memory.forget","action":"remove"}),
        json!({"type":"write","id":"memory.enabled","value":true}),
    ] {
        assert!(backend.native_command("panel.settings", &json!({
            "revision":before["revision"],"action":action
        })).is_err());
    }
    actor.shutdown();
}

/// Settings › Project › Old Notes: only for a project that holds notes, never
/// with what they say, and its presses reach the app for that document.
#[test]
fn old_notes_have_a_row_only_while_the_project_holds_some() {
    let dir = tempfile::tempdir().unwrap();
    let actor = KernelActor::spawn(KernelConfig {
        journal_root: Some(dir.path().join("journals")),
        ..Default::default()
    });
    let kernel = actor.handle();
    let project = pm_model::json::parse(r#"{"id":"P","name":"Notes","w":320,"h":180,"fps":30,"dur":2,"layers":[],"assets":{},"comps":{},"memory":[],"nativeMemoryArchive":[{"id":"old","kind":"fact","text":"Synthetic secret"}]}"#).unwrap();
    kernel.open("P", OpenSource::Untitled(project)).wait().unwrap().unwrap();
    let identity = pm_surface::host_api::Identity {
        realm: "settings-notes".into(),
        generation: 1,
        project: "P".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "settings", false).unwrap();
    let find = |publication: &Value| {
        publication["rows"].as_array().unwrap().iter().find(|r| r["id"] == "project.notes").cloned()
    };
    let before = backend.settings_snapshot().unwrap();
    let row = find(&before).expect("an archived note counts");
    assert_eq!((&row["section"], &row["actionLabel"]), (&json!("project"), &json!("Delete Notes…")));
    assert!(!before.to_string().contains("Synthetic secret"));
    assert!(super::settings::destructive_for_test("notes.delete"));

    let document = kernel.published("P").unwrap().snapshot.doc_id;
    backend.native.platform.clear();
    for action in ["notes.show", "notes.delete"] {
        backend
            .native_command("panel.settings", &json!({
                "revision":before["revision"],
                "action":{"type":"row","id":"project.notes","action":action}
            }))
            .unwrap();
        assert_eq!(
            backend.native.platform.pop(),
            Some(("project.notes".to_owned(), json!({"action":action,"project":"P","document":document})))
        );
    }
    // The press asks; it deletes nothing itself.
    assert!(find(&backend.settings_snapshot().unwrap()).is_some());

    let call = |call: pm_kernel::MemoryCall| {
        kernel
            .call("P", Request::new(pm_kernel::Caller::native(), call).with_document(document))
            .wait()
            .unwrap()
            .unwrap()
    };
    call(pm_kernel::MemoryCall::Clear);
    assert!(find(&backend.settings_snapshot().unwrap()).is_none());
    call(pm_kernel::MemoryCall::RestoreCleared);
    assert!(find(&backend.settings_snapshot().unwrap()).is_some());
    actor.shutdown();
}

#[test]
fn a_third_party_surface_extension_mounts_its_own_realm_and_publishes_through_the_native_path() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = json!({
        "confined": false,
        "sources": {
            "powermove:bundle": "export * from './index.tsx';",
            "index.tsx": "import { jsx } from 'powermove/jsx-runtime';export const view = () => jsx('text', {children:'Synthetic surface'});"
        },
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {"powermove/jsx-runtime":"runtime:powermove/jsx-runtime"}
        }
    });
    finish(
        panels
            .mount_extension("synthetic-surface", &graph, None)
            .unwrap(),
    );
    let publication = panels
        .take_publications()
        .into_iter()
        .find(|p| p.panel == "synthetic-surface")
        .expect("a surface publication");
    assert_eq!(publication.panel, "synthetic-surface");
    // A view is a component: its hooks have somewhere to live.
    let hooks = json!({
        "confined": false,
        "sources": {
            "powermove:bundle": "export * from './index.tsx';",
            "index.tsx": "import { jsx } from 'powermove/jsx-runtime';import { useState } from 'powermove/hooks';export const view = () => jsx('text', {children:'Hooked '+useState(7)[0]});"
        },
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {
                "powermove/jsx-runtime":"runtime:powermove/jsx-runtime",
                "powermove/hooks":"runtime:powermove/hooks"
            }
        }
    });
    finish(
        panels
            .mount_extension("synthetic-hooks", &hooks, None)
            .unwrap(),
    );
    let hooked = panels
        .take_publications()
        .into_iter()
        .find(|p| p.panel == "synthetic-hooks")
        .expect("a hooked publication");
    assert!(
        hooked
            .surface
            .nodes()
            .values()
            .any(|n| n.text == "Hooked 7")
    );
    // Unmounting frees the id for a rebuilt graph.
    assert!(
        panels
            .mount_extension("synthetic-hooks", &hooks, None)
            .is_err()
    );
    panels.unmount_extension("synthetic-hooks");
    finish(
        panels
            .mount_extension("synthetic-hooks", &hooks, None)
            .unwrap(),
    );
    assert!(panels.mount_extension("timeline", &graph, None).is_err());
    let errors = panels.take_errors();
    assert!(errors.is_empty(), "{errors:?}");
}

/// Only built-in panels' bounded queue plumbing skips the operation quota;
/// a third-party surface sharing the broker stays metered for every operation.
#[test]
fn only_built_in_realms_skip_the_quota_for_queue_operations() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let realm = |id: &str| Generation {
        realm: format!("scope:{:?}", RealmKind::V4Extension(id.into())),
        number: 1,
    };
    let broker: &dyn EngineProxy = &*panels.broker;
    for op in [
        "host.enqueue",
        "host.poll",
        "platform.enqueue",
        "platform.poll",
        "surface.chunk",
    ] {
        assert!(!broker.metered(&realm("inspector"), op), "{op}");
        assert!(broker.metered(&realm("synthetic-surface"), op), "{op}");
    }
    assert!(broker.metered(&realm("inspector"), "read"));
    actor.shutdown();
}

fn text_of(panels: &Builtins, panel: &str) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(p) = panels
            .take_publications()
            .into_iter()
            .find(|p| p.panel == panel)
        {
            return p.surface.nodes().values().map(|n| n.text.clone()).collect();
        }
        assert!(Instant::now() < deadline, "no publication for {panel}");
        thread::sleep(Duration::from_millis(2));
    }
}
#[test]
fn a_reloaded_extension_gets_its_hot_data_and_a_fork_takes_a_built_in_panel_and_gives_it_back() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = json!({
        "confined": false,
        "sources": {
            "powermove:bundle": "export * from './index.tsx';",
            "index.tsx": "import { jsx } from 'powermove/jsx-runtime'; let data = {};
                export function activate({ hot }) { data = hot.data; hot.dispose((d) => { d.count = (d.count ?? 0) + 1; }); }
                export const view = () => jsx('text', { children: 'Count ' + (data.count ?? 0) });"
        },
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {"powermove/jsx-runtime":"runtime:powermove/jsx-runtime"}
        }
    });
    finish(
        panels
            .mount_extension("synthetic-hot", &graph, None)
            .unwrap(),
    );
    assert!(text_of(&panels, "synthetic-hot").contains(&"Count 0".to_owned()));
    let data = finish(panels.hot("synthetic-hot").unwrap()).value;
    assert_eq!(
        serde_json::from_str::<Value>(&data).unwrap(),
        json!({"count":1})
    );
    panels.unmount_extension("synthetic-hot");
    finish(
        panels
            .mount_extension("synthetic-hot", &graph, Some(&data))
            .unwrap(),
    );
    assert!(text_of(&panels, "synthetic-hot").contains(&"Count 1".to_owned()));

    // A fork draws the built-in's panel id with the built-in's routes.
    finish(panels.mount_builtin("viewer").unwrap());
    text_of(&panels, "viewer");
    finish(panels.replace("viewer", "viewer-fork", &graph).unwrap());
    assert!(text_of(&panels, "viewer").contains(&"Count 0".to_owned()));
    finish(panels.restore("viewer").unwrap());
    assert!(
        !text_of(&panels, "viewer")
            .iter()
            .any(|t| t.starts_with("Count"))
    );
    assert!(panels.replace("not-a-panel", "fork", &graph).is_err());
    panels.close();
    actor.shutdown();
}

#[test]
fn mounted_native_worker_cannot_adopt_a_reopened_document_reusing_project_and_layer_ids() {
    let actor = actor();
    let handle = actor.handle();
    let mut old = Builtins::new(handle.clone(), "synthetic", || {}).unwrap();
    finish(old.mount("timeline").unwrap());
    let before = handle.published("synthetic").unwrap();
    let source = before.snapshot.document.to_value().unwrap();
    assert!(handle.close("synthetic").wait().unwrap());
    handle
        .open("synthetic", OpenSource::Untitled(source))
        .wait()
        .unwrap()
        .unwrap();
    let reopened = handle.published("synthetic").unwrap();
    assert_ne!(before.snapshot.doc_id, reopened.snapshot.doc_id);
    let intent = serde_json::json!({"type":"switch", "id":pm_panel_timeline::v4::row_id(&pm_panel_timeline::RowId::Layer("a".into())), "name":"visibility"});
    let ticket = old.timeline_action(intent.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let rejected = loop {
        if let Some(result) = ticket.try_take() {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "retired native worker must finish"
        );
        thread::sleep(Duration::from_millis(1));
    };
    assert!(
        rejected.is_err(),
        "Old rendered actions must not be rebound: {rejected:?}"
    );
    let after = handle.published("synthetic").unwrap();
    assert_eq!(
        after.snapshot.document.to_value(),
        reopened.snapshot.document.to_value()
    );
    assert_eq!(after.history.entries, reopened.history.entries);
    assert_eq!(after.dirty, reopened.dirty);
    let mut current = Builtins::new(handle.clone(), "synthetic", || {}).unwrap();
    finish(current.mount("timeline").unwrap());
    finish(current.timeline_action(intent).unwrap());
    let changed = handle.published("synthetic").unwrap();
    let open = changed.snapshot.open_comp();
    assert_eq!(
        pm_kernel::model::comp_node(changed.snapshot.root().unwrap(), open.as_deref())
            .unwrap()
            .get("layers")
            .unwrap()
            .at(0)
            .unwrap()
            .get("on")
            .map(pm_model::Node::to_value),
        Some(pm_model::Value::Bool(false))
    );
    assert_eq!(changed.history.entries, reopened.history.entries + 1);
    old.close();
    current.close();
    actor.shutdown();
}

mod effect_delta;
mod effect_registry;
mod expressions;
mod text_animators;
mod live_panels;
mod property_settings;
mod vector_panels;
mod trim_paths;

mod precomp_delta;
mod drawn_svg;

#[test]
fn project_rows_follow_a_media_observation_that_lands_without_an_edit() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let project=pm_model::json::parse(r##"{"id":"synthetic","name":"Synthetic Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{"clip":{"id":"clip","name":"clip.mov","kind":"video","w":640,"h":360,"dur":5,"size":10,"sourcePath":"/synthetic/offline/clip.mov"}},"comps":{},"layers":[]}"##).unwrap();
    actor
        .handle()
        .open("synthetic", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("assets").unwrap());
    let shows = |panels: &Builtins, text: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            for (_, ticket) in panels.publish() {
                finish(ticket.unwrap());
            }
            if panels
                .take_publications()
                .into_iter()
                .filter(|p| p.panel == "assets")
                .any(|p| format!("{:?}", p.surface.nodes()).contains(text))
            {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        false
    };
    assert!(shows(&panels, "clip.mov"), "the asset row publishes");
    // The worker's probe lands at the same revision: nothing in the document moved.
    let published = actor.handle().published("synthetic").unwrap();
    let stamp = pm_panel_media::Stamp {
        project: "synthetic".into(),
        document: published.snapshot.doc_id,
        revision: published.revision(),
    };
    let offline = pm_panel_media::RuntimeState {
        availability: pm_panel_media::Availability::Offline,
        ..Default::default()
    };
    panels.update_media(
        Default::default(),
        pm_panel_media::readiness::ObservedRuntime::new(
            stamp,
            std::collections::BTreeMap::from([("clip".to_owned(), offline)]),
        ),
    );
    assert!(
        shows(&panels, "Missing") && !shows(&panels, "Loading"),
        "the row shows the observation instead of staying Loading"
    );
    panels.close();
}

#[test]
fn timeline_expanded_properties_use_a_scroll_window() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let layers: Vec<_> = (0..180)
        .map(|i| {
            json!({
                "id": format!("layer-{i}"),
                "name": format!("Layer {i}"),
                "type": "shape",
                "from": 0,
                "dur": 2,
                "p": {"opacity": {"v": 100, "kf": [{"t": 0, "v": 50}]}},
                "d": {"w": 10, "h": 10}
            })
        })
        .collect();
    let source = json!({
        "id": "outline", "name": "Outline", "w": 32, "h": 18, "fps": 30,
        "dur": 2, "assets": {}, "comps": {}, "layers": layers
    });
    let project = pm_model::json::parse(&source.to_string()).unwrap();
    kernel
        .open("outline", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    let identity = pm_surface::host_api::Identity {
        realm: "outline-timeline".into(),
        generation: 1,
        project: "outline".into(),
    };
    let mut backend = data::Backend::new(kernel, identity, "timeline", false).unwrap();
    let request = json!({"first": 80, "visible": 20});
    let collapsed = backend.timeline_frame(&request).unwrap();
    assert_eq!(collapsed["window"]["retained"], true);
    assert_eq!(collapsed["window"]["total"], 180);
    assert_eq!(collapsed["window"]["rows"].as_array().unwrap().len(), 180);

    // U with no selection opens animated properties on all the layers.
    backend
        .native
        .timeline
        .as_mut()
        .unwrap()
        .model
        .reveal_property('u', false, 0, &pm_panel_timeline::PropertyFacts::default())
        .unwrap();
    let expanded = backend.timeline_frame(&request).unwrap();
    let window = &expanded["window"];
    let rows = window["rows"].as_array().unwrap();
    assert_eq!(expanded["hasComposition"], true);
    assert_eq!(window["total"], 360);
    assert_eq!(window["retained"], false);
    assert_eq!(window["first"], 60);
    assert_eq!(rows.len(), 60);
    assert!(rows.iter().any(|row| row["kind"] == "property"));
    actor.shutdown();
}

#[test]
fn builtin_panels_restart_publishes_a_new_timeline_generation() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let first = finish(panels.mount("timeline").unwrap()).generation.number;
    panels.take_publications();
    let old_realm = panels.realm_of("timeline").unwrap();

    let next = finish(panels.restart("timeline").unwrap())
        .generation
        .number;
    assert!(old_realm.is_disposed());
    assert_ne!(first, next);
    assert!(
        panels
            .take_publications()
            .iter()
            .any(|p| p.panel == "timeline" && p.generation == next)
    );
    panels.close();
    actor.shutdown();
}

/// Projects whose layers sit at the root (no `compId`) are the composition
/// the shipped app calls `root`: the timeline shows it and names its tab.
#[test]
fn root_level_project_has_a_timeline_composition_and_tab() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let project = pm_model::json::parse(r##"{"id":"root-film","name":"Root Film","w":32,"h":18,"fps":29.97,"dur":2,"assets":{},"comps":{},"layers":[{"id":"a","type":"shape","name":"Box","from":0,"dur":2,"on":true,"p":{"opacity":{"v":100,"kf":[]}},"d":{"w":10,"h":10},"fx":[]}]}"##).unwrap();
    actor
        .handle()
        .open("root-film", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    let identity = pm_surface::host_api::Identity {
        realm: "root-timeline".into(),
        generation: 1,
        project: "root-film".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "timeline", false).unwrap();
    let frame = backend
        .timeline_frame(&json!({"first":0,"visible":20}))
        .unwrap();
    assert_eq!(frame["hasComposition"], true);
    assert_eq!(frame["tabs"][0]["id"], "root");
    assert_eq!(frame["tabs"][0]["name"], "Root Film");
    assert_eq!(frame["window"]["total"], 1);
}

/// View ▸ Timeline in Tracks, Hide Shy Layers, the graph and the reveal keys
/// change the timeline's saved view from outside its panel. The panel's
/// project subscription moves with that view, so its header and rows follow.
#[test]
fn the_timeline_panel_hears_of_a_view_change_made_outside_it() {
    use pm_kernel::state::{StateOp, StateTransaction};
    use pm_surface::host_data::KernelData;
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let project = pm_model::json::parse(r##"{"id":"view-film","name":"View Film","compId":"c","w":32,"h":18,"fps":30,"dur":2,"assets":{},"comps":{},"layers":[{"id":"a","type":"shape","name":"Box","from":0,"dur":2,"on":true,"shy":true,"p":{"opacity":{"v":100,"kf":[]}},"d":{"w":10,"h":10},"fx":[]},{"id":"b","type":"shape","name":"Bar","from":0,"dur":2,"on":true,"p":{"opacity":{"v":100,"kf":[]}},"d":{"w":10,"h":10},"fx":[]}]}"##).unwrap();
    kernel
        .open("view-film", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    let identity = pm_surface::host_api::Identity {
        realm: "view-timeline".into(),
        generation: 1,
        project: "view-film".into(),
    };
    let backend = Arc::new(Mutex::new(
        data::Backend::new(kernel.clone(), identity.clone(), "timeline", false).unwrap(),
    ));
    let mut service = data::Data(backend.clone());
    let subscribed = |service: &mut data::Data| {
        service
            .query(&identity, &pm_surface::host_api::Query::Project, None, None)
            .unwrap()
    };
    let frame = |backend: &Arc<Mutex<data::Backend>>| {
        backend
            .lock()
            .unwrap()
            .timeline_frame(&json!({"first":0,"visible":20}))
            .unwrap()
    };
    let before = subscribed(&mut service);
    assert_eq!(frame(&backend)["mode"], "Layers");
    assert_eq!(frame(&backend)["window"]["total"], 2);
    assert_eq!(frame(&backend)["shyLayers"], true);
    // What the tracks' own model saves when a command changes the view.
    let save = |key: &str, value: pm_model::Value| {
        let state = kernel.state();
        let mut ui = state.ui.get("view-film").cloned().unwrap_or_default();
        let mut timeline = ui.timeline.as_object().cloned().unwrap_or_default();
        timeline.insert(key, value);
        ui.timeline = std::sync::Arc::new(pm_model::Value::Object(timeline));
        kernel
            .state_transaction(StateTransaction {
                expected_revision: Some(state.revision),
                ops: vec![StateOp::Ui {
                    project: "view-film".into(),
                    next: ui,
                }],
            })
            .wait()
            .unwrap()
            .unwrap();
    };
    // Hide Shy Layers: the shy layer's row goes; the layer stays in the project.
    save("hideShy", pm_model::Value::Bool(true));
    let hidden = subscribed(&mut service);
    assert_eq!(hidden.revision, before.revision, "no document edit");
    assert_ne!(hidden.value, before.value, "the subscription moved");
    let shown = frame(&backend);
    assert_eq!(shown["hideShy"], true);
    assert_eq!(shown["window"]["total"], 1);
    assert_eq!(shown["window"]["rows"][0]["layer"], "b");
    // Timeline in Tracks: the header's mode follows.
    save("mode", pm_model::Value::from("tracks"));
    assert_ne!(subscribed(&mut service).value, hidden.value);
    let tracks = frame(&backend);
    assert_eq!(tracks["mode"], "Tracks");
    assert_eq!(tracks["window"]["retained"], true);
    assert!(tracks["window"]["rows"].as_array().unwrap().iter().all(|row| row["kind"] == "track"));
    save("mode", pm_model::Value::from("layers"));
    assert_eq!(frame(&backend)["window"]["rows"], shown["window"]["rows"]);
}

/// The Export sheet's commands edit no document: Cancel (and the others)
/// reach a running export after the project changed under the sheet (an
/// edit, an autosave), where a stale document revision refused them with
/// "Kernel changed". A document edit with a stale revision is still refused.
#[test]
fn export_sheet_commands_are_not_refused_after_the_project_changes() {
    use pm_surface::host_api::{HOST_API_VERSION, HostOperation, HostRequest};
    use pm_surface::host_data::KernelData;
    let actor = actor();
    let kernel = actor.handle();
    let identity = pm_surface::host_api::Identity {
        realm: "export-stale".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let backend = Arc::new(Mutex::new(
        data::Backend::new(kernel.clone(), identity.clone(), "export", false).unwrap(),
    ));
    backend.lock().unwrap().export_snapshot().unwrap();
    let mut service = data::Data(backend.clone());
    let seen = kernel.published("synthetic").unwrap().revision();
    // The project changes under the sheet.
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                pm_kernel::Call::Transact {
                    label: Some("Rename".into()),
                    expected_revision: Some(seen),
                    body: pm_kernel::WriteBody::Commands(vec![
                        pm_kernel::CompCommand::Set {
                            patch: Box::new(pm_kernel::commands::comps::CompPatch {
                                name: Some("Renamed Film".into()),
                                ..Default::default()
                            }),
                        }
                        .into(),
                    ]),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert_ne!(kernel.published("synthetic").unwrap().revision(), seen);
    let send = |service: &mut data::Data, id: u64, operation: HostOperation| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        service
            .enqueue(
                HostRequest {
                    version: HOST_API_VERSION,
                    realm: identity.realm.clone(),
                    generation: identity.generation,
                    project: identity.project.clone(),
                    request_id: id,
                    expected_revision: seen,
                    expected_state_revision: None,
                    operation,
                },
                tx,
            )
            .unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap()
    };
    for (id, command) in [(1, "export.cancel"), (2, "export.dismiss")] {
        let ack = send(
            &mut service,
            id,
            HostOperation::Command {
                command: command.into(),
                args: json!({}),
            },
        );
        assert!(ack.accepted, "{command}: {:?}", ack.error);
    }
    let ack = send(
        &mut service,
        4,
        HostOperation::Edit {
            label: "Stale".into(),
            commands: vec![],
        },
    );
    assert!(!ack.accepted, "a stale edit is still refused");
    assert_eq!(
        ack.error.as_deref(),
        Some("Kernel changed; retry from its latest publication")
    );
}

/// A viewer pane shorter than two insets still publishes (fit edge to edge),
/// and a 32 × 18 composition fits a real pane.
#[test]
fn viewer_publishes_for_tiny_panes_and_tiny_compositions() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "viewer-tiny".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "viewer", false).unwrap();
    for stage in [[20., 10.], [1., 1.], [814., 467.]] {
        std::sync::Arc::make_mut(&mut backend.native.facts)["stage"] = json!(stage);
        backend.viewer_snapshot().unwrap();
    }
}

#[test]
fn an_extension_registers_a_command_the_window_can_run() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = json!({
        "confined": false,
        "sources": {
            "powermove:bundle": "export * from './index.tsx';",
            "index.tsx": "import { jsx } from 'powermove/jsx-runtime';
                import { useState } from 'powermove/hooks';
                let bump = () => {};
                export function activate({ commands }) {
                    commands.register({ id: 'bump', title: 'Bump Count', key: 'cmd+shift+b' }, () => bump());
                }
                export function view() {
                    const [n, setN] = useState(0);
                    bump = () => setN((v) => v + 1);
                    return jsx('text', { children: 'Count ' + n });
                }"
        },
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {
                "powermove/jsx-runtime":"runtime:powermove/jsx-runtime",
                "powermove/hooks":"runtime:powermove/hooks"
            }
        }
    });
    finish(
        panels
            .mount_extension("synthetic-cmd", &graph, None)
            .unwrap(),
    );
    assert!(text_of(&panels, "synthetic-cmd").contains(&"Count 0".to_owned()));
    let (revision, list) = panels.commands_since(0).expect("registered");
    assert_eq!(
        list,
        vec![json!({"panel":"synthetic-cmd","id":"bump","title":"Bump Count","key":"cmd+shift+b"})]
    );
    assert!(panels.commands_since(revision).is_none());
    finish(panels.run_command("synthetic-cmd", "bump", &[]).unwrap());
    assert!(text_of(&panels, "synthetic-cmd").contains(&"Count 1".to_owned()));
    assert!(
        panels
            .run_command("synthetic-cmd", "missing", &[])
            .is_ok_and(|t| {
                let deadline = Instant::now() + Duration::from_secs(10);
                loop {
                    if let Some(result) = t.try_take() {
                        break result.is_err();
                    }
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(2));
                }
            })
    );
    // Its commands leave with it.
    panels.unmount_extension("synthetic-cmd");
    let (_, list) = panels.commands_since(revision).expect("removed");
    assert!(list.is_empty());
    panels.close();
    actor.shutdown();
}

/// Properties lists a Masks section: Add Mask adds one, its rows write the
/// mask's channels, and Remove takes it away.
#[test]
fn the_masks_section_adds_edits_and_removes_masks() {
    let actor = actor();
    let kernel = actor.handle();
    let select = SelectionCall::Layers {
        ids: vec!["a".into()],
        add: false,
    };
    kernel
        .call("synthetic", Request::new(Caller::native(), select))
        .wait()
        .unwrap()
        .unwrap();
    let mut model = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    );
    let mut presenter = properties::Properties::default();
    let masks = |presenter: &mut properties::Properties,
                 model: &mut pm_panel_inspector::Inspector| {
        let snapshot = presenter.snapshot(model, 0., false).unwrap();
        snapshot["sections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "masks")
            .expect("masks section")["masks"]
            .as_array()
            .unwrap()
            .clone()
    };
    assert!(masks(&mut presenter, &mut model).is_empty());
    let run = |request: Request| {
        let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
        assert!(
            !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
            "{:?}",
            ack.reply
        );
    };
    let add = json!({"type":"section-action","section":"masks","action":"mask"});
    run(presenter
        .intent(&mut model, Caller::native(), &add, 0.)
        .unwrap()
        .unwrap());
    model.sync(kernel.published("synthetic").unwrap());
    let list = masks(&mut presenter, &mut model);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["name"], "Mask 1");
    let rows = list[0]["rows"].as_array().unwrap();
    let labels: Vec<_> = rows.iter().map(|r| r["label"].as_str().unwrap()).collect();
    assert_eq!(
        labels,
        [
            "Enabled", "Shape", "Mode", "X", "Y", "Width", "Height", "Rotation", "Feather"
        ]
    );
    let feather = rows.iter().find(|r| r["label"] == "Feather").unwrap();
    let handle = feather["control"]["axes"][0]["binding"]["handle"]
        .as_str()
        .unwrap();
    run(presenter
        .write(&mut model, Caller::native(), handle, 12.into(), 0.)
        .unwrap());
    model.sync(kernel.published("synthetic").unwrap());
    let id = list[0]["id"].as_str().unwrap().to_owned();
    let layer = model.layer("a").unwrap();
    let mask = &layer.get("masks").unwrap().as_array().unwrap()[0];
    let feather = mask
        .get("p")
        .and_then(|p| p.get("feather"))
        .and_then(|f| f.get("v"));
    assert_eq!(feather.and_then(pm_model::Value::as_f64), Some(12.));
    let remove = json!({"type":"remove-mask","mask":id});
    run(presenter
        .intent(&mut model, Caller::native(), &remove, 0.)
        .unwrap()
        .unwrap());
    model.sync(kernel.published("synthetic").unwrap());
    assert!(masks(&mut presenter, &mut model).is_empty());
}

#[test]
fn an_extension_offers_a_theme_the_window_can_apply() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = json!({
        "confined": false,
        "sources": {
            "powermove:bundle": "export * from './index.tsx';",
            "index.tsx": "import { jsx } from 'powermove/jsx-runtime';
                export function activate({ themes }) {
                    themes.register({ id: 'warm', title: 'Warm', tokens: { 'colors.accent': '#ff8800', 'metrics.gap': 8 } });
                    themes.activate('warm');
                }
                export function view() { return jsx('text', { children: 'Themed' }); }"
        },
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {"powermove/jsx-runtime":"runtime:powermove/jsx-runtime"}
        }
    });
    finish(
        panels
            .mount_extension("synthetic-theme", &graph, None)
            .unwrap(),
    );
    let (revision, list) = panels.themes_since(0).expect("registered");
    assert_eq!(
        list,
        vec![json!({"panel":"synthetic-theme","id":"warm","title":"Warm",
            "tokens":{"colors.accent":"#ff8800","metrics.gap":8}})]
    );
    assert!(panels.themes_since(revision).is_none());
    let (_, panel, id) = panels.theme_request().expect("activated");
    assert_eq!(
        (panel.as_str(), id.as_deref()),
        ("synthetic-theme", Some("warm"))
    );
    // Its themes leave with it.
    panels.unmount_extension("synthetic-theme");
    let (_, list) = panels.themes_since(revision).expect("removed");
    assert!(list.is_empty());
    panels.close();
    actor.shutdown();
}
/// A theme's control recipes ride with it to the window; an invalid one
/// refuses the registration (the publish check's activation fails) and
/// leaves what was registered as it was.
#[test]
fn a_theme_carries_control_recipes_and_an_invalid_one_registers_nothing() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = |recipe: &str| {
        json!({
            "confined": false,
            "sources": {
                "powermove:bundle": "export * from './index.tsx';",
                "index.tsx": format!("import {{ jsx }} from 'powermove/jsx-runtime';
                    export function activate({{ themes }}) {{
                        themes.register({{ id: 'ink', title: 'Ink', {recipe} }});
                        themes.activate('ink');
                    }}
                    export function view() {{ return jsx('text', {{ children: 'Themed' }}); }}")
            },
            "edges": {
                "powermove:bundle": {"./index.tsx":"index.tsx"},
                "index.tsx": {"powermove/jsx-runtime":"runtime:powermove/jsx-runtime"}
            }
        })
    };
    finish(
        panels
            .mount_extension(
                "synthetic-look",
                &graph("controls: { checkbox: { ink: '#ff3b30' } }, scopes: { 'panel:inspector': { controls: { checkbox: { on: { ink: 'colors.accent' } } } } }"),
                None,
            )
            .unwrap(),
    );
    assert!(panels.take_errors().is_empty());
    let (revision, list) = panels.themes_since(0).expect("registered");
    assert_eq!(
        list,
        vec![json!({"panel":"synthetic-look","id":"ink","title":"Ink","tokens":{},
            "controls":{"checkbox":{"ink":"#ff3b30"}},
            "scopes":{"panel:inspector":{"controls":{"checkbox":{"on":{"ink":"colors.accent"}}}}}})]
    );
    let bad = panels.mount_extension("synthetic-bad", &graph("controls: { checkbox: { fill: '#ff3b30' } }"), None);
    let failed = match bad {
        Err(error) => error.to_string(),
        Ok(ticket) => {
            let deadline = Instant::now() + Duration::from_secs(20);
            let result = loop {
                if let Some(result) = ticket.try_take() {
                    break result;
                }
                assert!(Instant::now() < deadline, "v4 ticket timed out");
                thread::sleep(Duration::from_millis(1));
            };
            result.err().map(|e| e.to_string()).unwrap_or_else(|| panels.take_errors().join("\n"))
        }
    };
    assert!(failed.contains("checkbox.fill"), "{failed}");
    // Nothing of the bad theme registered; the good one is untouched.
    assert!(panels.themes_since(revision).map_or(true, |(_, l)| l.len() == 1 && l[0]["id"] == "ink"));
    panels.close();
    actor.shutdown();
}
#[test]
fn an_extension_adds_items_to_a_panel_context_menu() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = json!({
        "confined": false,
        "sources": {
            "powermove:bundle": "export * from './index.tsx';",
            "index.tsx": "import { jsx } from 'powermove/jsx-runtime';
                import { useState } from 'powermove/hooks';
                let mark = () => {};
                export function activate({ menus }) {
                    menus.contribute('panel:context', (ctx) => [
                        { header: 'Synthetic' },
                        { label: 'Mark ' + ctx.panelId, run: () => mark() },
                        '-',
                        { label: 'More', submenu: [{ label: 'Off', disabled: true }] },
                    ]);
                    menus.contribute('panel:context', () => new Promise(() => {}));
                }
                export function view() {
                    const [n, setN] = useState(0);
                    mark = () => setN((v) => v + 1);
                    return jsx('text', { children: 'Marked ' + n });
                }"
        },
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {
                "powermove/jsx-runtime":"runtime:powermove/jsx-runtime",
                "powermove/hooks":"runtime:powermove/hooks"
            }
        }
    });
    finish(
        panels
            .mount_extension("synthetic-menu", &graph, None)
            .unwrap(),
    );
    assert!(panels.has_extensions());
    let asked = Instant::now();
    let gathered = panels.gather_menus("panel:context", &json!({"panelId":"timeline"}));
    let (panel, ticket) = gathered.into_iter().next().unwrap();
    let value = finish(ticket.unwrap()).value;
    // A contribution that never answers is left out after 100 ms.
    assert!(asked.elapsed() < Duration::from_secs(2));
    let text: String = serde_json::from_str::<Value>(&value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or(value);
    let items: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(panel, "synthetic-menu");
    assert_eq!(items[0], json!({"header":"Synthetic"}));
    assert_eq!(items[1]["label"], "Mark timeline");
    assert_eq!(items[2], "-");
    assert_eq!(items[3]["submenu"][0]["disabled"], true);
    let key = items[1]["key"].as_str().unwrap().to_owned();
    finish(panels.run_menu("synthetic-menu", &key).unwrap());
    assert!(text_of(&panels, "synthetic-menu").contains(&"Marked 1".to_owned()));
    panels.unmount_extension("synthetic-menu");
    assert!(!panels.has_extensions());
    panels.close();
    actor.shutdown();
}
#[test]
fn an_extension_draws_a_viewer_overlay_that_follows_the_frame() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = json!({
        "confined": false,
        "sources": {
            "powermove:bundle": "export * from './index.tsx';",
            "index.tsx": "import { jsx } from 'powermove/jsx-runtime';
                export function activate({ overlays }) {
                    overlays.viewer(({ frame }) => jsx('div', { style: { position: 'absolute',
                        left: frame.x, width: frame.width, background: '#5a1f8c' },
                        children: jsx('text', { children: 'Frame ' + frame.width }) }));
                }
                export function view() { return jsx('text', { children: 'Panel' }); }"
        },
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {"powermove/jsx-runtime":"runtime:powermove/jsx-runtime"}
        }
    });
    finish(
        panels
            .mount_extension("synthetic-overlay", &graph, None)
            .unwrap(),
    );
    let overlay = "synthetic-overlay@viewer";
    let text = |panels: &Builtins| -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(p) = panels
                .take_publications()
                .into_iter()
                .find(|p| p.panel == overlay)
            {
                return p.surface.nodes().values().map(|n| n.text.clone()).collect();
            }
            assert!(Instant::now() < deadline, "no overlay publication");
            thread::sleep(Duration::from_millis(2));
        }
    };
    assert!(text(&panels).contains(&"Frame 0".to_owned()));
    panels.viewer_frame(&json!({"x":10,"y":20,"width":640,"height":360,"scale":0.5}));
    assert!(text(&panels).contains(&"Frame 640".to_owned()));
    // The same frame again draws nothing: a still overlay stays idle.
    panels.viewer_frame(&json!({"x":10,"y":20,"width":640,"height":360,"scale":0.5}));
    thread::sleep(Duration::from_millis(200));
    assert!(
        panels
            .take_publications()
            .iter()
            .all(|p| p.panel != overlay)
    );
    panels.unmount_extension("synthetic-overlay");
    panels.unmount_extension("synthetic-overlay");
    assert_eq!(panels.take_cleared_overlays(), vec![overlay.to_owned()]);
    panels.close();
    actor.shutdown();
}
#[test]
fn an_extension_paints_on_a_thousand_timeline_clips() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = json!({
        "confined": false,
        "sources": {
            "powermove:bundle": "export * from './index.tsx';",
            "index.tsx": "import { jsx } from 'powermove/jsx-runtime';
                export function activate({ timeline }) {
                    timeline.paint((clips) => Object.fromEntries(clips.map((c) =>
                        [c.id, [{ rect: [0, 0, c.width, c.height], color: '#5a1f8c', opacity: 0.5 }]])));
                }
                export function view() { return jsx('text', { children: 'Painter' }); }"
        },
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {"powermove/jsx-runtime":"runtime:powermove/jsx-runtime"}
        }
    });
    assert_eq!(panels.painters_revision(), 0, "no painter yet");
    finish(
        panels
            .mount_extension("synthetic-painter", &graph, None)
            .unwrap(),
    );
    assert_ne!(panels.painters_revision(), 0);
    let clips: Vec<Value> = (0..1000)
        .map(|i| json!({"id":format!("L{i}"),"layerId":format!("L{i}"),"width":80,"height":20,"from":0,"duration":1}))
        .collect();
    let started = Instant::now();
    let (_, ticket) = panels
        .paint_clips(&json!(clips))
        .into_iter()
        .next()
        .unwrap();
    let text = finish(ticket.unwrap()).value;
    eprintln!(
        "JS painter for 1,000 clips (debug, off the main thread): {:?}",
        started.elapsed()
    );
    let text: String = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or(text);
    let shapes: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(shapes.as_object().unwrap().len(), 1000);
    assert_eq!(shapes["L7"][0]["color"], "#5a1f8c");
    panels.close();
    actor.shutdown();
}
#[test]
fn a_closed_panel_parks_its_isolate_and_starts_again_when_opened() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("fxbrowser").unwrap());
    assert!(!panels.is_parked("fxbrowser"));
    // The viewer and timeline never park; a panel that isn't running can't.
    assert!(!panels.park("viewer"));
    assert!(panels.park("fxbrowser"));
    assert!(panels.is_parked("fxbrowser"));
    assert!(panels.unpark("fxbrowser").expect("parked").is_ok());
    assert!(!panels.is_parked("fxbrowser"));
    assert!(panels.unpark("fxbrowser").is_none());
    panels.close();
    actor.shutdown();
}

/// A panel starts when it is first shown, which can be long after the window
/// said what it knows. Each panel that starts late is told all of it, so the
/// order of the two never shows.
#[test]
fn a_panel_that_starts_late_knows_what_the_window_said_before() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let project = pm_model::json::parse(r##"{"id":"synthetic","name":"Synthetic Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{"clip":{"id":"clip","name":"clip.mov","kind":"video","w":640,"h":360,"dur":5,"size":10,"sourcePath":"/synthetic/offline/clip.mov"}},"comps":{},"layers":[]}"##).unwrap();
    actor.handle().open("synthetic", OpenSource::Untitled(project)).wait().unwrap().unwrap();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let late: Vec<&str> = BUILTIN_PANELS
        .iter()
        .filter(|p| p.parks && panels.defer_mount(&p.id))
        .map(|p| p.id.as_str())
        .collect();
    assert!(["assets", "fxbrowser", "outliner", "agent"].iter().all(|id| late.contains(id)));

    let published = actor.handle().published("synthetic").unwrap();
    let stamp = pm_panel_media::Stamp {
        project: "synthetic".into(),
        document: published.snapshot.doc_id,
        revision: published.revision(),
    };
    let offline = pm_panel_media::RuntimeState {
        availability: pm_panel_media::Availability::Offline,
        ..Default::default()
    };
    let originals = BTreeMap::from([("clip".to_owned(), "/synthetic/offline/clip.mov".into())]);
    panels.update_facts(json!({"time": 2.5, "playing": false, "stage": [640., 360.], "light": true}));
    panels.update_folder_sync(BTreeMap::from([("folder".to_owned(), pm_panel_media::FolderSync::Synced)]));
    panels.update_media(
        originals.clone(),
        pm_panel_media::readiness::ObservedRuntime::new(
            stamp,
            BTreeMap::from([("clip".to_owned(), offline)]),
        ),
    );
    panels.show_missing_media();

    for id in late {
        finish(panels.unpark(id).expect("deferred").unwrap());
        let backend = panels.backend(id).unwrap();
        let native = &backend.shared().native;
        assert_eq!(native.facts["time"], 2.5, "{id}");
        assert_eq!(native.originals, originals, "{id}");
        assert!(native.media_runtime.folders.contains_key("folder"), "{id}");
        assert_eq!(native.media_runtime.missing(["clip"]), 1, "{id}");
    }
    // Its very first picture, with nothing said since.
    let first = publication(&panels, |p| p.panel == "assets");
    let shown = format!("{:?}", first.surface.nodes());
    assert!(shown.contains("clip.mov") && shown.contains("Missing"), "{shown}");
    panels.close();
    actor.shutdown();
}
/// A start that is cut off leaves a panel that is neither up nor parked:
/// showing it again doesn't start it, `restart` does.
#[test]
fn a_panel_whose_start_was_cut_off_comes_up_when_restarted() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    assert!(panels.defer_mount("assets"));
    // The project isn't there yet: the panel is refused halfway.
    let cut = panels.unpark("assets").expect("deferred").unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let cut = loop {
        if let Some(result) = cut.try_take() {
            break result;
        }
        assert!(Instant::now() < deadline, "v4 ticket timed out");
        thread::sleep(Duration::from_millis(1));
    };
    assert!(cut.is_err());
    assert!(panels.unpark("assets").is_none());

    let project = pm_model::json::parse(r##"{"id":"synthetic","name":"Synthetic Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{"clip":{"id":"clip","name":"clip.mov","kind":"video","w":640,"h":360,"dur":5,"size":10}},"comps":{},"layers":[]}"##).unwrap();
    actor.handle().open("synthetic", OpenSource::Untitled(project)).wait().unwrap().unwrap();
    finish(panels.restart("assets").unwrap());
    let first = publication(&panels, |p| p.panel == "assets");
    assert!(format!("{:?}", first.surface.nodes()).contains("clip.mov"));
    panels.close();
    actor.shutdown();
}

/// A synthetic v4 extension's module graph from its `index.tsx`.
fn graph_of(index: &str) -> Value {
    json!({
        "confined": false,
        "sources": {
            "powermove:bundle": "export * from './index.tsx';",
            "index.tsx": format!("import {{ jsx }} from 'powermove/jsx-runtime';\n{index}"),
        },
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {"powermove/jsx-runtime":"runtime:powermove/jsx-runtime"}
        }
    })
}
/// The project's published `chrome` once `done` holds for it.
/// The stored workspace's `chrome` (`panels: None`) or the one the window's
/// panels read, with `timeline.chrome` contributions over it.
fn chrome_when(actor: &KernelActor, panels: Option<&Builtins>, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let chrome = actor
            .handle()
            .published("synthetic")
            .map(|p| panels.map_or(p.clone(), |b| b.timeline_published(p)))
            .and_then(|p| {
                serde_json::from_str::<Value>(&pm_model::json::to_canonical_string(&p.workspace))
                    .ok()
            })
            .map_or(Value::Null, |w| w["chrome"].clone());
        if done(&chrome) {
            return chrome;
        }
        assert!(
            Instant::now() < deadline,
            "chrome never became right: {chrome}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}
fn overlay_text(panels: &Builtins, overlay: &str, want: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if panels
            .take_publications()
            .into_iter()
            .any(|p| p.panel == overlay && p.surface.nodes().values().any(|n| n.text == want))
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{overlay} never showed {want}: {:?}",
            panels.take_errors()
        );
        thread::sleep(Duration::from_millis(2));
    }
}
#[test]
fn timeline_chrome_contributions_stack_per_extension_and_never_reach_the_workspace() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    // Three edits in a row: none replaces another. Main stores layer
    // numbers, type badges and toolbar density the same way.
    let a = graph_of(
        "export function activate({ timeline }) {
            timeline.chrome({ rowHeight: 40 });
            timeline.chrome({ gutterWidth: 340 });
            timeline.chrome({ showLayerNumbers: false, showTypeBadges: false, toolbarDensity: 'normal' });
        }
        export const view = () => jsx('text', { children: 'A' });",
    );
    let b = graph_of(
        "export function activate({ timeline }) { timeline.chrome({ rowHeight: 30, surfaceOrder: 'reversed' }); }
        export const view = () => jsx('text', { children: 'B' });",
    );
    finish(panels.mount_extension("chrome-a", &a, None).unwrap());
    let shown = Some(&panels);
    chrome_when(&actor, shown, |c| {
        c["timeline"]
            == json!({"rowHeight":40,"gutterWidth":340,"showLayerNumbers":false,"showTypeBadges":false,"toolbarDensity":"normal"})
    });
    finish(panels.mount_extension("chrome-b", &b, None).unwrap());
    chrome_when(&actor, shown, |c| {
        c["timeline"]
            == json!({"rowHeight":30,"gutterWidth":340,"surfaceOrder":"reversed","showLayerNumbers":false,"showTypeBadges":false,"toolbarDensity":"normal"})
            && c["timelineSurfaceOrder"] == "reversed"
    });
    // The stored workspace holds none of it: the adapter writes nothing.
    let stored = chrome_when(&actor, None, |_| true);
    assert!(stored["timeline"].is_null() && stored["timelineSurfaceOrder"].is_null(), "{stored}");
    // A leaving under B: B's row height stays; A's gutter goes.
    panels.unmount_extension("chrome-a");
    chrome_when(&actor, shown, |c| {
        c["timeline"] == json!({"rowHeight":30,"surfaceOrder":"reversed"})
    });
    // B leaving shows the stored workspace, sibling field included.
    panels.unmount_extension("chrome-b");
    chrome_when(&actor, shown, |c| {
        c["timeline"].is_null() && c.get("timelineSurfaceOrder").is_none()
    });
    panels.close();
    actor.shutdown();
}
/// An extension's beat grid reaches the timeline's model as a script's does
/// (#324), and `beatGrid: null` takes it away.
#[test]
fn an_extensions_beat_grid_reaches_the_timeline_model_and_null_removes_it() {
    let actor = actor();
    let panels = Arc::new(Builtins::new(actor.handle(), "synthetic", || {}).unwrap());
    let graph = graph_of(
        "export function activate({ timeline, commands }) {
            timeline.chrome({ beatGrid: { beats: [0, 0.5, 1, 1.5], downbeats: [0] } });
            commands.register({ id: 'clear', title: 'Clear' }, () => timeline.chrome({ beatGrid: null }));
        }
        export const view = () => jsx('text', { children: 'Beats' });",
    );
    finish(panels.mount_extension("beats", &graph, None).unwrap());
    let shown = Some(&*panels);
    chrome_when(&actor, shown, |c| c["timeline"]["beatGrid"].is_object());
    let mut client =
        pm_panel_timeline::TimelineClient::new(actor.handle(), "synthetic", Caller::native()).unwrap();
    // The stored workspace has no grid; the window's view shows it.
    assert!(client.model.chrome.beats.is_empty());
    let window = panels.clone();
    client.set_view(Arc::new(move |p| window.timeline_published(p)));
    client.sync().unwrap();
    assert_eq!(client.model.chrome.beats, [0, 500, 1000, 1500]);
    assert_eq!(client.model.chrome.downbeats, [0]);
    assert!(client.model.follows_publication(&client.published().unwrap()));
    finish(panels.run_command("beats", "clear", &[]).unwrap());
    // Null withdraws the grid: nothing is left in the window's chrome.
    chrome_when(&actor, shown, |c| c["timeline"].get("beatGrid").is_none());
    client.sync().unwrap();
    assert!(client.model.chrome.beats.is_empty() && client.model.chrome.downbeats.is_empty());
    panels.close();
    actor.shutdown();
}
#[test]
fn a_failed_generation_takes_down_its_overlay_chrome_and_painter() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = graph_of(
        "export function activate({ overlays, timeline, commands }) {
            overlays.viewer(() => jsx('text', { children: 'Shown' }));
            timeline.chrome({ rowHeight: 44 });
            timeline.paint(() => ({}));
            commands.register({ id: 'blow', title: 'Blow' }, () => {
                globalThis.kept = new Uint8Array(64 * 1024 * 1024);
            });
        }
        export const view = () => jsx('text', { children: 'Failing' });",
    );
    finish(panels.mount_extension("failing", &graph, None).unwrap());
    overlay_text(&panels, "failing@viewer", "Shown");
    chrome_when(&actor, Some(&panels), |c| c["timeline"]["rowHeight"] == 44);
    assert_ne!(panels.painters_revision(), 0);
    // Over the isolate's external-memory quota: the generation fails.
    let deadline = Instant::now() + Duration::from_secs(20);
    let ticket = panels.run_command("failing", "blow", &[]).unwrap();
    let failed = loop {
        if let Some(result) = ticket.try_take() {
            break result;
        }
        assert!(Instant::now() < deadline, "the command never ended");
        thread::sleep(Duration::from_millis(2));
    };
    assert!(failed.is_err(), "{failed:?}");
    chrome_when(&actor, Some(&panels), |c| c["timeline"].get("rowHeight").is_none());
    assert!(
        panels
            .take_cleared_overlays()
            .contains(&"failing@viewer".to_owned())
    );
    assert_eq!(panels.painters_revision(), 0);
    panels.close();
    actor.shutdown();
}
#[test]
fn a_fork_parks_as_itself_and_gets_painters_overlays_and_menus() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let fork = graph_of(
        "export function activate({ overlays, timeline, menus }) {
            overlays.viewer(({ frame }) => jsx('text', { children: 'Fork frame ' + frame.width }));
            timeline.paint((clips) => Object.fromEntries(clips.map((c) => [c.id, [{ rect: [0, 0, 4, 4], color: '#5a1f8c' }]])));
            menus.contribute('layer:context', () => [{ label: 'Fork item', run: () => {} }]);
        }
        export const view = () => jsx('text', { children: 'Fork view' });",
    );
    finish(panels.mount_builtin("inspector").unwrap());
    text_of(&panels, "inspector");
    finish(
        panels
            .replace("inspector", "inspector-fork", &fork)
            .unwrap(),
    );
    assert!(text_of(&panels, "inspector").contains(&"Fork view".to_owned()));
    assert!(panels.has_extensions());
    // Painters and overlay frames reach a fork, not only third-party realms.
    assert_ne!(panels.painters_revision(), 0);
    let painted = panels.paint_clips(&json!([{"id":"L1"}]));
    assert_eq!(painted.len(), 1);
    let (panel, ticket) = painted.into_iter().next().unwrap();
    assert_eq!(panel, "inspector");
    assert!(finish(ticket.unwrap()).value.contains("#5a1f8c"));
    panels.viewer_frame(&json!({"x":0,"y":0,"width":320,"height":180,"scale":1}));
    overlay_text(&panels, "inspector@viewer", "Fork frame 320");
    let (_, ticket) = panels
        .gather_menus("layer:context", &json!({}))
        .into_iter()
        .next()
        .expect("the fork contributes");
    assert!(finish(ticket.unwrap()).value.contains("Fork item"));
    // Closed and opened again, it is still the fork.
    assert!(panels.park("inspector"));
    assert_eq!(panels.painters_revision(), 0, "its painter left with it");
    finish(panels.unpark("inspector").expect("parked").unwrap());
    assert!(text_of(&panels, "inspector").contains(&"Fork view".to_owned()));
    // Restored, the shipped panel comes back and user realms are gone.
    finish(panels.restore("inspector").unwrap());
    assert!(!text_of(&panels, "inspector").contains(&"Fork view".to_owned()));
    assert!(!panels.has_extensions());
    panels.close();
    actor.shutdown();
}
#[test]
fn the_latest_theme_activation_wins_and_a_repeat_counts() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let theme = |id: &str, colour: &str| {
        graph_of(&format!(
            "export function activate({{ themes, commands }}) {{
                themes.register({{ id: '{id}', title: '{id}', tokens: {{ 'colors.accent': '{colour}' }} }});
                themes.activate('{id}');
                commands.register({{ id: 'again', title: 'Again' }}, () => themes.activate('{id}'));
            }}
            export const view = () => jsx('text', {{ children: '{id}' }});"
        ))
    };
    // `aa` sorts first but activated first: `zz`, activated later, wins.
    finish(
        panels
            .mount_extension("aa", &theme("red", "#ff0000"), None)
            .unwrap(),
    );
    finish(
        panels
            .mount_extension("zz", &theme("blue", "#0000ff"), None)
            .unwrap(),
    );
    let (first, panel, id) = panels.theme_request().unwrap();
    assert_eq!((panel.as_str(), id.as_deref()), ("zz", Some("blue")));
    finish(panels.run_command("aa", "again", &[]).unwrap());
    let (second, panel, id) = panels.theme_request().unwrap();
    assert_eq!((panel.as_str(), id.as_deref()), ("aa", Some("red")));
    assert!(second > first);
    finish(panels.run_command("aa", "again", &[]).unwrap());
    assert!(
        panels.theme_request().unwrap().0 > second,
        "a repeat is a new request"
    );
    panels.close();
    actor.shutdown();
}
#[test]
fn a_replaced_viewer_overlay_publishes_from_its_own_first_commit() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = graph_of(
        "export function activate({ overlays, commands }) {
            overlays.viewer(() => jsx('text', { children: 'First' }));
            commands.register({ id: 'swap', title: 'Swap' }, () => {
                overlays.viewer(() => jsx('text', { children: 'Second' }));
            });
        }
        export const view = () => jsx('text', { children: 'Overlay owner' });",
    );
    finish(panels.mount_extension("swapper", &graph, None).unwrap());
    overlay_text(&panels, "swapper@viewer", "First");
    finish(panels.run_command("swapper", "swap", &[]).unwrap());
    overlay_text(&panels, "swapper@viewer", "Second");
    // The first root's teardown never lands on the second.
    thread::sleep(Duration::from_millis(200));
    for p in panels.take_publications() {
        assert!(
            p.panel != "swapper@viewer" || p.surface.nodes().values().any(|n| n.text == "Second")
        );
    }
    assert!(panels.take_errors().iter().all(|e| !e.contains("revision")));
    panels.close();
    actor.shutdown();
}

#[test]
fn project_size_offers_the_shipped_presets_and_writes_width_and_height() {
    let actor = actor();
    let kernel = actor.handle();
    let identity = pm_surface::host_api::Identity {
        realm: "settings-size".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "settings", false).unwrap();
    let publication = backend.settings_snapshot().unwrap();
    let rows = publication["rows"].as_array().unwrap();
    let find = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap().clone();
    let size = find("project.size");
    assert!(size["binding"].is_string(), "{size}");
    assert_eq!(
        size["options"][0],
        json!({"v":"3840x2160","label":"4K UHD · 3840×2160"})
    );
    assert!(find("project.width")["binding"].is_string());
    assert!(find("project.height")["binding"].is_string());
    assert!(backend.native_command("panel.settings", &json!({"revision":publication["revision"],"action":{"type":"write","id":"project.size","value":"custom"}})).is_err());
    let models::NativeCommand::Kernel(request) = backend.native_command("panel.settings", &json!({"revision":publication["revision"],"action":{"type":"write","id":"project.size","value":"1280x720"}})).unwrap() else { panic!("actor request") };
    let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
    let publication = backend.settings_snapshot().unwrap();
    let rows = publication["rows"].as_array().unwrap();
    let find = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap().clone();
    assert_eq!(find("project.size")["value"], json!("1280x720"));
    assert_eq!(find("project.width")["value"], json!(1280.0));
    assert_eq!(find("project.height")["value"], json!(720.0));
}

/// Settings ▸ Project ▸ Export defaults: real controls that write the project's
/// `exportDefaults` through the kernel (one undo), and open the Export sheet.
#[test]
fn export_defaults_rows_write_the_project_and_open_the_export_sheet() {
    let actor = actor();
    let kernel = actor.handle();
    let identity = pm_surface::host_api::Identity {
        realm: "settings-export".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "settings", false).unwrap();
    let row = |p: &Value, id: &str| {
        p["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap_or_else(|| panic!("{id}"))
            .clone()
    };
    let publication = backend.settings_snapshot().unwrap();
    for id in [
        "project.format",
        "project.resolution",
        "project.export-fps",
        "project.range",
        "project.quality",
        "project.motion-blur",
        "project.audio",
        "project.alpha",
    ] {
        let r = row(&publication, id);
        assert_eq!(r["group"], "Export defaults");
        assert!(r["binding"].is_string(), "{id} has a control binding");
        if r["control"] == "choice" {
            assert!(
                !r["options"].as_array().unwrap().is_empty(),
                "{id} offers choices"
            );
        }
    }
    // main's normalizeExportDefaults fallbacks, exactly.
    assert_eq!(row(&publication, "project.format")["value"], "mp4");
    assert_eq!(row(&publication, "project.range")["value"], "work");
    assert_eq!(row(&publication, "project.motion-blur")["value"], true);
    assert_eq!(row(&publication, "project.audio")["value"], true);
    assert_eq!(row(&publication, "project.resolution")["value"], 1.0);
    // An MP4 has no alpha: the row stays, dimmed.
    assert_eq!(row(&publication, "project.alpha")["disabled"], true);
    for (id, value) in [
        ("project.format", json!("gif")),
        ("project.audio", json!("yes")),
    ] {
        assert!(backend.native_command("panel.settings", &json!({"revision":publication["revision"],"action":{"type":"write","id":id,"value":value}})).is_err());
    }
    let models::NativeCommand::Kernel(request) = backend.native_command("panel.settings", &json!({"revision":publication["revision"],"action":{"type":"write","id":"project.format","value":"prores"}})).unwrap() else { panic!("actor request") };
    let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
    let stored = |kernel: &pm_kernel::KernelHandle| {
        kernel
            .published("synthetic")
            .unwrap()
            .snapshot
            .root()
            .unwrap()
            .get("exportDefaults")
            .map(|n| n.to_value())
    };
    let defaults = stored(&kernel).expect("exportDefaults written");
    assert_eq!(
        defaults.get("format"),
        Some(&pm_model::Value::from("prores"))
    );
    let publication = backend.settings_snapshot().unwrap();
    assert_eq!(row(&publication, "project.format")["value"], "prores");
    assert_eq!(row(&publication, "project.alpha")["disabled"], false);
    // The Export sheet opens with the project's defaults.
    let mut sheet = data::Backend::new(
        kernel.clone(),
        pm_surface::host_api::Identity {
            realm: "export-defaults".into(),
            generation: 1,
            project: "synthetic".into(),
        },
        "export",
        false,
    )
    .unwrap();
    assert_eq!(
        sheet.export_snapshot().unwrap()["options"]["format"],
        "prores"
    );
    kernel
        .call(
            "synthetic",
            Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(stored(&kernel), None, "one undo restores the project");
}

/// An old file: its export frame rate is the one it was created at (30),
/// its composition has been 24 fps since. The sheet opens on 24, and an
/// export at 24 writes nothing. A rate the person picks is kept by the
/// project (and its sheet then says the composition's), and Settings ▸
/// Project's Export frame rate is a choice too.
#[test]
fn the_export_sheet_opens_on_the_compositions_rate_unless_one_was_chosen() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let project = pm_model::json::parse(r##"{"id":"synthetic","name":"Old Film","compId":"c","w":640,"h":360,"fps":24,"dur":10,"bg":"#000000","assets":{},"comps":{},"exportDefaults":{"format":"mp4","scale":1,"fps":30,"range":"work","quality":"high","mblur":true,"audio":true,"alpha":false},"layers":[{"id":"a","type":"shape","name":"Headline","from":0,"dur":10,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[]},"position.x":{"v":320,"kf":[]},"position.y":{"v":180,"kf":[]}},"d":{"w":100,"h":100},"fx":[]}]}"##).unwrap();
    kernel
        .open("synthetic", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    let sheet = |realm: &str| {
        data::Backend::new(
            kernel.clone(),
            pm_surface::host_api::Identity {
                realm: realm.into(),
                generation: 1,
                project: "synthetic".into(),
            },
            "export",
            false,
        )
        .unwrap()
    };
    let revision = || kernel.published("synthetic").unwrap().revision();
    let stored = || {
        kernel
            .published("synthetic")
            .unwrap()
            .snapshot
            .root()
            .unwrap()
            .get("exportDefaults")
            .map(|n| data::wire(&n.to_value()))
            .unwrap()
    };
    let mut first = sheet("export-old");
    let opened = first.export_snapshot().unwrap();
    assert_eq!(
        opened["options"]["fps"].as_f64(),
        Some(24.0),
        "the composition's rate"
    );
    assert!(
        !opened["project"]["summary"]
            .as_str()
            .unwrap()
            .contains("composition is"),
        "{}",
        opened["project"]["summary"]
    );
    // Exported as it opened: the project is untouched.
    let before = revision();
    let models::NativeCommand::State(_) = first
        .native_command("export.begin", &json!({"options": opened["options"]}))
        .unwrap()
    else {
        panic!("a state write")
    };
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(revision(), before, "nothing written");
    assert_eq!(
        stored()["fps"].as_f64(),
        Some(30.0),
        "the stored rate as it was"
    );
    // Exported at 30 on purpose: kept.
    let mut options = opened["options"].clone();
    options["fps"] = json!(30.0);
    first
        .native_command("export.begin", &json!({ "options": options }))
        .unwrap();
    let start = std::time::Instant::now();
    while revision() == before && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(stored()["fps"].as_f64(), Some(30.0));
    assert_eq!(stored()["fpsChosen"], json!(true));
    let reopened = sheet("export-chosen").export_snapshot().unwrap();
    assert_eq!(
        reopened["options"]["fps"].as_f64(),
        Some(30.0),
        "the chosen rate"
    );
    assert!(
        reopened["project"]["summary"]
            .as_str()
            .unwrap()
            .ends_with(" · 30 fps · composition is 24 fps"),
        "{}",
        reopened["project"]["summary"]
    );
    // Undo forgets the choice: the composition's rate again.
    kernel
        .call(
            "synthetic",
            Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(
        sheet("export-undone").export_snapshot().unwrap()["options"]["fps"].as_f64(),
        Some(24.0)
    );
    // Settings ▸ Project: setting the Export frame rate is choosing it, and
    // another export row keeps the choice.
    let mut settings = data::Backend::new(
        kernel.clone(),
        pm_surface::host_api::Identity {
            realm: "settings-rate".into(),
            generation: 1,
            project: "synthetic".into(),
        },
        "settings",
        false,
    )
    .unwrap();
    for (id, value) in [
        ("project.export-fps", json!(25.0)),
        ("project.quality", json!("max")),
    ] {
        let publication = settings.settings_snapshot().unwrap();
        let models::NativeCommand::Kernel(request) = settings.native_command("panel.settings", &json!({"revision":publication["revision"],"action":{"type":"write","id":id,"value":value}})).unwrap() else { panic!("actor request") };
        kernel.call("synthetic", request).wait().unwrap().unwrap();
    }
    assert_eq!(stored()["fps"].as_f64(), Some(25.0));
    assert_eq!(stored()["quality"], json!("max"));
    assert_eq!(stored()["fpsChosen"], json!(true));
    assert_eq!(
        sheet("export-settings").export_snapshot().unwrap()["options"]["fps"].as_f64(),
        Some(25.0)
    );
}

/// Range and size do not go stale as the frame rate did: a composition made
/// larger and longer after the sheet first opened exports at its new size and
/// length (Full is the composition's size; the work area or the whole length).
#[test]
fn the_export_sheet_follows_a_resized_and_lengthened_composition() {
    let actor = actor();
    let kernel = actor.handle();
    let mut sheet = data::Backend::new(
        kernel.clone(),
        pm_surface::host_api::Identity {
            realm: "export-resized".into(),
            generation: 1,
            project: "synthetic".into(),
        },
        "export",
        false,
    )
    .unwrap();
    let before = sheet.export_snapshot().unwrap();
    assert_eq!(before["project"]["summary"], "300 frames · 10 s · 640×360");
    let p = kernel.published("synthetic").unwrap();
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                pm_kernel::Call::Transact {
                    label: Some("Composition Settings".into()),
                    expected_revision: Some(p.revision()),
                    body: pm_kernel::WriteBody::Commands(vec![
                        pm_kernel::CompCommand::Set {
                            patch: Box::new(pm_kernel::commands::comps::CompPatch {
                                width: Some(1280.0),
                                height: Some(720.0),
                                duration: Some(12.0),
                                ..Default::default()
                            }),
                        }
                        .into(),
                    ]),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let after = sheet.export_snapshot().unwrap();
    assert_eq!(after["project"]["summary"], "360 frames · 12 s · 1280×720");
    assert_eq!(after["options"]["range"], before["options"]["range"]);
    assert_eq!(after["options"]["scale"], before["options"]["scale"]);
}

#[test]
fn a_contributed_layer_types_parameters_are_properties_rows() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    kernel.state_transaction(pm_kernel::state::StateTransaction {
        expected_revision: None,
        ops: vec![pm_kernel::state::StateOp::Register { registry:"layerTypes".into(), entry: pm_kernel::state::Registration {
            project: None,
            token:"synthetic-layer-token".into(), owner:Caller::native().writer,
            id:"synthetic.cursor".into(), definition: data::model(&json!({"id":"synthetic.cursor","label":"Synthetic Cursor","version":1,"width":128,"height":128,
                "params":[{"k":"size","label":"Cursor size","def":1,"min":0.1,"max":4,"step":0.01},{"k":"fill","label":"Fill","def":"#ffffff","type":"color"},{"k":"swap","label":"Swap fill / outline","def":false,"type":"toggle"},
                    {"k":"cursor","label":"Cursor type","def":0,"min":0,"max":10,"step":1,"options":[{"v":0,"label":"Arrow"},{"v":1,"label":"I-beam"}]},
                    {"k":"radius","label":"Radius","def":5,"defaultFrom":{"dimension":"width","factor":0.5}}],
                "renderer":{"kind":"fragment","fragment":"void main(){fragColor=vec4(1.0);}"}})).unwrap(),
        }}],
    }).wait().unwrap().unwrap();
    let project = pm_model::json::parse(r##"{"id":"synthetic","name":"Synthetic Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[{"id":"a","type":"extension","name":"Cursor","from":0,"dur":10,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[]}},"d":{"definition":"synthetic.cursor","version":1,"w":128,"h":128,"params":{"size":{"v":2,"kf":[]},"fill":{"v":"#112233","kf":[]},"swap":{"v":true,"kf":[]},"cursor":{"v":1,"kf":[]},"radius":{"v":12,"kf":[]}}},"fx":[]}]}"##).unwrap();
    kernel
        .open("synthetic", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    select_layer(&kernel, "a");
    let identity = pm_surface::host_api::Identity {
        realm: "inspector".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "inspector", false).unwrap();
    backend.sync().unwrap();
    let snapshot = properties::Properties::default()
        .snapshot(backend.model.as_mut().unwrap(), 0., false)
        .unwrap();
    let rows: Vec<Value> = snapshot["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["rows"].as_array().unwrap().clone())
        .collect();
    let row = |id: &str| {
        rows.iter()
            .find(|r| r["id"] == id)
            .unwrap_or_else(|| panic!("{id} in {rows:?}"))
            .clone()
    };
    let size = row("content.x.size");
    assert_eq!(size["label"], "Cursor size");
    assert_eq!(size["control"]["axes"][0]["value"], 2.);
    assert_eq!(size["control"]["axes"][0]["min"], 0.1);
    assert_eq!(size["animation"], "static");
    assert_eq!(row("content.x.fill")["control"]["kind"], "colour");
    assert_eq!(row("content.x.fill")["control"]["value"], "#112233");
    assert_eq!(row("content.x.swap")["control"]["kind"], "toggle");
    assert_eq!(row("content.x.swap")["label"], "Swap fill / outline");
    // A numeric parameter with options is a choice, as on main.
    let cursor = row("content.x.cursor");
    assert_eq!(cursor["control"]["kind"], "choice");
    assert_eq!(
        cursor["control"]["options"][1],
        json!({"v":1,"label":"I-beam"})
    );
    // Reset returns a parameter to its definition's default (`defaultFrom`:
    // half the layer's 128 px width), and Undo brings the authored value back.
    let x = |key: &str| {
        let mut inspector = pm_panel_inspector::Inspector::new(
            kernel.published("synthetic").unwrap(),
            Default::default(),
        );
        inspector
            .binding_state(
                &pm_panel_inspector::Binding::Property(pm_panel_inspector::PropertyId::new(
                    "a",
                    format!("x.{key}"),
                )),
                0.,
            )
            .unwrap()
            .value
            .as_f64()
    };
    for (key, default) in [("radius", 64.), ("size", 1.)] {
        backend.sync().unwrap();
        let request = backend
            .model
            .as_mut()
            .unwrap()
            .property_action(
                Caller::native(),
                &[pm_panel_inspector::PropertyId::new("a", format!("x.{key}"))],
                pm_panel_inspector::PropertyAction::Reset(None),
                0.,
            )
            .unwrap();
        kernel.call("synthetic", request).wait().unwrap().unwrap();
        assert_eq!(x(key), Some(default), "{key} reset");
    }
    kernel
        .call(
            "synthetic",
            Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(x("size"), Some(2.), "undo restores the authored size");
    // The mounted Properties panel draws the row, and its field writes the layer.
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("inspector").unwrap());
    let publication = panels.take_publications().pop().unwrap();
    let ids: Vec<String> = publication
        .surface
        .nodes()
        .values()
        .filter_map(|n| n.props.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let field = publication
        .surface
        .nodes()
        .values()
        .find(|n| n.props.get("id").and_then(Value::as_str) == Some("value:content.x.size:0"))
        .unwrap_or_else(|| panic!("size field in {ids:?}"));
    let handle = field.props["binding"].as_str().unwrap().to_owned();
    finish(panels.write("inspector", &handle, json!(3.)).unwrap());
    let mut inspector = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    );
    let size = inspector
        .binding_state(
            &pm_panel_inspector::Binding::Property(pm_panel_inspector::PropertyId::new(
                "a", "x.size",
            )),
            0.,
        )
        .unwrap();
    assert_eq!(size.value.as_f64(), Some(3.));
    panels.close();
}

#[test]
fn type_settings_list_a_variable_fonts_axes_and_saved_axes_of_a_missing_font() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    // A variable and a plain font every system of ours has.
    let (variable, plain) = if cfg!(target_os = "macos") { ("Skia", "Helvetica") } else { ("Inter", "Noto Sans Symbols 2") };
    let project = pm_model::json::parse(&r##"{"id":"synthetic","name":"Synthetic Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[
      {"id":"skia","type":"text","name":"Variable","from":0,"dur":10,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[]}},"d":{"text":"A","font":"Skia","color":"#112233"},"fx":[]},
      {"id":"plain","type":"text","name":"Static","from":0,"dur":10,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[]}},"d":{"text":"B","font":"Helvetica","color":"#112233"},"fx":[]},
      {"id":"gone","type":"text","name":"Missing","from":0,"dur":10,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[]}},"d":{"text":"C","font":"No Such Family 7f3a","color":"#112233","fontAxis.wdth":{"v":88.62,"kf":[],"expr":null}},"fx":[]},
      {"id":"system","type":"text","name":"Default","from":0,"dur":10,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[]}},"d":{"text":"D","font":"SF Pro Display","color":"#112233"},"fx":[]}]}"##.replace("Skia", variable).replace("Helvetica", plain)).unwrap();
    kernel
        .open("synthetic", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    let select = |id: &str| {
        kernel
            .call(
                "synthetic",
                Request::new(
                    Caller::native(),
                    SelectionCall::Layers {
                        ids: vec![id.into()],
                        add: false,
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
    };
    let mut presenter = properties::Properties::default();
    let section = |id: &str, presenter: &mut properties::Properties| {
        select(id);
        let mut model = pm_panel_inspector::Inspector::new(
            kernel.published("synthetic").unwrap(),
            Default::default(),
        );
        let publication = presenter.snapshot(&mut model, 0., false).unwrap();
        let found = publication["sections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "type")
            .cloned();
        (found, model)
    };
    // A variable font: one row per axis, Weight among them.
    let (variable, mut model) = section("skia", &mut presenter);
    let variable = variable.expect("the font has variation axes");
    let weight = variable["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["label"] == "Weight")
        .expect("Weight axis")
        .clone();
    assert!(variable.get("action").is_none());
    // Typing a value stores the axis the layer didn't have yet.
    let handle = weight["control"]["axes"][0]["binding"]["handle"]
        .as_str()
        .unwrap();
    let request = presenter
        .write(&mut model, Caller::native(), handle, 1.5f64.into(), 0.)
        .unwrap();
    let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
    model.sync(kernel.published("synthetic").unwrap());
    let text = pm_model::json::to_canonical_string(&model.layer("skia").unwrap().to_owned());
    assert!(text.contains("fontAxis.wght"), "{text}");
    // A static font has nothing to set.
    assert!(section("plain", &mut presenter).0.is_none());
    // A missing font keeps the axes the layer saved, says so, offers a refresh.
    let gone = section("gone", &mut presenter)
        .0
        .expect("saved axes stay visible");
    let rows = gone["rows"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|r| r["label"] == "Width" && r["control"]["axes"][0]["value"] == 88.62)
    );
    assert!(
        rows.iter()
            .any(|r| r["control"]["kind"] == "status" && r["control"]["value"] == "Not installed")
    );
    assert_eq!(gone["action"], "refresh-fonts");
    // New text's font, SF Pro Display, is one of the Mac's own fonts, as in
    // v1, also where Apple's download is not installed: not "missing".
    #[cfg(target_os = "macos")]
    assert!(section("system", &mut presenter).0.is_none());
    // Elsewhere it is no one's, and the section says so.
    #[cfg(not(target_os = "macos"))]
    assert_eq!(section("system", &mut presenter).0.expect("it is missing")["action"], "refresh-fonts");
}

#[test]
fn properties_omit_3d_scene_for_an_empty_composition() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let project = pm_model::json::parse(
        r#"{"id":"synthetic","name":"Empty","w":640,"h":360,"fps":30,"dur":5,"layers":[],"assets":{},"comps":{}}"#,
    )
    .unwrap();
    kernel
        .open("synthetic", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    let mut model = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    );
    let p = properties::Properties::default()
        .snapshot(&mut model, 0., false)
        .unwrap();
    assert!(
        p["sections"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["id"] != "3d.scene")
    );
}

#[test]
fn inspector_anchor_preset_moves_the_pivot_and_position_together() {
    let actor = actor();
    let kernel = actor.handle();
    select_layer(&kernel, "a");
    let mut presenter = properties::Properties::default();
    let mut model = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    );
    // Enabling 3D populates the saved layer's missing transform channels.
    let enable = model
        .set(
            Caller::native(),
            pm_panel_inspector::Binding::Layer {
                layer: "a".into(),
                field: "threeD".into(),
            },
            true.into(),
            0.,
        )
        .unwrap();
    kernel.call("synthetic", enable).wait().unwrap().unwrap();
    model.sync(kernel.published("synthetic").unwrap());
    presenter.snapshot(&mut model, 0., false).unwrap();
    let preset = |x| json!({"type":"anchor-preset","row":"anchor","x":x,"y":2});
    assert!(
        presenter
            .intent(&mut model, Caller::native(), &preset(3), 0.)
            .is_err()
    );
    let request = presenter
        .intent(&mut model, Caller::native(), &preset(2), 0.)
        .unwrap()
        .unwrap();
    let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert!(
        !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
        "{:?}",
        ack.reply
    );
    let published = kernel.published("synthetic").unwrap();
    assert_eq!(
        published.history.undo_label.as_deref(),
        Some("Set Anchor Point")
    );
    let mut mirror = pm_kernel::QueryMirror::new(&published);
    assert_eq!(
        anchor_preset(mirror.queries(), model.selected_layers(), 0.).unwrap(),
        Some([2, 2])
    );
    // The first open after the command must show the actual stored pivot.
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("inspector").unwrap());
    let initial = publication(&panels, |p| has(p, "id", "anchor-presets:0"));
    let trigger = initial.surface.nodes().values().find(|node| {
        node.props.get("id").and_then(Value::as_str) == Some("anchor-presets:0")
    }).unwrap();
    assert_eq!(trigger.props["aria-haspopup"], "dialog");
    finish(panels.event(
        "inspector", initial.generation, initial.surface.revision(), trigger.id,
        "click", EventDetail::default(),
    ).unwrap());
    let open = publication(&panels, |p| has(p, "id", "anchor-grid"));
    let selected: Vec<_> = open.surface.nodes().values()
        .filter(|node| node.props.get("aria-pressed") == Some(&Value::Bool(true)))
        .filter_map(|node| node.props.get("id")?.as_str())
        .filter(|id| id.starts_with("anchor-preset:"))
        .collect();
    assert_eq!(selected, ["anchor-preset:2:2"]);
    let mut value = |path| {
        mirror
            .queries()
            .evaluate(None, "a", path, 0.)
            .unwrap()
            .as_f64()
            .unwrap()
    };
    assert_eq!(value("position.x") - value("anchor.x"), 320.);
    assert_eq!(value("position.y") - value("anchor.y"), 180.);
}

#[test]
fn inspector_anchor_grid_reads_all_presets_and_rejects_a_custom_pivot() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let project = pm_model::json::parse(r#"{
        "id":"synthetic","compId":"c","w":640,"h":360,"fps":30,"dur":10,
        "assets":{},"comps":{},"layers":[{
            "id":"a","type":"solid","name":"Card","from":0,"dur":10,"on":true,
            "p":{"anchor.x":{"v":0,"kf":[]},"anchor.y":{"v":0,"kf":[]},
                 "position.x":{"v":320,"kf":[]},"position.y":{"v":180,"kf":[]},
                 "scale.x":{"v":100,"kf":[]},"scale.y":{"v":100,"kf":[]}},
            "d":{"w":120,"h":64},"fx":[]
        }]
    }"#).unwrap();
    kernel.open("synthetic", OpenSource::Untitled(project)).wait().unwrap().unwrap();
    select_layer(&kernel, "a");
    let layers = ["a".to_string()];
    for y in 0..3 {
        for x in 0..3 {
            let mut model = pm_panel_inspector::Inspector::new(
                kernel.published("synthetic").unwrap(),
                Default::default(),
            );
            let mut presenter = properties::Properties::default();
            presenter.snapshot(&mut model, 0., false).unwrap();
            let intent = json!({"type":"anchor-preset","row":"anchor","x":x,"y":y});
            let request = presenter.intent(&mut model, Caller::native(), &intent, 0.).unwrap().unwrap();
            let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
            assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)), "{:?}", ack.reply);
            let mut mirror = pm_kernel::QueryMirror::new(&kernel.published("synthetic").unwrap());
            assert_eq!(anchor_preset(mirror.queries(), &layers, 0.).unwrap(), Some([x, y]));
        }
    }
    let mut model = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    );
    let request = model.set(
        Caller::native(),
        pm_panel_inspector::Binding::Property(pm_panel_inspector::PropertyId::new("a", "anchor.x")),
        pm_model::Value::Number(3.5), 0.,
    ).unwrap();
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    let mut mirror = pm_kernel::QueryMirror::new(&kernel.published("synthetic").unwrap());
    assert_eq!(anchor_preset(mirror.queries(), &layers, 0.).unwrap(), None);
}

#[test]
fn studio_scale_toggle_preserves_xyz_proportions_and_explicit_unlinking() {
    let actor = actor();
    let kernel = actor.handle();
    let caller = Caller::native();
    let run = |request| {
        let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
        assert!(
            !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
            "{:?}",
            ack.reply
        );
    };
    run(Request::new(
        caller,
        pm_kernel::Call::Transact {
            label: None,
            expected_revision: None,
            body: pm_kernel::WriteBody::Commands(vec![
                pm_kernel::Scene3dCommand::Apply {
                    comp: None,
                    args: data::model(&json!({
                        "operation":"add_object", "id":"box",
                        "object":{"source":{"primitive":"box"}}
                    }))
                    .unwrap(),
                    selection: vec![],
                    time: 0.,
                    autokey: false,
                }
                .into(),
            ]),
        },
    ));
    select_layer(&kernel, "box");
    let mut presenter = properties::Properties::default();
    let mut model = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    );
    let toggle = json!({"type":"row-action","row":"scale","action":"link"});
    enum Step {
        Set(usize, f64),
        Toggle,
        Done,
    }
    for (linked, expected, edit) in [
        (true, [100.; 3], Step::Set(1, 100.38)),
        (true, [100.38; 3], Step::Toggle),
        (false, [100.38; 3], Step::Set(0, 50.19)),
        (false, [50.19, 100.38, 100.38], Step::Toggle),
        (true, [50.19, 100.38, 100.38], Step::Set(2, 200.)),
        (true, [100., 200., 200.], Step::Done),
    ] {
        let published = kernel.published("synthetic").unwrap();
        model.sync(published.clone());
        let snapshot = presenter.snapshot(&mut model, 0., false).unwrap();
        let row = snapshot["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["rows"].as_array().unwrap())
            .find(|r| r["id"] == "scale")
            .unwrap();
        assert_eq!(row["linked"], linked);
        let timeline = pm_panel_timeline::TimelineIndex::from_snapshot(&published.snapshot);
        assert_eq!(timeline.layer("box").unwrap().scale_linked, linked);
        let axes = &row["control"]["axes"];
        for (i, value) in expected.iter().enumerate() {
            assert!((axes[i]["value"].as_f64().unwrap() - value).abs() < 1e-6);
        }
        match edit {
            Step::Set(axis, value) => {
                let handle = axes[axis]["binding"]["handle"].as_str().unwrap();
                run(presenter
                    .write(&mut model, caller, handle, value.into(), 0.)
                    .unwrap());
            }
            Step::Toggle => run(presenter
                .intent(&mut model, caller, &toggle, 0.)
                .unwrap()
                .unwrap()),
            Step::Done => {}
        }
    }
}

/// 3d-studio.md §8 through the Properties presenter: each role's sections,
/// a channel row writing like any property, and pop-ups and checkboxes
/// going through the Studio's typed edits.
#[test]
fn properties_show_the_3d_section_for_models_lights_and_cameras() {
    let actor = actor();
    let kernel = actor.handle();
    let run = |args: Value| {
        let call = pm_kernel::Call::Transact {
            label: None,
            expected_revision: None,
            body: pm_kernel::WriteBody::Commands(vec![
                pm_kernel::Scene3dCommand::Apply {
                    comp: None,
                    args: data::model(&args).unwrap(),
                    selection: vec![],
                    time: 0.,
                    autokey: false,
                }
                .into(),
            ]),
        };
        let ack = kernel
            .call("synthetic", Request::new(Caller::native(), call))
            .wait()
            .unwrap()
            .unwrap();
        if let pm_kernel::Reply::Throw(e) = &ack.reply {
            panic!("{args}: {e}");
        }
    };
    run(json!({"operation":"add_object","id":"model","object":{"source":{"primitive":"box"}}}));
    run(json!({"operation":"add_light","id":"lamp","light":{"type":"area"}}));
    // This saved camera has optional bokeh channels authored.
    run(json!({"operation":"add_camera","id":"cam","camera":{"p":{"irisShape":0,"irisRoundness":0}}}));
    let mut presenter = properties::Properties::default();
    let publish = |presenter: &mut properties::Properties, id: &str| {
        select_layer(&kernel, id);
        let mut model = pm_panel_inspector::Inspector::new(
            kernel.published("synthetic").unwrap(),
            Default::default(),
        );
        let publication = presenter.snapshot(&mut model, 0., false).unwrap();
        (model, publication)
    };
    let titles = |p: &Value| {
        p["sections"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["id"].as_str().unwrap().starts_with("3d."))
            .map(|s| s["title"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let row = |p: &Value, id: &str| {
        p["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["rows"].as_array().unwrap())
            .find(|r| r["id"] == id)
            .cloned()
    };
    let labels = |p: &Value, section: &str| {
        p["sections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["title"] == section)
            .map(|s| {
                s["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r["label"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let write = |presenter: &properties::Properties,
                 model: &mut pm_panel_inspector::Inspector,
                 row: &Value,
                 value: Value| {
        let handle = row["control"]["binding"]["handle"]
            .as_str()
            .or(row["control"]["axes"][0]["binding"]["handle"].as_str())
            .unwrap();
        let request = presenter
            .write(
                model,
                Caller::native(),
                handle,
                data::model(&value).unwrap(),
                0.,
            )
            .unwrap();
        let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
        if let pm_kernel::Reply::Throw(e) = &ack.reply {
            panic!("{value}: {e}");
        }
        model.sync(kernel.published("synthetic").unwrap());
    };

    let (mut model, p) = publish(&mut presenter, "model");
    assert_eq!(
        titles(&p),
        [
            "Model",
            "Material",
            "Material Details",
            "Texture Maps",
            "Material Options"
        ]
    );
    // A 3D layer is named for what it is and has no 2D canvas rows.
    assert_eq!(p["target"]["first"]["typeLabel"], "3D Shape");
    assert_eq!(p["target"]["first"]["studio"], true);
    assert!(row(&p, "content.w").is_none());
    // The shadow switches only show while one is off (AE 27 Material Options
    // replace them).
    assert_eq!(labels(&p, "Model"), ["Source"]);
    assert_eq!(
        labels(&p, "Material"),
        [
            "Finish",
            "Screen",
            "Color",
            "Roughness",
            "Metalness",
            "Opacity"
        ]
    );
    assert_eq!(row(&p, "3d.finish").unwrap()["hidden"], true);
    let shelf = p["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["title"] == "Material")
        .unwrap()["finishes"]
        .clone();
    assert_eq!(shelf.as_array().unwrap().len(), 11);
    assert_eq!(
        labels(&p, "Material Options"),
        [
            "Casts Shadows",
            "Accepts Shadows",
            "Accepts Lights",
            "Appears in Reflections"
        ]
    );
    assert_eq!(row(&p, "3d.source").unwrap()["control"]["value"], "Cube");
    let roughness = row(&p, "m.roughness").unwrap();
    assert_eq!(roughness["control"]["axes"][0]["min"], 0.02);
    assert_eq!(roughness["animation"], "static");
    write(&presenter, &mut model, &roughness, json!(0.5));
    write(
        &presenter,
        &mut model,
        &row(&p, "3d.options.castsShadows").unwrap(),
        json!("only"),
    );
    write(
        &presenter,
        &mut model,
        &row(&p, "3d.finish").unwrap(),
        json!("gold"),
    );
    let (_, p) = publish(&mut presenter, "model");
    assert_eq!(
        row(&p, "3d.options.castsShadows").unwrap()["control"]["value"],
        "only"
    );
    // The finish wrote its own roughness over the earlier edit.
    assert_ne!(
        row(&p, "m.roughness").unwrap()["control"]["axes"][0]["value"],
        0.5
    );
    let transform = p["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "transform")
        .unwrap()
        .clone();
    assert_eq!(
        transform["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["control"]["axes"].as_array().unwrap().len())
            .collect::<Vec<_>>(),
        [3, 3, 3]
    );

    let (mut model, p) = publish(&mut presenter, "lamp");
    assert_eq!(titles(&p), ["Light"]);
    // Everything the Light tool's panel held is here, with the light: no
    // separate panel (3d-studio.md §8).
    assert_eq!(
        labels(&p, "Light"),
        [
            "Type",
            "Color",
            "Brightness",
            "Width",
            "Height",
            "Temperature",
            "Distance",
            "Cast Shadows"
        ]
    );
    // A light aims by its target: Transform shows it under Position, and
    // hides the rotation the renderer ignores.
    let transform: Vec<String> = p["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "transform")
        .unwrap()["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["label"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(transform, ["Position", "Target"]);
    let stored = |id: &str| {
        let p = kernel.published("synthetic").unwrap();
        let root = data::wire(&p.snapshot.root().unwrap().to_value());
        fn find(v: &Value, id: &str) -> Option<Value> {
            match v {
                Value::Object(o)
                    if o.get("id").and_then(Value::as_str) == Some(id) && o.contains_key("p") =>
                {
                    Some(v.clone())
                }
                Value::Object(o) => o.values().find_map(|c| find(c, id)),
                Value::Array(a) => a.iter().find_map(|c| find(c, id)),
                _ => None,
            }
        }
        find(&root, id).unwrap()
    };
    // Temperature writes the light's colour; Distance slides it along its
    // aim, both as one Undo through the Studio's typed edits.
    let before = stored("lamp");
    write(
        &presenter,
        &mut model,
        &row(&p, "3d.light.adjust.temperature").unwrap(),
        json!(3200.),
    );
    let warm = stored("lamp");
    assert_ne!(
        warm["d"]["data"]["light"]["p"]["color"],
        before["d"]["data"]["light"]["p"]["color"]
    );
    let (mut model, p) = publish(&mut presenter, "lamp");
    let distance = row(&p, "3d.light.adjust.distance").unwrap();
    let was = distance["control"]["axes"][0]["value"].as_f64().unwrap();
    write(&presenter, &mut model, &distance, json!(was * 2.));
    let (mut model, p) = publish(&mut presenter, "lamp");
    let now = row(&p, "3d.light.adjust.distance").unwrap()["control"]["axes"][0]["value"]
        .as_f64()
        .unwrap();
    assert!((now - was * 2.).abs() < 1e-6, "{was} -> {now}");
    write(
        &presenter,
        &mut model,
        &row(&p, "3d.type").unwrap(),
        json!("spot"),
    );
    let (_, p) = publish(&mut presenter, "lamp");
    assert_eq!(
        labels(&p, "Light"),
        [
            "Type",
            "Color",
            "Brightness",
            "Range",
            "Falloff",
            "Spread",
            "Softness",
            "Temperature",
            "Distance",
            "Cast Shadows"
        ]
    );

    let (mut model, p) = publish(&mut presenter, "cam");
    assert_eq!(p["target"]["first"]["typeLabel"], "Camera");
    assert_eq!(titles(&p), ["Camera", "Depth of Field", "Environment"]);
    let sections = p["sections"].as_array().unwrap();
    assert_eq!(
        sections
            .iter()
            .take(4)
            .map(|s| (
                s["title"].as_str().unwrap(),
                s["collapsed"].as_bool().unwrap()
            ))
            .collect::<Vec<_>>(),
        [
            ("Transform", false),
            ("Camera", false),
            ("Depth of Field", true),
            ("Environment", true),
        ]
    );
    assert_eq!(
        labels(&p, "Camera"),
        ["Projection", "Field of View", "Clip Start", "Clip End",]
    );
    assert_eq!(labels(&p, "Depth of Field"), ["Enabled"]);
    assert_eq!(
        labels(&p, "Environment"),
        [
            "Ambient",
            "Ambient Color",
            "Exposure",
            "Shadows",
            "Background"
        ]
    );
    let collapsed = |p: &Value, id: &str| {
        p["sections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .unwrap()["collapsed"]
            .as_bool()
            .unwrap()
    };
    write(
        &presenter,
        &mut model,
        &row(&p, "3d.dof.enabled").unwrap(),
        json!(true),
    );
    let (mut model, p) = publish(&mut presenter, "cam");
    assert!(!collapsed(&p, "3d.depth-of-field"));
    assert_eq!(
        labels(&p, "Depth of Field"),
        ["Enabled", "Focus Distance", "Blur"]
    );
    assert!(row(&p, "3d.dof.focusTarget").is_none());
    assert!(row(&p, "3d.dof.irisShape").is_none());
    let pick = |row: &str| json!({"type":"row-action", "row":row, "action":"pick-focus"});
    assert!(presenter.intent(&mut model, Caller::native(), &pick("camera.blur"), 0.).is_err());
    assert!(presenter.intent(&mut model, Caller::native(), &pick("camera.focusDistance"), 0.)
        .unwrap().is_none());
    assert_eq!(presenter.commands.pop(), Some(("properties.pickFocus".into(), vec![json!("cam")])));
    for id in ["camera.focusDistance", "camera.blur", "environment.exposure"] {
        let request = presenter
            .intent(&mut model, Caller::native(), &json!({"type":"key","row":id}), 0.)
            .unwrap()
            .unwrap();
        let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
        assert!(
            !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
            "{:?}",
            ack.reply
        );
        model.sync(kernel.published("synthetic").unwrap());
    }
    write(
        &presenter,
        &mut model,
        &row(&p, "3d.dof.enabled").unwrap(),
        json!(false),
    );
    let (mut model, p) = publish(&mut presenter, "cam");
    assert_eq!(labels(&p, "Depth of Field"), ["Enabled"]);
    assert!(!collapsed(&p, "3d.depth-of-field"));
    assert!(!collapsed(&p, "3d.environment"));
    assert!(presenter
        .intent(
            &mut model,
            Caller::native(),
            &json!({"type":"collapse","section":"3d.environment","collapsed":true}),
            0.,
        )
        .unwrap()
        .is_none());
    let (mut model, p) = publish(&mut presenter, "cam");
    assert!(collapsed(&p, "3d.environment"));

    write(
        &presenter,
        &mut model,
        &row(&p, "3d.projection").unwrap(),
        json!("orthographic"),
    );
    let (_, p) = publish(&mut presenter, "cam");
    assert_eq!(labels(&p, "Camera")[1], "Zoom");
    assert!(labels(&p, "Depth of Field").is_empty());
    assert!(row(&p, "3d.samples").is_none());
    assert!(row(&p, "3d.scene.quality").is_none());
    assert!(labels(&p, "Shot").is_empty());

    // With nothing selected, the composition's 3D Scene section controls the sky.
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec![],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let mut model = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    );
    let p = presenter.snapshot(&mut model, 0., false).unwrap();
    let scene = p["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "3d.scene")
        .unwrap();
    assert!(scene["action"].is_null());
    assert_eq!(labels(&p, "3D Scene"), ["Sky"]);
    assert_eq!(row(&p, "3d.scene.sky").unwrap()["control"]["value"], "none");

    // A 2D shape has no 3D section, only Extrude, off.
    let (mut model, p) = publish(&mut presenter, "a");
    assert_eq!(titles(&p), ["Extrude"]);
    let on = row(&p, "3d.extrude.enabled").unwrap();
    assert_eq!(on["control"]["value"], false);
    // One click: depth from the artwork's size, a rounded bevel and four
    // surfaces, the composition already being lit.
    write(&presenter, &mut model, &on, json!(true));
    let p = presenter.snapshot(&mut model, 0., false).unwrap();
    assert_eq!(titles(&p), ["Extrude", "Surface Material"]);
    assert_eq!(
        row(&p, "geo.depth").unwrap()["control"]["axes"][0]["value"],
        32.
    );
    assert_eq!(
        row(&p, "3d.extrude.bevelStyle").unwrap()["control"]["value"],
        "convex"
    );
    // The face is a stored channel now, keyframeable like any property.
    assert!(row(&p, "ms.front.roughness").is_some());
    let surface = row(&p, "3d.extrude.surface").unwrap();
    assert_eq!(surface["control"]["value"], "front");
    assert_eq!(surface["control"]["options"].as_array().unwrap().len(), 4);
    write(&presenter, &mut model, &surface, json!("side"));
    let p = presenter.snapshot(&mut model, 0., false).unwrap();
    assert_eq!(row(&p, "3d.extrude.surface").unwrap()["control"]["value"], "side");
    assert!(row(&p, "ms.front.roughness").is_none());
    // Why the card draws no 3D is a sentence already; other reasons aren't.
    presenter.failures = json!({"model": {"said": "3D needs another card."}, "lamp": "layer lamp: lost"});
    assert_eq!(publish(&mut presenter, "model").1["target"]["first"]["error"], "3D needs another card.");
    let lamp = publish(&mut presenter, "lamp").1;
    assert!(lamp["target"]["first"]["error"].as_str().unwrap().starts_with("This 3D layer couldn’t"));
}

/// P1 (Sol, PM-750): Settings still says signed in, but Powermove refused
/// the session (Aero reads it as signed out): the Powermove Account row's
/// way back is Sign In, never only Sign Out.
#[test]
#[cfg_attr(not(target_os = "macos"), ignore = "no Powermove sign-in here yet")]
fn a_rejected_powermove_session_offers_sign_in_in_providers() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "settings", false).unwrap();
    backend.native.facts = json!({"cloud":{"revision":1,"signedIn":true,"identity":"@maker",
        "email":"person@example.com","rememberInstalls":false}}).into();
    // No session Aero can use: what a refused (401) session reads as.
    backend.native.agent_link.set_environment(
        pm_agents::launch::Environment {
            aero: Some(pm_agents::aero::Launcher(std::sync::Arc::new(|_, _, _| {
                Err("unused".into())
            }))),
            ..Default::default()
        },
        std::sync::Arc::new(|_| Ok(())),
    );
    let accounts = backend.native.agent_link.accounts().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while accounts.aero() != pm_agents::inference::Standing::SignedOut {
        assert!(
            std::time::Instant::now() < deadline,
            "Aero never read the session"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let rows = backend.account_rows();
    let row = rows
        .iter()
        .find(|r| r["id"] == "providers.powermove")
        .unwrap();
    assert_eq!(row["action"], "account.sign-in", "{row}");
    assert_eq!(row["actionLabel"], "Sign In…");
    assert!(row["detail"].as_str().unwrap().contains("ended"), "{row}");
    backend.native.agent_link.close();
}

/// A Powermove account that is signed in (its session goes nowhere here).
#[derive(Debug)]
struct SignedIn;
impl pm_agents::inference::PowermoveAccount for SignedIn {
    fn session(&self) -> Option<pm_agents::inference::Session> {
        Some(pm_agents::inference::Session {
            origin: "https://cloud.trypowermove.com".into(),
            token: "t".into(),
        })
    }
}
/// Settings › Providers with the development switch on: three providers,
/// each for its harness (Powermove Account for Aero, OpenAI for Codex,
/// Anthropic for Claude Code); no Custom endpoint and no Aerolite row.
#[test]
fn providers_are_the_powermove_account_for_aero_openai_for_codex_and_anthropic_for_claude_code() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "settings", false).unwrap();
    backend.native.facts = json!({"cloud":{"revision":1,"signedIn":true,"identity":"@maker",
        "email":"person@example.com","rememberInstalls":false},
        "provider":{"revision":1,"connected":true,"url":"http://a.invalid/v1","model":"m"}}).into();
    backend.native.agent_link.set_environment(
        pm_agents::launch::Environment {
            aero: Some(pm_agents::aero::Launcher(std::sync::Arc::new(|_, _, _| {
                Err("unused".into())
            }))),
            powermove: Some(std::sync::Arc::new(SignedIn)),
            ..Default::default()
        },
        std::sync::Arc::new(|_| Ok(())),
    );
    let rows = backend.account_rows();
    let providers: Vec<_> = rows
        .iter()
        .filter(|r| r["section"] == "providers")
        .collect();
    let groups: Vec<&str> = providers
        .iter()
        .filter_map(|r| r["group"].as_str())
        .collect();
    let mut seen = groups.clone();
    seen.dedup();
    assert_eq!(
        seen,
        [
            "Powermove Account (Aero)",
            "OpenAI (Codex)",
            "Anthropic (Claude Code)"
        ]
    );
    let aero = providers
        .iter()
        .find(|r| r["id"] == "providers.powermove")
        .unwrap();
    if let Some(away) = pm_agents::inference::AWAY {
        assert_eq!((&aero["action"], &aero["detail"]), (&Value::Null, &json!(away)));
    } else {
        assert_eq!(aero["action"], "account.sign-out");
        assert!(
            aero["detail"]
                .as_str()
                .unwrap()
                .starts_with("Signed in as @maker.")
        );
    }
    for gone in [
        "providers.custom",
        "providers.custom-remove",
        "providers.aerolite",
    ] {
        assert!(providers.iter().all(|r| r["id"] != gone), "{gone}");
    }
    for row in &providers {
        let detail = row["detail"].as_str().unwrap_or_default();
        assert!(
            !detail.contains("Powermove only") && !detail.contains("and Powermove"),
            "{row}"
        );
    }
    backend.native.agent_link.close();
}

#[test]
fn powermove_account_rows_and_actions_reach_the_app_through_settings() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "settings", false).unwrap();
    backend.native.facts = json!({"cloud":{"revision":4,"signedIn":true,"identity":"@maker",
        "email":"person@example.com","rememberInstalls":false}}).into();
    let publication = backend.settings_snapshot().unwrap();
    let rows = publication["rows"].as_array().unwrap();
    let remember = rows.iter().find(|r| r["id"] == "account.remember").unwrap();
    // The switch acts through a lease, like every other Settings switch.
    assert!(remember["binding"].as_str().is_some_and(|b| !b.is_empty()));
    let revision = publication["revision"].clone();
    for (action, command) in [
        (
            json!({"type":"write","id":"account.remember","value":true}),
            "cloudRememberOn",
        ),
        (
            json!({"type":"row","id":"account.sign-in","action":"account.sign-out"}),
            "cloudSignOut",
        ),
        (
            json!({"type":"row","id":"account.delete","action":"account.delete"}),
            "cloudDeleteAccount",
        ),
    ] {
        backend.native.platform.clear();
        backend
            .native_command(
                "panel.settings",
                &json!({"revision":revision,"action":action}),
            )
            .unwrap();
        assert_eq!(
            backend.native.platform,
            [("command".to_owned(), json!({ "name": command }))]
        );
    }
    // A new account state is a new publication.
    std::sync::Arc::make_mut(&mut backend.native.facts)["cloud"]["revision"] = json!(5);
    assert_ne!(backend.settings_snapshot().unwrap()["revision"], revision);
    // A button pressed on the older publication still lands while the newest
    // offers that row the same action; a write or a changed action does not.
    let stale = |action: Value| json!({"revision":revision,"action":action});
    backend.native.platform.clear();
    backend
        .native_command(
            "panel.settings",
            &stale(json!({"type":"row","id":"account.sign-in","action":"account.sign-out"})),
        )
        .unwrap();
    assert_eq!(
        backend.native.platform,
        [("command".to_owned(), json!({ "name": "cloudSignOut" }))]
    );
    for action in [
        json!({"type":"write","id":"account.remember","value":false}),
        json!({"type":"row","id":"account.sign-in","action":"account.sign-in"}),
    ] {
        backend.native.platform.clear();
        assert!(
            backend
                .native_command("panel.settings", &stale(action))
                .is_err()
        );
        assert!(backend.native.platform.is_empty());
    }
}
/// Settings › General › Timeline › Hover to Scrub: the app's skimming choice
/// (View ▸ Skimming), off by default, shown with or without a project,
/// written through the app, and republished when the menu changes it.
#[test]
fn hover_to_scrub_is_a_settings_switch_that_follows_and_drives_skimming() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "settings", false).unwrap();
    let skim = |p: &Value| {
        p["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "timeline.skimming")
            .cloned()
            .unwrap()
    };
    // A new profile starts with skimming off.
    let first = backend.settings_snapshot().unwrap();
    let row = skim(&first);
    assert_eq!(row["control"], "switch");
    assert_eq!(row["section"], "general");
    assert_eq!(row["label"], "Hover to Scrub");
    assert_eq!(row["value"], false);
    assert!(row["binding"].as_str().is_some_and(|b| !b.is_empty()));
    // Enabling it in Settings updates the app and the row immediately.
    backend.native.platform.clear();
    let models::NativeCommand::Value(after) = backend
        .native_command(
            "panel.settings",
            &json!({"revision":first["revision"],"action":{"type":"write","id":"timeline.skimming","value":true}}),
        )
        .unwrap()
    else {
        panic!("the new publication")
    };
    assert_eq!(
        backend.native.platform,
        [("command".to_owned(), json!({ "name": "skimmingOn" }))]
    );
    assert_eq!(skim(&after)["value"], true);
    // Only on or off.
    let latest = backend.settings_snapshot().unwrap();
    assert!(
        backend
            .native_command(
                "panel.settings",
                &json!({"revision":latest["revision"],"action":{"type":"write","id":"timeline.skimming","value":"yes"}}),
            )
            .is_err()
    );
    // Turning it off in the View menu updates Settings.
    std::sync::Arc::make_mut(&mut backend.native.facts)["skimming"] = json!(false);
    let menu = backend.settings_snapshot().unwrap();
    assert_ne!(menu["revision"], latest["revision"]);
    assert_eq!(skim(&menu)["value"], false);
}
/// Settings › General › Interface's switches: off until turned on, shown
/// without a project, written through the app.
#[test]
fn interface_choices_are_general_switches_the_app_saves() {
    interface_switch("interface.reduceMotion", "Reduce Interface Motion", ["reduceMotionOn", "reduceMotionOff"]);
    interface_switch("interface.evenSidePanels", "Split Side Panels Evenly", ["evenSidePanelsOn", "evenSidePanelsOff"]);
}
fn interface_switch(id: &str, label: &str, [turn_on, turn_off]: [&str; 2]) {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "settings", false).unwrap();
    let row = |p: &Value| {
        p["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .cloned()
            .unwrap()
    };
    let first = backend.settings_snapshot().unwrap();
    assert_eq!(row(&first)["section"], "general");
    assert_eq!(row(&first)["label"], label);
    assert_eq!(row(&first)["control"], "switch");
    assert_eq!(row(&first)["value"], false);
    assert!(row(&first)["binding"].as_str().is_some_and(|b| !b.is_empty()));
    let mut latest = first;
    for (on, command) in [(true, turn_on), (false, turn_off)] {
        backend.native.platform.clear();
        let models::NativeCommand::Value(after) = backend
            .native_command(
                "panel.settings",
                &json!({"revision":latest["revision"],"action":{"type":"write","id":id,"value":on}}),
            )
            .unwrap()
        else {
            panic!("the new publication")
        };
        assert_eq!(
            backend.native.platform,
            [("command".to_owned(), json!({ "name": command }))]
        );
        assert_eq!(row(&after)["value"], on);
        assert_ne!(after["revision"], latest["revision"]);
        latest = after;
    }
    assert!(
        backend
            .native_command(
                "panel.settings",
                &json!({"revision":latest["revision"],"action":{"type":"write","id":id,"value":"yes"}}),
            )
            .is_err()
    );
}
/// A press from an older Settings publication acts only on the account or
/// provider that publication showed: provider B replacing A, or another
/// account signing in, refuses a stale Disconnect / Sign Out / Delete.
#[test]
fn stale_settings_presses_never_reach_a_different_account_or_provider() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "settings", false).unwrap();
    let provider = |revision: u64, url: &str| {
        json!({"revision":revision,"connected":true,"type":"OpenAI-compatible","url":url,
            "model":"m","hasKey":true})
    };
    backend.native.facts = json!({
        "cloud":{"revision":1,"signedIn":true,"identity":"@maker","email":"a@example.com"},
        "provider":provider(1, "http://a.invalid/v1"),
    }).into();
    let seen = backend.settings_snapshot().unwrap()["revision"].clone();
    assert!(
        backend.settings_snapshot().unwrap()["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("target").is_none()),
        "targets are not published"
    );
    let press = |backend: &mut data::Backend, revision: &Value, id: &str, action: &str| {
        backend.native.platform.clear();
        let landed = backend
            .native_command(
                "panel.settings",
                &json!({"revision":revision,"action":{"type":"row","id":id,"action":action}}),
            )
            .is_ok();
        landed && !backend.native.platform.is_empty()
    };
    // An unrelated change (the same provider rechecked) keeps a stale press.
    std::sync::Arc::make_mut(&mut backend.native.facts)["provider"] = provider(2, "http://a.invalid/v1");
    assert!(press(
        &mut backend,
        &seen,
        "providers.compatible",
        "provider.disconnect"
    ));
    // Provider B replaced A: Disconnect seen on A must not disconnect B.
    let seen = backend.settings_snapshot().unwrap()["revision"].clone();
    std::sync::Arc::make_mut(&mut backend.native.facts)["provider"] = provider(3, "http://b.invalid/v1");
    assert!(!press(
        &mut backend,
        &seen,
        "providers.compatible",
        "provider.disconnect"
    ));
    // Another Powermove account signed in: Sign Out and Delete seen on the
    // first refuse; the same account, rechecked, still signs out.
    let seen = backend.settings_snapshot().unwrap()["revision"].clone();
    std::sync::Arc::make_mut(&mut backend.native.facts)["cloud"] =
        json!({"revision":2,"signedIn":true,"identity":"@other","email":"b@example.com"});
    assert!(!press(
        &mut backend,
        &seen,
        "account.sign-in",
        "account.sign-out"
    ));
    assert!(!press(
        &mut backend,
        &seen,
        "account.delete",
        "account.delete"
    ));
    let seen = backend.settings_snapshot().unwrap()["revision"].clone();
    std::sync::Arc::make_mut(&mut backend.native.facts)["cloud"]["revision"] = json!(3);
    assert!(press(
        &mut backend,
        &seen,
        "account.sign-in",
        "account.sign-out"
    ));
    // A publication no longer remembered never carries a destructive press;
    // a harmless one (Sign In) still lands while offered.
    assert!(!press(
        &mut backend,
        &json!(0),
        "account.sign-in",
        "account.sign-out"
    ));
    std::sync::Arc::make_mut(&mut backend.native.facts)["cloud"] = json!({"revision":4,"signedIn":false});
    assert!(press(
        &mut backend,
        &json!(0),
        "account.sign-in",
        "account.sign-in"
    ));
}
/// Settings › Media's proxy choices show their pop-ups (a choice without a
/// lease drew no control at all) and a change reaches the app's media service.
#[test]
fn media_proxy_choices_have_controls_and_write_through_the_app() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "settings", false).unwrap();
    backend.native.facts = json!({"mediaSettings":{"rows":[
        {"id":"media.create","label":"Create Proxies","detail":"","value":"ask",
         "options":[{"v":"ask","label":"When Asked"},{"v":"import","label":"On Import"}]}],
        "location":"/synthetic","used":null,"folders":[]}}).into();
    let publication = backend.settings_snapshot().unwrap();
    let row = publication["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "media.create")
        .unwrap()
        .clone();
    assert_eq!(row["control"], "choice");
    assert!(row["binding"].as_str().is_some_and(|b| !b.is_empty()));
    backend.native.platform.clear();
    backend
        .native_command(
            "panel.settings",
            &json!({"revision":publication["revision"],
                "action":{"type":"write","id":"media.create","value":"import"}}),
        )
        .unwrap();
    assert_eq!(
        backend.native.platform,
        [(
            "media.settings".to_owned(),
            json!({"write":"media.create","value":"import"})
        )]
    );
}
/// This Mac's settings (Settings › Media, General › Playback) show with no
/// project open (a window on Home or a fresh launch), and a change to them
/// made elsewhere republishes Settings.
#[test]
fn media_and_playback_rows_show_without_a_project_and_follow_their_fact() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "builtin-application".into(),
    };
    // The application realm: Settings with no project (Home, a fresh launch).
    let mut backend = data::Backend::new(actor.handle(), identity, "settings", true).unwrap();
    let fact = |limit: u32| {
        json!({"mediaSettings":{"rows":[
            {"id":"media.renderLimit","label":"Render Files Limit","detail":"","value":limit,
             "options":[{"v":10,"label":"10 GB"},{"v":25,"label":"25 GB"}]},
            {"id":"media.importToTimeline","label":"Add Imported Media to the Timeline","detail":"",
             "value":true,"options":[{"v":true,"label":"On"},{"v":false,"label":"Off"}]},
            {"id":"media.backgroundRender","label":"Background Rendering","detail":"","value":true,
             "options":[{"v":true,"label":"On"},{"v":false,"label":"Off"}],
             "section":"general","group":"Playback","control":"switch"}],
            "location":"/synthetic","used":null,"folders":[]}})
    };
    backend.native.facts = fact(25).into();
    let publication = backend.settings_snapshot().unwrap();
    assert!(publication.get("project").is_none());
    let rows = publication["rows"].as_array().unwrap();
    let row = |id: &str| rows.iter().find(|r| r["id"] == id).cloned().unwrap();
    assert_eq!(row("media.renderLimit")["section"], "media");
    assert_eq!(row("media.used")["detail"], "Calculating storage…");
    let import = row("media.importToTimeline");
    assert_eq!(import["control"], "switch");
    assert_eq!(import["value"], true);
    assert!(
        import["binding"]
            .as_str()
            .is_some_and(|binding| !binding.is_empty())
    );
    let playback = row("media.backgroundRender");
    assert_eq!(
        (
            &playback["section"],
            &playback["group"],
            &playback["control"]
        ),
        (&json!("general"), &json!("Playback"), &json!("switch"))
    );
    let before = backend.settings_snapshot().unwrap()["revision"].clone();
    backend.native.facts = fact(10).into();
    std::sync::Arc::make_mut(&mut backend.native.facts)["mediaSettings"]["used"] =
        json!({"proxies":"1 GB","optimized":"256 MB","renders":"0 bytes"});
    let after = backend.settings_snapshot().unwrap();
    assert_ne!(after["revision"], before);
    let used = after["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "media.used")
        .unwrap();
    assert!(used["value"].is_null());
    assert_eq!(
        used["detail"],
        "Proxies: 1 GB · Optimized Media: 256 MB · Renders: 0 bytes"
    );
}
#[test]
fn storage_rows_show_without_a_project_and_a_new_measurement_republishes() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "builtin-application".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "settings", true).unwrap();
    let fact = |value: &str| {
        json!({"storageSettings":{"rows":[
            {"id":"storage.native.total","section":"storage","group":"Powermove",
             "label":"Space Used","control":"status","value":value},
            {"id":"storage.original.backups","section":"storage","group":"Original App",
             "label":"Backups","control":"action","action":"storage.delete.backups",
             "actionLabel":"Delete…","value":"9.3 GB"}]}})
    };
    backend.native.facts = fact("Calculating…").into();
    let before = backend.settings_snapshot().unwrap();
    let rows = before["rows"].as_array().unwrap();
    assert!(rows.iter().any(|r| r["id"] == "storage.original.backups"));
    backend.native.facts = fact("1.2 GB").into();
    let after = backend.settings_snapshot().unwrap();
    assert_ne!(after["revision"], before["revision"]);
    // A removal is a destructive row action: it reaches the app as itself.
    assert!(super::settings::destructive_for_test(
        "storage.delete.backups"
    ));
}
/// Settings › Workspaces: the cloud's answer shows as it comes, and a press is
/// passed on with what the row was about, never with what the panel says.
#[test]
fn workspace_rows_republish_and_act_on_what_they_showed() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "builtin-application".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "settings", true).unwrap();
    let fact = |person: Value| {
        json!({"workspaces":{"rows":[
            {"id":"workspaces.which","section":"workspaces","group":"Workspace","label":"Workspace",
             "control":"choice","value":"a","options":[{"v":"a","label":"Mine"},{"v":"b","label":"Studio"}]},
            person]}})
    };
    let guest = |of: &str| {
        json!({"id":"workspaces.guest.kit","section":"workspaces","group":"Guests","label":"Kit",
            "control":"action","action":"workspaces.remove-guest","actionLabel":"Remove…","target":[of,"kit"]})
    };
    backend.native.facts = fact(guest("film")).into();
    let before = backend.settings_snapshot().unwrap();
    let rows = before["rows"].as_array().unwrap();
    let which = rows.iter().find(|r| r["id"] == "workspaces.which").unwrap();
    assert!(which["binding"].as_str().is_some_and(|b| !b.is_empty()));
    backend.native.facts = fact(guest("trailer")).into();
    let after = backend.settings_snapshot().unwrap();
    assert_ne!(after["revision"], before["revision"]);
    let mut press = |action: &str| {
        let action = json!({"type":"row","id":"workspaces.guest.kit","action":action,"target":["other","ana"]});
        backend.native_command("panel.settings", &json!({"revision":after["revision"],"action":action}))
            .map(|_| std::mem::take(&mut backend.native.platform))
    };
    let asked = press("workspaces.remove-guest").unwrap();
    assert_eq!(asked.last().unwrap().1["target"], json!(["trailer","kit"]));
    assert!(press("workspaces.delete").is_err());
}
/// The buttons an extension's page has for the open project go on working
/// while something else in Settings changes, for as long as they are about
/// the same.
#[test]
fn an_extensions_rows_for_the_project_outlast_other_changes() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "builtin-application".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "settings", true).unwrap();
    let facts = |of: &str, skimming: bool| {
        json!({"skimming": skimming, "workspaces": {
            "rows": [{"id": "workspaces.extension.add.dusk", "section": "extensions", "extension": "dusk",
                "label": "Your Library", "control": "action", "action": "workspaces.extension.add",
                "actionLabel": "Add…", "target": [of, "dusk"]}],
            "outside": [{"id": "dusk", "name": "Dusk"}]}})
    };
    backend.native.facts = facts("film", false).into();
    let shown = backend.settings_snapshot().unwrap();
    let dusk = shown["extensions"].as_array().unwrap().iter().find(|e| e["id"] == "dusk").unwrap();
    assert_eq!((&dusk["project"][0]["label"], &dusk["project"][0]["target"]), (&json!("Your Library"), &Value::Null));
    let action = json!({"type": "row", "id": "workspaces.extension.add.dusk", "action": "workspaces.extension.add"});
    let press = json!({"revision": shown["revision"], "action": action});
    backend.native.facts = facts("film", true).into();
    backend.native_command("panel.settings", &press).unwrap();
    assert_ne!(backend.native.settings_sequence, shown["revision"].as_u64().unwrap());
    let asked = std::mem::take(&mut backend.native.platform);
    assert_eq!(asked.last().unwrap().1["target"], json!(["film", "dusk"]));
    // Of another project by now.
    backend.native.facts = facts("trailer", true).into();
    assert!(backend.native_command("panel.settings", &press).is_err());
}
/// PM-435: Settings › Extensions turns an extension off and then on again,
/// each time with the revision of the page it was shown on.
#[test]
fn settings_turn_an_extension_off_and_on_again() {
    let actor = actor();
    actor
        .handle()
        .state_transaction(pm_kernel::state::StateTransaction {
            expected_revision: None,
            ops: vec![pm_kernel::state::StateOp::Extension(
                pm_kernel::state::ExtensionEntry {
                    id: "com.example.glow".into(),
                    installed: true,
                    enabled: true,
                    version: "1.0.0".into(),
                    source: pm_model::json::parse(
                        r#"{"hostRecord":{"name":"Glow","trust":"local","health":{"state":"ok"}}}"#,
                    )
                    .unwrap(),
                },
            )],
        })
        .wait()
        .unwrap()
        .unwrap();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend =
        data::Backend::new(actor.handle(), identity, "settings", false).unwrap();
    let enabled = |b: &mut data::Backend| {
        b.settings_snapshot().unwrap()["extensions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == "com.example.glow")
            .unwrap()["enabled"]
            .clone()
    };
    for on in [false, true, false, true] {
        let revision = backend.settings_snapshot().unwrap()["revision"].clone();
        let args = json!({"revision":revision,"action":{"type":"extension.enabled","id":"com.example.glow","enabled":on}});
        let models::NativeCommand::State(tx) =
            backend.native_command("panel.settings", &args).unwrap()
        else {
            panic!("a state transaction")
        };
        actor.handle().state_transaction(tx).wait().unwrap().unwrap();
        assert_eq!(enabled(&mut backend), json!(on), "turned {on}");
    }
    // The page moved on since it was shown (the host unloaded it): the
    // switch still stands, for an extension still listed.
    let stale = backend.settings_snapshot().unwrap()["revision"].as_u64().unwrap() + 7;
    let args = json!({"revision":stale,"action":{"type":"extension.enabled","id":"com.example.glow","enabled":false}});
    assert!(matches!(
        backend.native_command("panel.settings", &args),
        Ok(models::NativeCommand::State(_))
    ));
    let gone = json!({"revision":stale,"action":{"type":"extension.enabled","id":"com.example.none","enabled":false}});
    assert!(backend.native_command("panel.settings", &gone).is_err());
}
#[test]
fn mods_show_in_finder_and_delete_reach_the_app_only_for_what_this_mac_installed() {
    let actor = actor();
    let entry = |id: &str, installed: bool| {
        pm_kernel::state::StateOp::Extension(pm_kernel::state::ExtensionEntry {
            id: id.into(),
            installed,
            enabled: true,
            version: "1.0.0".into(),
            source: pm_model::json::parse(
                r#"{"hostRecord":{"name":"Glow","health":{"state":"ok"}}}"#,
            )
            .unwrap(),
        })
    };
    actor
        .handle()
        .state_transaction(pm_kernel::state::StateTransaction {
            expected_revision: None,
            ops: vec![
                entry("com.example.glow", true),
                entry("builtin.panel", false),
                pm_kernel::state::StateOp::Extension(pm_kernel::state::ExtensionEntry {
                    id: "com.example.gone".into(),
                    installed: true,
                    enabled: true,
                    version: "1.0.0".into(),
                    source: pm_model::json::parse(
                        r#"{"hostRecord":{"name":"Gone","archived":true}}"#,
                    )
                    .unwrap(),
                }),
                pm_kernel::state::StateOp::Extension(pm_kernel::state::ExtensionEntry {
                    id: "com.example.away".into(),
                    installed: true,
                    enabled: true,
                    version: "1.0.0".into(),
                    source: pm_model::json::parse(
                        r#"{"hostRecord":{"name":"Away","about":"Glows","unavailable":true}}"#,
                    )
                    .unwrap(),
                }),
                // A Store install that failed before its window ever ran it.
                pm_kernel::state::StateOp::Extension(pm_kernel::state::ExtensionEntry {
                    id: "com.example.store".into(),
                    installed: true,
                    enabled: true,
                    version: "1.0.0".into(),
                    source: pm_model::json::parse(
                        r#"{"hostRecord":{"health":{"state":"activation-error","error":"JavaScript(\"Host(\\\"Uncaught Error: ctx.fs is not available\\\")\")"}},
                            "storeHostV1":{"active":{"manifest":{"name":"Store Glow","description":"Glows on cue.","contributes":["keybindings","palette"]}}}}"#,
                    )
                    .unwrap(),
                }),
            ],
        })
        .wait()
        .unwrap()
        .unwrap();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "settings", false).unwrap();
    let publication = backend.settings_snapshot().unwrap();
    let listed = |id: &str| {
        publication["extensions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == id)
            .unwrap()
            .clone()
    };
    // Deleted ones stay in the kernel (their values) but leave the list.
    assert!(
        !publication["extensions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == "com.example.gone")
    );
    assert_eq!(listed("com.example.glow")["canArchive"], true);
    assert_eq!(listed("builtin.panel")["canArchive"], false);
    // Its admitted name, friendly kinds and one plain sentence: never the id
    // or the runtime's wrapper.
    let store = listed("com.example.store");
    assert_eq!(store["name"], "Store Glow");
    assert_eq!(store["includes"], json!(["Shortcuts", "Command palette"]));
    assert_eq!(store["attentionError"], "ctx.fs is not available.");
    // Its row shows the Store's picture of it and what its release says it does.
    assert_eq!(store["store"], true);
    assert_eq!(store["about"], "Glows on cue.");
    assert_eq!(listed("com.example.glow")["store"], false);
    // Its folder can't be reached (an unmounted volume): listed, and said so.
    assert_eq!(
        listed("com.example.away")["about"],
        "Unavailable: its folder can't be reached."
    );
    let revision = publication["revision"].clone();
    let mut perform = |action: Value| {
        backend.native.platform.clear();
        let result = backend.native_command(
            "panel.settings",
            &json!({"revision":revision,"action":action}),
        );
        (result.is_ok(), backend.native.platform.clone())
    };
    for (kind, command) in [
        ("extension.finder", "extensionReveal.com.example.glow"),
        ("extension.archive", "extensionArchive.com.example.glow"),
    ] {
        let (ok, platform) = perform(json!({"type":kind,"id":"com.example.glow"}));
        assert!(ok);
        assert_eq!(
            platform,
            [("command".to_owned(), json!({ "name": command }))]
        );
        // A built-in has no folder to show and is never deleted.
        let (_, platform) = perform(json!({"type":kind,"id":"builtin.panel"}));
        assert!(platform.is_empty());
    }
    // History: the page asks the app for the versions; Restore… names one.
    let version = "a".repeat(40);
    for (action, command) in [
        (
            json!({"type":"extension.history","id":"com.example.glow"}),
            "extensionHistory.com.example.glow".to_owned(),
        ),
        (
            json!({"type":"extension.restore","id":"com.example.glow","version":version}),
            format!("extensionRestore.{version}.com.example.glow"),
        ),
    ] {
        let (ok, platform) = perform(action);
        assert!(ok);
        assert_eq!(platform, [("command".to_owned(), json!({ "name": command }))]);
    }
    for bad in ["../x", "a.b", ""] {
        let (ok, platform) =
            perform(json!({"type":"extension.restore","id":"com.example.glow","version":bad}));
        assert!(!ok && platform.is_empty());
    }
    // The versions the app read show on that extension only, in a newer
    // publication (the page keeps only newer ones).
    backend.sync().unwrap();
    let before = backend.native.settings_sequence;
    std::sync::Arc::make_mut(&mut backend.native.facts)["extensionHistory"] = json!({
        "id": "com.example.glow",
        "versions": [{"id": version, "summary": "Edited on this Mac"}],
    });
    backend.sync().unwrap();
    assert!(backend.native.settings_sequence > before);
    let publication = backend.settings_snapshot().unwrap();
    let history = |id: &str| {
        publication["extensions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == id)
            .unwrap()["history"]
            .clone()
    };
    assert_eq!(history("com.example.glow")[0]["summary"], "Edited on this Mac");
    assert_eq!(history("builtin.panel"), Value::Null);
    // A team's extension says whose it is, and can't be deleted: that goes
    // by name, and would take the person's own.
    std::sync::Arc::make_mut(&mut backend.native.facts)["workspaces"] =
        json!({"rows": [], "from": {"com.example.glow": "Studio"}});
    backend.sync().unwrap();
    let publication = backend.settings_snapshot().unwrap();
    let extensions = publication["extensions"].as_array().unwrap();
    let glow = extensions.iter().find(|e| e["id"] == "com.example.glow").unwrap();
    assert_eq!((&glow["source"], &glow["canArchive"]), (&json!("From Studio"), &json!(false)));
    // One the Library hasn't got is listed too, with what the project says.
    std::sync::Arc::make_mut(&mut backend.native.facts)["workspaces"] = json!({
        "rows": [{"id": "workspaces.extension.add.x", "extension": "dusk", "label": "Your Library"}],
        "from": {"com.example.glow": "Studio", "dusk": "Studio"},
        "outside": [{"id": "com.example.glow", "name": "Glow"}, {"id": "dusk", "name": "Dusk", "about": "Tints", "contributes": ["effects"]}]});
    backend.sync().unwrap();
    let publication = backend.settings_snapshot().unwrap();
    let named = |id: &str| publication["extensions"].as_array().unwrap().iter().filter(|e| e["id"] == id).cloned().collect::<Vec<_>>();
    assert_eq!(named("com.example.glow").len(), 1);
    let dusk = named("dusk").remove(0);
    assert_eq!((&dusk["source"], &dusk["type"], &dusk["binding"]), (&json!("From Studio"), &json!("Effects"), &Value::Null));
    assert_eq!((&dusk["name"], &dusk["about"], &dusk["project"][0]["label"]), (&json!("Dusk"), &json!("Tints"), &json!("Your Library")));
    // Which workspace one is in is no reason to keep it; what only a
    // workspace has is listed after them, once.
    std::sync::Arc::make_mut(&mut backend.native.facts)["workspaces"] = json!({
        "rows": [{"id": "workspaces.library.w.home.x.page", "extension": "com.example.glow", "label": "In Studio"}],
        "places": {"com.example.glow": ["Studio"], "dusk": ["Studio"]},
        "away": [{"id": "com.example.glow", "name": "Glow", "author": "Ana"}, {"id": "dusk", "name": "Dusk", "author": "Ana"}]});
    backend.sync().unwrap();
    let publication = backend.settings_snapshot().unwrap();
    let named = |id: &str| publication["extensions"].as_array().unwrap().iter().filter(|e| e["id"] == id).cloned().collect::<Vec<_>>();
    let (glow, dusk) = (named("com.example.glow"), named("dusk"));
    assert_eq!((glow.len(), dusk.len()), (1, 1));
    assert_eq!((&glow[0]["canArchive"], &glow[0]["places"], &glow[0]["away"]), (&json!(true), &json!(["Studio"]), &Value::Null));
    let said = [&dusk[0]["source"], &dusk[0]["author"], &dusk[0]["away"], &dusk[0]["binding"]];
    assert_eq!(said, [&json!("From Studio"), &json!("Ana"), &json!(true), &Value::Null]);
}

/// The Color panel, mounted as the app mounts it: it lists the layer's grade
/// (Color Wheels, and an extension's effect that says `grade: true`) and not
/// its other effects, opens every grading row, and a value set through one of
/// its controls is written to the document as Effect Controls writes it.
#[test]
fn the_color_panel_lists_the_grade_and_writes_through_its_controls() {
    let actor = actor();
    let kernel = actor.handle();
    // An extension's grading effect.
    kernel.state_transaction(pm_kernel::state::StateTransaction {
        expected_revision: None,
        ops: vec![pm_kernel::state::StateOp::Register { registry:"effects".into(), entry: pm_kernel::state::Registration {
            project: None,
            token:"synthetic-look-token".into(), owner:Caller::native().writer,
            id:"synthetic.look".into(), definition: data::model(&json!({"id":"synthetic.look","label":"Synthetic Look","version":1,"grade":true,
                "frag":"void main(){fragColor=texture(u_tex,v_st);}",
                "params":[{"k":"strength","label":"Strength","type":"number","def":0.5,"step":0.01}]})).unwrap(),
        }}],
    }).wait().unwrap().unwrap();
    select_layer(&kernel, "a");
    let mut setup = data::Backend::new(
        kernel.clone(),
        pm_surface::host_api::Identity {
            realm: "color-setup".into(),
            generation: 1,
            project: "synthetic".into(),
        },
        "layer-effects",
        false,
    )
    .unwrap();
    for effect in ["colorWheels", "blur", "synthetic.look", "applyColorLut"] {
        setup.sync().unwrap();
        let request = setup
            .model
            .as_mut()
            .unwrap()
            .add_effect_at(Caller::native(), "a", effect, 0.)
            .unwrap();
        kernel.call("synthetic", request).wait().unwrap().unwrap();
    }
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    panels.update_facts(json!({"time":0,"playing":false,"stage":[640.,360.]}));
    finish(panels.mount("color").unwrap());
    let backend = panels
        .broker
        .entry("color")
        .unwrap()
        .lock()
        .unwrap()
        .backend
        .clone();
    // The panel asks for every row; wait for it to arrive.
    let deadline = Instant::now() + Duration::from_secs(20);
    let projection = loop {
        let p = backend.lock().unwrap().projection().unwrap();
        if p["range"] == json!([0, p["count"]]) && p["count"].as_f64() > Some(20.) {
            break p;
        }
        assert!(
            Instant::now() < deadline,
            "the panel never asked for its rows: {p}"
        );
        thread::sleep(Duration::from_millis(5));
    };
    let headers: Vec<_> = projection["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["kind"] == "effect")
        .map(|r| (r["definition"].clone(), r["grade"].clone()))
        .collect();
    assert_eq!(
        headers,
        [
            (json!("colorWheels"), json!(true)),
            (json!("blur"), json!(false)),
            (json!("synthetic.look"), json!(true)),
            (json!("applyColorLut"), json!(true)),
        ]
    );
    // What the person sees: the grade's controls and not Blur's.
    let publication = panels.take_publications().pop().unwrap();
    let labels: Vec<String> = publication
        .surface
        .nodes()
        .values()
        .filter_map(|n| {
            n.props
                .get("label")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    // Every grade in the order it applies, each under its own name (an
    // extension's included), and the panel's header actions: Add Grade (a
    // menu of Color Wheels, Curve, Color Space Transform, LUT…, CDL…) and
    // CDL (Import, Export).
    for label in [
        "Amount",
        "Input Space",
        "Color Wheels",
        "Lift",
        "Temperature",
        "Add Grade",
        "CDL",
        "Synthetic Look",
        "Strength",
        "Remove Color Wheels",
    ] {
        assert!(
            labels.iter().any(|l| l == label),
            "{label} is not shown: {labels:?}"
        );
    }
    assert!(
        !labels.iter().any(|l| l == "Blurriness"),
        "Blur is not a grade"
    );
    // A value set through the panel's Gain Master control.
    let gain = projection["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == "parameter" && r["parameter"]["key"] == "gainMaster")
        .unwrap()["parameter"]
        .clone();
    finish(
        panels
            .write("color", gain["binding"].as_str().unwrap(), json!(1.4))
            .unwrap(),
    );
    let p = kernel.published("synthetic").unwrap();
    let mut model = pm_panel_inspector::Inspector::new(p, Default::default());
    let id = pm_panel_inspector::PropertyId::from_value(
        &pm_model::json::parse(gain["id"].as_str().unwrap()).unwrap(),
    )
    .unwrap();
    let state = model
        .binding_state(&pm_panel_inspector::Binding::Property(id), 0.)
        .unwrap();
    assert_eq!(state.value.as_f64(), Some(1.4));
}

/// A colour wheel, as a person drags it: the Color panel draws the wheel with
/// one binding over its red, green and blue, and a drag writes all three in
/// one gesture: the grade changes as one Undo step, the luma kept by the
/// wheel's own values (the binding refuses a wrong length or a foreign row).
#[test]
fn a_color_wheel_drag_writes_red_green_and_blue_as_one_undo_step() {
    let actor = actor();
    let kernel = actor.handle();
    select_layer(&kernel, "a");
    let mut setup = data::Backend::new(
        kernel.clone(),
        pm_surface::host_api::Identity {
            realm: "wheel-setup".into(),
            generation: 1,
            project: "synthetic".into(),
        },
        "layer-effects",
        false,
    )
    .unwrap();
    setup.sync().unwrap();
    let request = setup
        .model
        .as_mut()
        .unwrap()
        .add_effect_at(Caller::native(), "a", "colorWheels", 0.)
        .unwrap();
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    panels.update_facts(json!({"time":0,"playing":false,"stage":[640.,360.]}));
    finish(panels.mount("color").unwrap());
    // The Lift wheel the panel draws, and the binding it drags through.
    let deadline = Instant::now() + Duration::from_secs(20);
    let binding = loop {
        let found = panels.take_publications().into_iter().rev().find_map(|p| {
            p.surface.nodes().values().find_map(|n| {
                (n.props.get("data-pm-component") == Some(&json!("color-wheel"))
                    && n.props.get("label") == Some(&json!("Lift colour")))
                .then(|| n.props["binding"].as_str().unwrap().to_owned())
            })
        });
        if let Some(b) = found {
            break b;
        }
        assert!(
            Instant::now() < deadline,
            "the panel never drew the Lift wheel"
        );
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(
        binding.matches('+').count(),
        2,
        "red, green and blue: {binding}"
    );
    let before = kernel.published("synthetic").unwrap().history.entries;
    let ack = |pending: Result<
        pm_kernel::Pending<std::result::Result<pm_kernel::Ack, pm_kernel::KernelFailure>>,
    >| pending.unwrap().wait().unwrap().unwrap();
    let gesture = match ack(panels.scrub_begin("color", Some("Lift"))).reply {
        pm_kernel::Reply::Gesture(id) => id,
        other => panic!("no gesture: {other:?}"),
    };
    for value in [json!([0.05, -0.02, 0.1]), json!([0.1, -0.04, 0.2])] {
        ack(panels.scrub_step("color", &binding, gesture, value));
    }
    // A step of the wrong length is refused; the drag goes on.
    assert!(
        panels
            .scrub_step("color", &binding, gesture, json!([0.3]))
            .is_err()
    );
    ack(panels.scrub_finish("color", gesture, true));
    let p = kernel.published("synthetic").unwrap();
    assert_eq!(p.history.entries, before + 1, "one Undo step");
    // Named for the wheel, as v1's were, not "Change Property".
    assert_eq!(p.history.undo_label.as_deref(), Some("Lift"));
    let backend = panels
        .broker
        .entry("color")
        .unwrap()
        .lock()
        .unwrap()
        .backend
        .clone();
    let projection = backend.lock().unwrap().projection().unwrap();
    let mut model = pm_panel_inspector::Inspector::new(p, Default::default());
    for (key, want) in [("liftRed", 0.1), ("liftGreen", -0.04), ("liftBlue", 0.2)] {
        let id = projection["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["kind"] == "parameter" && r["parameter"]["key"] == key)
            .unwrap()["parameter"]["id"]
            .clone();
        let id = pm_panel_inspector::PropertyId::from_value(
            &pm_model::json::parse(id.as_str().unwrap()).unwrap(),
        )
        .unwrap();
        let state = model
            .binding_state(&pm_panel_inspector::Binding::Property(id), 0.)
            .unwrap();
        assert_eq!(state.value.as_f64(), Some(want), "{key}");
    }
    // A group naming rows of two effects, or out of order, is no binding.
    let rows: Vec<&Value> = projection["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["kind"] == "parameter")
        .collect();
    let pick = |key: &str| {
        rows.iter()
            .find(|r| r["parameter"]["key"] == key)
            .map(|r| r["parameter"].clone())
            .unwrap()
    };
    let (r, g) = (pick("liftRed"), pick("liftGreen"));
    let handle = format!(
        "{}+{}",
        r["binding"].as_str().unwrap(),
        g["binding"].as_str().unwrap()
    );
    let ids = |list: &[&Value]| {
        list.iter()
            .map(|v| v["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert!(data::effect_binding_rows(&projection, &handle, &ids(&[&r, &g])).is_some());
    assert!(data::effect_binding_rows(&projection, &handle, &ids(&[&g, &r])).is_none());
    assert!(data::effect_binding_rows(&projection, &handle, &ids(&[&r, &r])).is_none());
}

/// Two Color Wheels on one layer both grade the picture, so the Color panel
/// shows each with its own controls, switch and Reset (it showed the first
/// and hid the second everywhere).
#[test]
fn every_color_wheels_on_the_layer_has_its_controls_in_the_color_panel() {
    let actor = actor();
    let kernel = actor.handle();
    select_layer(&kernel, "a");
    let mut setup = data::Backend::new(
        kernel.clone(),
        pm_surface::host_api::Identity {
            realm: "color-setup".into(),
            generation: 1,
            project: "synthetic".into(),
        },
        "layer-effects",
        false,
    )
    .unwrap();
    for _ in 0..2 {
        setup.sync().unwrap();
        let request = setup
            .model
            .as_mut()
            .unwrap()
            .add_effect_at(Caller::native(), "a", "colorWheels", 0.)
            .unwrap();
        kernel.call("synthetic", request).wait().unwrap().unwrap();
    }
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    panels.update_facts(json!({"time":0,"playing":false,"stage":[640.,360.]}));
    finish(panels.mount("color").unwrap());
    let backend = panels
        .broker
        .entry("color")
        .unwrap()
        .lock()
        .unwrap()
        .backend
        .clone();
    let deadline = Instant::now() + Duration::from_secs(20);
    let projection = loop {
        let p = backend.lock().unwrap().projection().unwrap();
        if p["range"] == json!([0, p["count"]]) && p["count"].as_f64() > Some(40.) {
            break p;
        }
        assert!(
            Instant::now() < deadline,
            "the panel never asked for its rows: {p}"
        );
        thread::sleep(Duration::from_millis(5));
    };
    let rows = projection["rows"].as_array().unwrap();
    let wheels: Vec<&Value> = rows
        .iter()
        .filter(|r| r["kind"] == "effect" && r["definition"] == "colorWheels")
        .collect();
    assert_eq!(wheels.len(), 2);
    // Wait for the publication that draws every row the panel asked for.
    let ids = |publication: &Publication| -> Vec<String> {
        publication
            .surface
            .nodes()
            .values()
            .filter_map(|n| n.props.get("id").and_then(Value::as_str).map(str::to_owned))
            .collect()
    };
    let mut shown = Vec::new();
    // Each wheel node's props, by id (its master rides on it).
    let mut wheel_props = std::collections::HashMap::new();
    while Instant::now() < deadline {
        if let Some(publication) = panels.take_publications().pop() {
            shown = ids(&publication);
            wheel_props = publication
                .surface
                .nodes()
                .values()
                .filter_map(|n| {
                    let id = n.props.get("id").and_then(Value::as_str)?;
                    let master = n
                        .props
                        .get("metadata")
                        .and_then(|m| m.get("pmKit"))
                        .and_then(|k| k.get("masterBinding"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    id.starts_with("color:wheel:")
                        .then(|| (id.to_owned(), master.to_owned()))
                })
                .collect();
        }
        if shown.iter().any(|id| id.starts_with("color:field:")) {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    for header in &wheels {
        let effect = header["id"].as_str().unwrap();
        assert!(
            shown.contains(&format!("color:reset:{effect}")),
            "Color Wheels {effect} has no Reset: {shown:?}"
        );
        // A wheel's red, green and blue are its drawn wheel (one control
        // over the three), and its master the strip the wheel draws under
        // itself, bound to the master's own parameter; Tone is a field.
        let row = |key: &str| {
            rows.iter()
                .find(|r| {
                    r["kind"] == "parameter"
                        && r["parameter"]["effect"] == effect
                        && r["parameter"]["key"] == key
                })
                .unwrap_or_else(|| panic!("{effect} has no {key} row"))
        };
        let field = |key: &str| format!("color:field:{}", row(key)["id"].as_str().unwrap());
        assert!(
            shown.contains(&field("exposure")),
            "exposure of Color Wheels {effect} is not shown"
        );
        for wheel in ["lift", "gain"] {
            let id = format!("color:wheel:{effect}:{wheel}");
            let carried = wheel_props
                .get(&id)
                .unwrap_or_else(|| panic!("the {wheel} wheel of Color Wheels {effect} is not drawn"));
            let master = format!("{wheel}Master");
            let binding = row(&master)["parameter"]["binding"]
                .as_str()
                .unwrap_or_else(|| panic!("{master} of {effect} has no binding"))
                .to_owned();
            assert_eq!(
                carried, &binding,
                "the {wheel} wheel of Color Wheels {effect} does not carry its master"
            );
            assert!(
                !shown.contains(&field(&master)),
                "{master} of Color Wheels {effect} is still a separate field"
            );
        }
    }
}

/// Add Curve on a chosen channel: the Color panel's add intent carries the
/// new effect's first values, so a Green curve is made on Green in one Undo
/// step; a key the definition does not have, or a value outside its limits,
/// is refused and changes nothing.
#[test]
fn a_curve_is_added_on_its_channel_in_one_undo_step() {
    let actor = actor();
    let kernel = actor.handle();
    select_layer(&kernel, "a");
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    panels.update_facts(json!({"time":0,"playing":false,"stage":[640.,360.]}));
    finish(panels.mount("color").unwrap());
    let backend = panels
        .broker
        .entry("color")
        .unwrap()
        .lock()
        .unwrap()
        .backend
        .clone();
    let send = |intent: Value| {
        let projection = backend.lock().unwrap().projection().unwrap();
        let args = json!({"documentId":projection["documentId"],"revision":projection["revision"],
            "layer":"a","intent":intent});
        let ticket = panels
            .realms
            .lock()
            .unwrap()
            .get("color")
            .unwrap()
            .eval(format!(
                "__pmBuiltin.command('panel.effect-controls',{args})"
            ))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(result) = ticket.try_take() {
                return result;
            }
            assert!(Instant::now() < deadline, "v4 ticket timed out");
            thread::sleep(Duration::from_millis(1));
        }
    };
    let fx = || {
        let p = kernel.published("synthetic").unwrap();
        let model = pm_panel_inspector::Inspector::new(p, Default::default());
        crate::data::wire(&model.layer("a").unwrap())["fx"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while backend.lock().unwrap().projection().unwrap()["target"] != "Layer" {
        assert!(Instant::now() < deadline, "the panel never saw the layer");
        thread::sleep(Duration::from_millis(5));
    }
    let before = kernel.published("synthetic").unwrap().history.entries;
    let result = send(json!({"type":"add","definition":"colorCurves","parameters":{"channel":2}}));
    assert!(result.is_ok(), "{result:?}");
    let deadline = Instant::now() + Duration::from_secs(20);
    while fx().is_empty() {
        assert!(Instant::now() < deadline, "the curve was never added");
        for (_, ticket) in panels.publish() {
            finish(ticket.unwrap());
        }
    }
    let after = kernel.published("synthetic").unwrap();
    assert_eq!(after.history.entries, before + 1, "one Undo step");
    let added = fx();
    assert_eq!(added.len(), 1);
    assert_eq!(added[0]["type"], "colorCurves");
    assert_eq!(added[0]["p"]["channel"]["v"], 2);
    for refused in [
        json!({"channel":1,"nope":3}),
        json!({"channel":9}),
        json!({"channel":{"v":1,"kf":[],"expr":null}}),
    ] {
        let _ = send(json!({"type":"add","definition":"colorCurves","parameters":refused}));
    }
    // A later valid add lands after the refused ones; they changed nothing.
    send(json!({"type":"add","definition":"colorCurves","parameters":{"channel":3}})).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while fx().len() < 2 {
        assert!(
            Instant::now() < deadline,
            "the second curve was never added"
        );
        for (_, ticket) in panels.publish() {
            finish(ticket.unwrap());
        }
    }
    let all = fx();
    assert_eq!(all.len(), 2, "a refused add changes nothing: {all:?}");
    assert_eq!(all[1]["p"]["channel"]["v"], 3);
}

/// Settings offers individual shortcut edits and file actions. Old preset
/// choices must not reach the app, even from a stale publication.
#[test]
fn the_shortcuts_page_publishes_the_apps_page_and_hands_its_actions_to_the_app() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "settings", false).unwrap();
    backend.native.facts = json!({
        "interfaceMods":{"mods":[{"id":"mod.studio","enabled":true,"versions":[{"id":"mod.shelf:spare-1","name":"Today"}]}]},
        "shortcuts":{"changed":false,"stamp":1,
        "rows":[{"id":"rippleTrimIn","menu":"Layer","label":"Ripple Trim In Point to Playhead",
            "keys":["⌥⇧["],"chords":["alt+shift+["],"changed":false,"fixed":false,"recording":false}],
        "conflicts":[]}}).into();
    let publication = backend.settings_snapshot().unwrap();
    assert_eq!(publication["shortcuts"]["rows"][0]["id"], "rippleTrimIn");
    let row = |id: &str| {
        publication["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("no {id} row"))
    };
    assert!(publication["rows"].as_array().unwrap().iter().all(|row| {
        !matches!(row["id"].as_str(), Some("shortcuts.preset" | "theme.preset" | "workspace.preset"))
    }));
    assert_eq!(
        row("shortcuts.resetAll")["disabled"],
        true,
        "nothing to reset"
    );
    let revision = publication["revision"].clone();
    for (action, op) in [
        (
            json!({"type":"row","id":"shortcuts.import","action":"shortcuts.import"}),
            "import",
        ),
        (
            json!({"type":"row","id":"shortcuts.export","action":"shortcuts.export"}),
            "export",
        ),
        (
            json!({"type":"shortcut","op":"record","id":"rippleTrimIn"}),
            "record",
        ),
    ] {
        backend.native.platform.clear();
        backend
            .native_command(
                "panel.settings",
                &json!({"revision":revision,"action":action}),
            )
            .unwrap_or_else(|e| panic!("{action}: {e}"));
        let sent = backend
            .native
            .platform
            .iter()
            .find(|(kind, r)| kind == "command" && r["name"] == "shortcuts")
            .map(|(_, r)| r["args"][0]["op"].clone());
        assert_eq!(sent, Some(json!(op)), "{action}");
    }
    // A click from an older publication still changes a listed command.
    backend.native.platform.clear();
    backend
        .native_command(
            "panel.settings",
            &json!({"revision":0,"action":{"type":"shortcut","op":"record","id":"rippleTrimIn"}}),
        )
        .expect("a stale click on a listed command applies");
    assert!(
        backend
            .native_command(
                "panel.settings",
                &json!({"revision":0,"action":{"type":"shortcut","op":"record","id":"save"}}),
            )
            .is_err(),
        "a command the page does not list is refused"
    );
    backend.native.platform.clear();
    for action in [
        json!({"type":"write","id":"shortcuts.preset","value":"premiere-pro"}),
        json!({"type":"write","id":"theme.preset","value":"after-effects"}),
        json!({"type":"write","id":"workspace.preset","value":"davinci-resolve"}),
        json!({"type":"shortcut","op":"preset","value":"final-cut-pro","id":"rippleTrimIn"}),
        json!({"type":"mod.toggle","id":"mod.preset.blender","enabled":true}),
    ] {
        for seen in [json!(0), revision.clone()] {
            assert!(
                backend.native_command(
                    "panel.settings",
                    &json!({"revision":seen,"action":action}),
                ).is_err(),
                "accepted {action} at {seen}"
            );
        }
    }
    assert!(backend.native.platform.is_empty());
    backend.native_command(
        "panel.settings",
        &json!({"revision":revision,"action":{"type":"mod.toggle","id":"mod.studio","enabled":false}}),
    ).expect("a saved interface can still be turned off");
    assert!(backend.native.platform.iter().any(|(_, command)|
        command["name"] == "modToggle" && command["args"] == json!(["mod.studio", false])
    ));
    // The cards: any listed one or a version of it, from whatever page the
    // person saw, and Powermove's own; nothing else.
    for (action, name, args) in [
        (json!({"type":"mod.use","id":"standard"}), "modUse", json!(["standard", null])),
        (json!({"type":"mod.use","id":"mod.shelf:spare-1","everywhere":false}), "modUse", json!(["mod.shelf:spare-1", false])),
        (json!({"type":"mod.rename","id":"mod.studio"}), "modRename", json!(["mod.studio"])),
        (json!({"type":"mod.delete","id":"mod.studio"}), "modDelete", json!(["mod.studio"])),
    ] {
        backend.native.platform.clear();
        backend.native_command("panel.settings", &json!({"revision":0,"action":action})).unwrap();
        assert!(backend.native.platform.iter().any(|(_, c)| c["name"] == name && c["args"] == args), "{action}");
    }
    for action in [
        json!({"type":"mod.delete","id":"standard"}),
        json!({"type":"mod.use","id":"mod.shelf:project-61"}),
    ] {
        backend.native.platform.clear();
        assert!(backend.native_command("panel.settings", &json!({"revision":0,"action":action})).is_err(), "{action}");
        assert!(backend.native.platform.is_empty());
    }
}

#[test]
fn properties_select_model_nodes_and_keyframe_their_transform() {
    let actor = actor();
    let kernel = actor.handle();
    let run = |request| {
        let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
        assert!(
            !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
            "{:?}",
            ack.reply
        );
    };
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Product.glb");
    let corners = [[-1., -1., 0.], [1., -1., 0.], [1., 1., 0.], [-1., 1., 0.]];
    std::fs::write(
        &file,
        pm_scene3d::import::quads_glb(&[("Aluminium", corners)]),
    )
    .unwrap();
    let native = Caller::native();
    run(Request::new(
        native,
        pm_kernel::Call::Transact {
            label: None,
            expected_revision: None,
            body: pm_kernel::WriteBody::Commands(vec![
                pm_kernel::Scene3dCommand::Apply {
                    comp: None,
                    args: data::model(&json!({"operation":"add_object","id":"model",
                "object":{"source":{"assetId":"a1"},"useSourceMaterials":false}}))
                    .unwrap(),
                    selection: vec![],
                    time: 0.,
                    autokey: false,
                }
                .into(),
            ]),
        },
    ));
    select_layer(&kernel, "model");

    let mut presenter = properties::Properties::default();
    presenter.part_profile = Some(dir.path().into());
    presenter.originals.insert("a1".into(), file);
    let inspector = || {
        pm_panel_inspector::Inspector::new(
            kernel.published("synthetic").unwrap(),
            Default::default(),
        )
    };
    let row = |p: &Value, id: &str| {
        p["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["rows"].as_array().unwrap())
            .find(|r| r["id"] == id)
            .cloned()
            .unwrap()
    };
    let parts = |p: &Value| {
        p["sections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|section| section["id"] == "3d.part")
            .unwrap()
            .clone()
    };
    let send = |presenter: &mut properties::Properties, intent: Value, time: f64| {
        let request = presenter
            .intent(&mut inspector(), native, &intent, time)
            .unwrap()
            .unwrap();
        run(request);
    };
    let select = |value| json!({"type":"set-value","row":"3d.part.select","value":value});
    let p = presenter.snapshot(&mut inspector(), 0., false).unwrap();
    let has_part = |p: &Value| {
        p["sections"].as_array().unwrap().iter().any(|section| section["id"] == "3d.part")
    };
    assert!(!has_part(&p), "the tree of parts is the Outliner's");
    send(&mut presenter, select(json!("0")), 0.);

    let p = presenter.snapshot(&mut inspector(), 0., false).unwrap();
    let section = parts(&p);
    assert_eq!(section["title"], "Part");
    assert_eq!(section["parts"]["layer"], "model");
    let item = section["parts"]["items"][0].clone();
    let name = item["label"].as_str().unwrap();
    assert_eq!(
        item,
        json!({
            "v":"0","label":name,"parent":null,"depth":0,"children":0,"visible":true,"edited":false,
            "alias":item["alias"],"raw":item["raw"],"material":item["material"],"swatch":item["swatch"],"group":"",
        })
    );
    assert_eq!(parts(&p)["parts"]["active"], "0");
    assert_eq!(parts(&p)["parts"]["activeName"], name);
    assert_eq!(parts(&p)["parts"]["editableLabels"], true);
    assert!(presenter.intent(&mut inspector(), native,
        &json!({"type":"set-value","row":"3d.organize.0.label","value":"Display"}), 0.).unwrap().is_none());
    let renamed = presenter.snapshot(&mut inspector(), 0., false).unwrap();
    assert_eq!(parts(&renamed)["parts"]["items"][0]["alias"], "Display");
    assert_eq!(parts(&renamed)["parts"]["items"][0]["label"], name);
    assert_eq!(parts(&p)["parts"]["activeEdited"], false);
    assert_eq!(parts(&p)["rows"].as_array().unwrap().len(), 3);
    let position = row(&p, "3d.part.0.position");
    let rotation = row(&p, "3d.part.0.rotation");
    let scale = row(&p, "3d.part.0.scale");
    for (index, (axis, path)) in [("X", "x"), ("Y", "y"), ("Z", "z")].into_iter().enumerate() {
        let field = &position["control"]["axes"][index];
        assert_eq!(field["axis"], axis);
        assert_eq!(
            field["binding"]["channels"],
            json!([format!("3d.part.0.{path}")])
        );
        assert_eq!(field["step"], 0.01);
        assert_eq!(field["precision"], 2);
        assert_eq!(rotation["control"]["axes"][index]["axis"], axis);
        assert_eq!(rotation["control"]["axes"][index]["unit"], "°");
    }
    assert_eq!(scale["control"]["axes"][0]["value"], 100.);
    assert_eq!(scale["control"]["axes"][0]["unit"], "%");
    assert_eq!(scale["control"]["axes"][0]["min"], 0);
    assert_eq!(scale["control"]["axes"][0]["max"], 10000);
    assert!(row(&p, "3d.part.0.roughness")["control"].is_object());
    // Part Material is never highlighted, even after a viewer focus_part request.
    presenter.focus_part(&json!({"layer":"model","slot":0,"seq":1}));
    let p_focused = presenter.snapshot(&mut inspector(), 0., false).unwrap();
    let part_material_section = p_focused["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "3d.part.0")
        .expect("Part Material section");
    assert_eq!(part_material_section["focused"], false);
    // Every Part Material value row is keyframeable right away before any edit.
    for key in [
        "color",
        "metallic",
        "roughness",
        "clearcoat",
        "transmission",
        "ior",
        "emissionColor",
        "emissionIntensity",
        "iridescence",
    ] {
        assert_eq!(
            row(&p_focused, &format!("3d.part.0.{key}"))["animation"],
            "static",
            "expected 3d.part.0.{key} to be keyframeable"
        );
    }
    // Keyframing an unstored Part Material numeric property works across time.
    let key_roughness = json!({"type":"key","row":"3d.part.0.roughness"});
    send(&mut presenter, key_roughness.clone(), 0.);
    let p_r0 = presenter.snapshot(&mut inspector(), 0., false).unwrap();
    assert_eq!(row(&p_r0, "3d.part.0.roughness")["animation"], "key-at-playhead");
    let r_handle = row(&p_r0, "3d.part.0.roughness")["control"]["axes"][0]["binding"]["handle"]
        .as_str()
        .unwrap()
        .to_owned();
    let r0 = row(&p_r0, "3d.part.0.roughness")["control"]["axes"][0]["value"]
        .as_f64()
        .unwrap();
    let r1_target = if (r0 - 0.8).abs() > 0.2 { 0.8 } else { 0.2 };
    run(presenter
        .write(&mut inspector(), native, &r_handle, data::model(&json!(r1_target)).unwrap(), 1.)
        .unwrap());
    let p_rmid = presenter.snapshot(&mut inspector(), 0.5, false).unwrap();
    assert_eq!(row(&p_rmid, "3d.part.0.roughness")["animation"], "animated");
    let r_mid = row(&p_rmid, "3d.part.0.roughness")["control"]["axes"][0]["value"]
        .as_f64()
        .unwrap();
    assert!(
        (r_mid - (r0 + r1_target) * 0.5).abs() < 1e-3,
        "expected interpolated roughness halfway between {r0} and {r1_target}, got {r_mid}"
    );
    run(Request::new(native, pm_kernel::HistoryCall::Undo));
    run(Request::new(native, pm_kernel::HistoryCall::Undo));
    let _ = presenter.snapshot(&mut inspector(), 0., false).unwrap();

    // Keyframing Part Material Color smoothly interpolates hex values across keyframes.
    let color_before = row(&p, "3d.part.0.color");
    let color_handle = color_before["control"]["binding"]["handle"]
        .as_str()
        .expect("part material color handle")
        .to_owned();
    let write_color = |presenter: &crate::properties::Properties, hex: &str, t: f64| {
        let mut model = inspector();
        let req = presenter
            .write(&mut model, native, &color_handle, pm_model::Value::from(hex), t)
            .expect("write part material color");
        run(req);
    };
    write_color(&presenter, "#ff0000", 0.);
    let p_after_first = presenter.snapshot(&mut inspector(), 0., false).unwrap();
    let color_after_first = row(&p_after_first, "3d.part.0.color");
    assert_eq!(color_after_first["control"]["binding"]["handle"], color_handle);
    assert_eq!(color_after_first["control"]["value"], "#ff0000");
    send(&mut presenter, json!({"type":"key","row":"3d.part.0.color"}), 0.);
    write_color(&presenter, "#0000ff", 1.);
    let p_color_mid = presenter.snapshot(&mut inspector(), 0.5, false).unwrap();
    assert_eq!(row(&p_color_mid, "3d.part.0.color")["animation"], "animated");
    assert_eq!(row(&p_color_mid, "3d.part.0.color")["control"]["value"], "#800080");
    let p_after_second = presenter.snapshot(&mut inspector(), 1., false).unwrap();
    let color_after_second = row(&p_after_second, "3d.part.0.color");
    assert_eq!(color_after_second["control"]["binding"]["handle"], color_handle);
    assert_eq!(color_after_second["control"]["value"], "#0000ff");
    // Restore clean state for the remaining part transform assertions.
    run(Request::new(native, pm_kernel::HistoryCall::Undo));
    run(Request::new(native, pm_kernel::HistoryCall::Undo));
    run(Request::new(native, pm_kernel::HistoryCall::Undo));
    let _ = presenter.snapshot(&mut inspector(), 0., false).unwrap();

    let visibility = |value| json!({"type":"set-value","row":"3d.part.0.visible","value":value});
    send(&mut presenter, visibility(false), 0.);
    let p = presenter.snapshot(&mut inspector(), 0., false).unwrap();
    assert_eq!(parts(&p)["parts"]["items"][0]["visible"], false);
    assert_eq!(parts(&p)["parts"]["items"][0]["edited"], true);
    assert_eq!(parts(&p)["parts"]["activeEdited"], true);
    run(Request::new(native, pm_kernel::HistoryCall::Undo));
    let p = presenter.snapshot(&mut inspector(), 0., false).unwrap();
    assert_eq!(parts(&p)["parts"]["items"][0]["visible"], true);
    assert_eq!(parts(&p)["parts"]["activeEdited"], false);

    // Even a part's first transform key can precede the model's in point.
    run(Request::new(
        native,
        pm_kernel::Call::Transact {
            label: None,
            expected_revision: None,
            body: pm_kernel::WriteBody::Commands(vec![
                pm_kernel::LayerCommand::Set {
                    layer_id: "model".into(),
                    patch: pm_kernel::commands::layers::LayerPatch {
                        from: Some(0.5),
                        ..Default::default()
                    },
                }
                .into(),
            ]),
        },
    ));
    let key = json!({"type":"key","row":"3d.part.0.position"});
    send(&mut presenter, key.clone(), 0.);
    let p = presenter.snapshot(&mut inspector(), 0., false).unwrap();
    assert_eq!(
        row(&p, "3d.part.0.position")["animation"],
        "key-at-playhead"
    );
    assert_eq!(row(&p, "3d.part.0.rotation")["animation"], "static");
    let p = presenter.snapshot(&mut inspector(), 1., false).unwrap();
    let position = row(&p, "3d.part.0.position");
    assert_eq!(position["animation"], "animated");
    let handle = position["control"]["axes"][0]["binding"]["handle"]
        .as_str()
        .unwrap();
    run(presenter
        .write(
            &mut inspector(),
            native,
            handle,
            data::model(&json!(2)).unwrap(),
            1.,
        )
        .unwrap());
    let p = presenter.snapshot(&mut inspector(), 1., false).unwrap();
    assert_eq!(
        row(&p, "3d.part.0.position")["control"]["axes"][0]["value"],
        2.
    );
    assert_eq!(row(&p, "3d.part.0.position")["animation"], "animated");
    send(&mut presenter, key.clone(), 1.);
    let p = presenter.snapshot(&mut inspector(), 1., false).unwrap();
    assert_eq!(
        row(&p, "3d.part.0.position")["animation"],
        "key-at-playhead"
    );
    assert_eq!(
        row(&p, "3d.part.0.position")["control"]["axes"][0]["value"],
        2.
    );
    send(&mut presenter, key, 1.);
    let p = presenter.snapshot(&mut inspector(), 1., false).unwrap();
    assert_eq!(row(&p, "3d.part.0.position")["animation"], "animated");
    run(Request::new(native, pm_kernel::HistoryCall::Undo));
    let p = presenter.snapshot(&mut inspector(), 1., false).unwrap();
    assert_eq!(
        row(&p, "3d.part.0.position")["animation"],
        "key-at-playhead"
    );

    send(&mut presenter, visibility(false), 1.);
    send(&mut presenter, visibility(true), 1.);
    let p = presenter.snapshot(&mut inspector(), 1., false).unwrap();
    assert_eq!(parts(&p)["parts"]["items"][0]["visible"], true);
    send(
        &mut presenter,
        json!({"type":"set-value","row":"3d.part.0.reset","value":null}),
        1.,
    );
    let p = presenter.snapshot(&mut inspector(), 1., false).unwrap();
    assert_eq!(parts(&p)["parts"]["activeEdited"], false);
    assert_eq!(row(&p, "3d.part.0.position")["animation"], "static");
    assert_eq!(
        row(&p, "3d.part.0.position")["control"]["axes"][0]["value"],
        0.
    );
    let record = data::wire(&inspector().layer("model").unwrap());
    assert!(record["d"]["data"]["object"]["parts"].get("0").is_none());
    run(Request::new(native, pm_kernel::HistoryCall::Undo));
    let p = presenter.snapshot(&mut inspector(), 1., false).unwrap();
    assert_eq!(
        row(&p, "3d.part.0.position")["animation"],
        "key-at-playhead"
    );
    send(&mut presenter, select(Value::Null), 1.);
    let p = presenter.snapshot(&mut inspector(), 1., false).unwrap();
    assert!(!has_part(&p));
}

/// The Outliner: a scene's layers under what carries them, a model's parts
/// with it, and each row's selection, eye and name as one request.
#[test]
fn the_outliner_lists_a_3d_scene_and_its_model_parts() {
    let actor = actor();
    let kernel = actor.handle();
    let run = |request| {
        let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
        assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)), "{:?}", ack.reply);
    };
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Phone.glb");
    let corners = [[-1., -1., 0.], [1., -1., 0.], [1., 1., 0.], [-1., 1., 0.]];
    std::fs::write(&file, pm_scene3d::import::quads_glb(&[("Body", corners), ("Glass", corners)])).unwrap();
    let native = Caller::native();
    let mut presenter = properties::Properties::default();
    presenter.part_profile = Some(dir.path().into());
    presenter.originals.insert("a1".into(), file);
    let inspector = || pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(), Default::default());
    let tree = |presenter: &mut properties::Properties| presenter.scene_tree(&mut inspector(), 0.).unwrap();
    let field = |tree: &Value, field: &str| -> Vec<Value> {
        tree["rows"].as_array().unwrap().iter().map(|row| row[field].clone()).collect()
    };
    assert_eq!(tree(&mut presenter), json!({"open":true,"rows":[],"part":null}), "no 3D scene");
    for args in [
        json!({"operation":"add_light","id":"lamp","light":{"type":"area"}}),
        json!({"operation":"add_object","id":"phone","object":{"source":{"assetId":"a1"},"useSourceMaterials":true}}),
    ] {
        run(Request::new(native, pm_kernel::Call::Transact {
            label: None, expected_revision: None,
            body: pm_kernel::WriteBody::Commands(vec![pm_kernel::Scene3dCommand::Apply {
                comp: None, args: data::model(&args).unwrap(), selection: vec![], time: 0., autokey: false,
            }.into()]),
        }));
    }
    let send = |presenter: &properties::Properties, action: Value| {
        run(presenter.scene_intent(&inspector(), native, &action, 0.).unwrap());
    };
    let shown = tree(&mut presenter);
    let ids = field(&shown, "id");
    let at = |id: &str| ids.iter().position(|v| v == id).unwrap();
    assert_eq!(ids.len(), 2, "2D layers aren't the scene's: {shown}");
    assert_eq!((&shown["rows"][at("lamp")]["kind"], &shown["rows"][at("phone")]["kind"]),
        (&json!("light3d"), &json!("model3d")));
    assert_eq!(shown["rows"][at("lamp")]["parts"], json!([]));
    let parts = shown["rows"][at("phone")]["parts"].as_array().unwrap().clone();
    assert_eq!(parts.len(), 3, "the file's own top, then its two objects");

    // A parent carries its rows.
    run(Request::new(native, pm_kernel::Call::Transact {
        label: None, expected_revision: None,
        body: pm_kernel::WriteBody::Commands(vec![pm_kernel::LayerCommand::Set {
            layer_id: "lamp".into(),
            patch: pm_kernel::commands::layers::LayerPatch {
                parent: Some(pm_kernel::commands::layers::ParentChange {
                    parent: Some("phone".into()), time: 0.,
                }),
                ..Default::default()
            },
        }.into()]),
    }));
    let shown = tree(&mut presenter);
    assert_eq!(field(&shown, "id"), ["phone", "lamp"]);
    assert_eq!(field(&shown, "depth"), [0, 1]);
    assert_eq!(field(&shown, "children"), [1, 0]);

    let key = parts[1]["v"].as_str().unwrap();
    send(&presenter, json!({"type":"select","layers":["phone"],"part":key}));
    let shown = tree(&mut presenter);
    assert_eq!(field(&shown, "selected"), [true, false]);
    assert_eq!(shown["part"], json!({"layer":"phone","key":key}));
    send(&presenter, json!({"type":"visible","layer":"phone","part":key,"value":false}));
    let shown = tree(&mut presenter);
    assert_eq!(shown["rows"][0]["parts"][1]["visible"], false);
    assert_eq!(shown["rows"][0]["parts"][0]["visible"], true);
    run(Request::new(native, pm_kernel::HistoryCall::Undo));
    assert_eq!(tree(&mut presenter)["rows"][0]["parts"][1]["visible"], true, "one Undo step");

    send(&presenter, json!({"type":"select","layers":["phone","lamp"]}));
    let shown = tree(&mut presenter);
    assert_eq!((field(&shown, "selected"), &shown["part"]), (vec![json!(true), json!(true)], &Value::Null));
    send(&presenter, json!({"type":"visible","layer":"lamp","value":false}));
    send(&presenter, json!({"type":"rename","layer":"lamp","name":" Key Light "}));
    let shown = tree(&mut presenter);
    assert_eq!((&shown["rows"][1]["visible"], &shown["rows"][1]["label"]), (&json!(false), &json!("Key Light")));
    for wrong in [
        json!({"type":"rename","layer":"lamp","name":" "}),
        json!({"type":"visible","layer":"gone","value":true}),
        json!({"type":"select","layers":["phone","lamp"],"part":key}),
    ] {
        assert!(presenter.scene_intent(&inspector(), native, &wrong, 0.).is_err(), "{wrong}");
    }
}

/// Playing, Properties shows a keyframed value at the playhead: the time the
/// app hands over each display tick (`follow_time`) republishes that panel.
#[test]
fn properties_follow_the_playhead_while_playing() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let project = pm_model::json::parse(r##"{"id":"synthetic","name":"Synthetic Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[{"id":"a","type":"shape","name":"Headline","from":0,"dur":10,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[{"t":0,"v":0},{"t":10,"v":100}]},"position.x":{"v":320,"kf":[]},"position.y":{"v":180,"kf":[]}},"d":{"w":100,"h":100},"fx":[]}]}"##).unwrap();
    let kernel = actor.handle();
    kernel
        .open("synthetic", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    select_layer(&kernel, "a");
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    panels.update_facts(json!({"time":0,"playing":false,"stage":[640.,360.]}));
    finish(panels.mount("inspector").unwrap());
    let opacity = |panels: &Builtins| {
        let publication = panels.take_publications().pop()?;
        publication
            .surface
            .nodes()
            .values()
            .find(|n| n.props.get("id").and_then(Value::as_str) == Some("value:opacity:0"))
            .map(|n| Value::Object(n.props.clone()))
    };
    let first = opacity(&panels).expect("an opacity field");
    assert!(first.to_string().contains("\"value\":0"), "{first}");
    for time in [2.5, 5.] {
        finish(
            panels
                .follow_time("inspector", time, true)
                .unwrap()
                .unwrap(),
        );
        let shown = opacity(&panels).expect("Properties published while playing");
        let wanted = format!("\"value\":{}", time * 10.);
        assert!(shown.to_string().contains(&wanted), "{time}: {shown}");
    }
    assert!(panels.follow_time("not-open", 1., true).is_none());
    assert!(panels.take_errors().is_empty());
}

/// Scrubbing the ruler, expanded Timeline property rows follow the playhead's
/// evaluated value and at-playhead keyframe state via `follow_time`, without
/// waiting for a kernel publication on mouse-up.
#[test]
fn timeline_expanded_properties_follow_the_playhead_during_scrub() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let project = pm_model::json::parse(r##"{"id":"synthetic","name":"Synthetic Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[{"id":"a","type":"shape","name":"Headline","from":0,"dur":10,"on":true,"lock":false,"collapsed":false,"p":{"opacity":{"v":100,"kf":[{"t":0,"v":0},{"t":10,"v":100}]},"position.x":{"v":320,"kf":[]},"position.y":{"v":180,"kf":[]}},"d":{"w":100,"h":100},"fx":[]}]}"##).unwrap();
    let kernel = actor.handle();
    kernel
        .open("synthetic", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    panels.update_facts(json!({"time":0,"playing":false,"stage":[640.,360.]}));
    finish(panels.mount("timeline").unwrap());
    let read_opacity = |panels: &Builtins| -> std::result::Result<(String, String), String> {
        let publication = panels
            .take_publications()
            .into_iter()
            .rfind(|p| p.panel == "timeline")
            .ok_or_else(|| "no timeline publication".to_string())?;
        let row_id = r#"["property","a","opacity"]"#;
        let ids: Vec<String> = publication
            .surface
            .nodes()
            .values()
            .filter_map(|n| n.props.get("id").and_then(Value::as_str).map(str::to_owned))
            .collect();
        let value = publication
            .surface
            .nodes()
            .values()
            .find(|n| {
                n.props.get("id").and_then(Value::as_str)
                    == Some(&format!("timeline:value:{row_id}:opacity"))
            })
            .map(|n| Value::Object(n.props.clone()).to_string())
            .ok_or_else(|| format!("missing value node; ids={ids:?}"))?;
        let diamond = publication
            .surface
            .nodes()
            .values()
            .find(|n| {
                n.props.get("id").and_then(Value::as_str)
                    == Some(&format!("timeline:key:{row_id}"))
            })
            .map(|n| Value::Object(n.props.clone()).to_string())
            .ok_or_else(|| format!("missing diamond node; ids={ids:?}"))?;
        Ok((value, diamond))
    };
    let (v0, d0) = read_opacity(&panels).unwrap();
    assert!(v0.contains("\"value\":0"), "t=0 value: {v0}");
    assert!(d0.contains("Remove Keyframe"), "t=0 diamond: {d0}");

    finish(
        panels
            .follow_time("timeline", 5., false)
            .unwrap()
            .unwrap(),
    );
    let (v5, d5) = read_opacity(&panels).unwrap();
    assert!(v5.contains("\"value\":50"), "t=5 value: {v5}");
    assert!(d5.contains("Add Keyframe"), "t=5 diamond: {d5}");

    finish(
        panels
            .follow_time("timeline", 10., false)
            .unwrap()
            .unwrap(),
    );
    let (v10, d10) = read_opacity(&panels).unwrap();
    assert!(v10.contains("\"value\":100"), "t=10 value: {v10}");
    assert!(d10.contains("Remove Keyframe"), "t=10 diamond: {d10}");
    assert!(panels.take_errors().is_empty());
}

/// Properties' Parent and Track Matte rows carry only what the closed
/// pop-up shows (None and the current layer) and the source the host lists
/// the rest from when the menu opens: no list of every layer is built,
/// copied or sent with each publication.
#[test]
fn parent_and_track_matte_rows_carry_only_the_current_layer() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let mut layers = vec![];
    for i in 0..300 {
        let parent = if i == 1 { r#""a0""# } else { "null" };
        layers.push(format!(
            r##"{{"id":"a{i}","type":"solid","name":"Layer {i}","from":0,"dur":10,"on":true,"parent":{parent},
            "d":{{"w":10,"h":10,"color":"#ffffff"}},"p":{{"opacity":{{"v":100,"kf":[]}}}},"fx":[]}}"##
        ));
    }
    let project = format!(
        r##"{{"id":"synthetic","name":"Synthetic","compId":"c","w":64,"h":36,"fps":30,"dur":10,"bg":"#000000",
        "assets":{{}},"comps":{{}},"layers":[{}]}}"##,
        layers.join(",")
    );
    let kernel = actor.handle();
    kernel
        .open(
            "synthetic",
            OpenSource::Untitled(pm_model::json::parse(&project).unwrap()),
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
                    ids: vec!["a1".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let identity = pm_surface::host_api::Identity {
        realm: "inspector".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "inspector", false).unwrap();
    let snapshot = backend.inspector_snapshot().unwrap();
    let row = |id: &str| {
        snapshot["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["rows"].as_array().unwrap())
            .find(|r| r["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("{id} row"))
    };
    let parent = row("layer.parent");
    assert_eq!(parent["control"]["value"], "a0");
    assert_eq!(
        parent["control"]["options"],
        json!([{"v":null,"label":"None"},{"v":"a0","label":"Layer 0"}])
    );
    assert_eq!(
        parent["control"]["rows"],
        json!({"source":"layer-parents","layer":"a1"})
    );
    let matte = row("layer.matteSource");
    assert_eq!(
        matte["control"]["options"],
        json!([{"v":null,"label":"None"}])
    );
    assert_eq!(
        matte["control"]["rows"],
        json!({"source":"layer-mattes","layer":"a1"})
    );
    // The whole projection stays small with 300 layers.
    assert!(
        snapshot.to_string().len() < 20_000,
        "{}",
        snapshot.to_string().len()
    );
}

/// PM-376: the Export sheet's subscription, published on every document
/// change, plans the export and checks the encoders only while the sheet is
/// open; closed, the project's own facts stay current and the last plan's
/// figures are kept, so an edit or an undo no longer waits for a plan.
#[test]
fn the_export_subscription_plans_only_while_the_sheet_is_open() {
    let actor = actor();
    let kernel = actor.handle();
    let mut sheet = data::Backend::new(
        kernel.clone(),
        pm_surface::host_api::Identity {
            realm: "export-closed".into(),
            generation: 1,
            project: "synthetic".into(),
        },
        "export",
        false,
    )
    .unwrap();
    let closed = sheet.export_publication().unwrap();
    assert_eq!(closed["capabilities"]["mp4"]["reason"], "Checking…");
    assert_eq!(closed["project"]["summary"], "");
    assert!(closed["project"]["id"].is_string());
    sheet
        .native_command("export.plan", &json!({"options": closed["options"]}))
        .unwrap();
    let open = sheet.export_publication().unwrap();
    assert_eq!(open["project"]["summary"], "300 frames · 10 s · 640×360");
    // The encoders are checked on a worker: the plan answers at once and
    // the formats say "Checking…" until the check ends.
    let checked = std::time::Instant::now();
    let open = loop {
        let open = sheet.export_publication().unwrap();
        if open["capabilities"]["mp4"]["reason"] != "Checking…" {
            break open;
        }
        assert!(
            checked.elapsed() < std::time::Duration::from_secs(60),
            "{open}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_ne!(open["capabilities"]["mp4"]["reason"], "Checking…");
    // Another kind checks nothing again: each format's check sets its own.
    let mut still = open["options"].clone();
    still["format"] = json!("png");
    sheet
        .native_command("export.plan", &json!({"options": still}))
        .unwrap();
    assert_ne!(
        sheet.export_publication().unwrap()["capabilities"]["mp4"]["reason"],
        "Checking…"
    );
    sheet.native_command("export.dismiss", &json!({})).unwrap();
    let p = kernel.published("synthetic").unwrap();
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                pm_kernel::Call::Transact {
                    label: Some("Composition Settings".into()),
                    expected_revision: Some(p.revision()),
                    body: pm_kernel::WriteBody::Commands(vec![
                        pm_kernel::CompCommand::Set {
                            patch: Box::new(pm_kernel::commands::comps::CompPatch {
                                width: Some(1280.0),
                                height: Some(720.0),
                                ..Default::default()
                            }),
                        }
                        .into(),
                    ]),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let closed = sheet.export_publication().unwrap();
    assert_eq!(closed["project"]["width"], 1280);
    assert_eq!(closed["project"]["summary"], "300 frames · 10 s · 640×360");
    // Opened again, it plans the project as it is now.
    sheet
        .native_command("export.plan", &json!({"options": closed["options"]}))
        .unwrap();
    assert_eq!(
        sheet.export_publication().unwrap()["project"]["summary"],
        "300 frames · 10 s · 1280×720"
    );
}

/// The Easing panel, as the app mounts it, offers v1's actions on the
/// selected keyframes; a preset, Easy Ease, an interpolation and a custom
/// curve each ease them as one Undo step, and nothing changes with no
/// keyframe selected.
#[test]
fn the_easing_panel_eases_the_selected_keyframes_in_one_undo_step() {
    let actor = actor();
    let kernel = actor.handle();
    let add = |id: &str, time: f64, value: f64| {
        kernel
            .call(
                "synthetic",
                Request::new(
                    Caller::native(),
                    pm_kernel::Call::Transact {
                        label: None,
                        expected_revision: None,
                        body: pm_kernel::WriteBody::Commands(vec![
                            pm_kernel::KeyframeCommand::Add {
                                layer_id: "a".into(),
                                channel: "opacity".into(),
                                time,
                                key_id: id.into(),
                                value: Some(pm_model::Value::from(value)),
                            }
                            .into(),
                        ]),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
    };
    add("k0", 0., 0.);
    add("k1", 1., 100.);
    let key = |id: &str| {
        let p = kernel.published("synthetic").unwrap();
        let index = pm_panel_timeline::TimelineIndex::from_snapshot(&p.snapshot);
        data::wire(&index.key(id).unwrap().2.stored.to_value())
    };
    let mut backend = data::Backend::new(
        kernel.clone(),
        pm_surface::host_api::Identity {
            realm: "easing".into(),
            generation: 1,
            project: "synthetic".into(),
        },
        "easing",
        false,
    )
    .unwrap();
    let state = backend.easing_state().unwrap();
    assert_eq!(state["count"], 0);
    assert_eq!(state["presets"].as_array().unwrap().len(), 27);
    assert!(
        backend
            .native_command("panel.easing", &json!({"type":"preset","preset":"easeOut"}))
            .is_err(),
        "nothing selected: refused"
    );
    kernel
        .call(
            "synthetic",
            Request::new(Caller::native(), SelectionCall::Keys(vec!["k0".into()])),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(backend.easing_state().unwrap()["count"], 1);
    let untouched = key("k1");
    let run = |backend: &mut data::Backend, action: Value| {
        let models::NativeCommand::Kernel(request) =
            backend.native_command("panel.easing", &action).unwrap()
        else {
            panic!("a kernel request")
        };
        let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
        assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)), "{action}");
    };
    let before = key("k0");
    run(&mut backend, json!({"type":"preset","preset":"expoOut"}));
    assert_eq!(kernel.published("synthetic").unwrap().history.undo_label.as_deref(), Some("Ease: Expo Out"));
    assert_eq!(backend.easing_state().unwrap()["interpolation"], "bezier");
    let displayed = backend.easing_state().unwrap();
    for (i, expected) in pm_eval::easing::preset("expoOut").iter().enumerate() {
        assert!((displayed["curve"][i].as_f64().unwrap() - expected).abs() < 1e-9, "one selected key retains both preset handles: {displayed}");
    }
    let eased = key("k0");
    assert_eq!(eased["outInterp"], "bezier", "{eased}");
    assert_ne!(eased["outEase"], before["outEase"]);
    // The curve shapes the segment after the selected key; the next key
    // keeps its time and value.
    assert_eq!(
        (&key("k1")["t"], &key("k1")["v"]),
        (&untouched["t"], &untouched["v"])
    );
    run(&mut backend, json!({"type":"easyEase","side":"both"}));
    let easy = key("k0");
    assert_eq!(easy["outInterp"], "bezier");
    assert_ne!(easy["outEase"], eased["outEase"]);
    run(
        &mut backend,
        json!({"type":"interpolation","interpolation":"hold","side":"both"}),
    );
    assert_eq!(key("k0")["outInterp"], "hold");
    // A curve takes a key off Hold.
    run(
        &mut backend,
        json!({"type":"curve","curve":[0.9, 0., 0.1, 1.]}),
    );
    let custom = key("k0");
    assert_eq!(custom["outInterp"], "bezier");
    assert_ne!(custom["outEase"], eased["outEase"]);
    // Each action is one Undo step: undo the curve, Hold and Easy Ease to
    // reach the preset again.
    for _ in 0..3 {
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
    }
    assert_eq!(key("k0"), eased);
    for bad in [
        json!({"type":"preset","preset":"wobble"}),
        json!({"type":"curve","curve":[0.1, 0.2]}),
        json!({"type":"interpolation","interpolation":"spline"}),
    ] {
        assert!(
            backend.native_command("panel.easing", &bad).is_err(),
            "{bad}"
        );
    }
    // Mounted as the app mounts it: the drawn curve, a thumbnail per preset
    // and the actions, each named for VoiceOver.
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    panels.update_facts(json!({"time":0,"playing":false,"stage":[640.,360.]}));
    finish(panels.mount("easing").unwrap());
    // The controls stand behind the header's button.
    let closed = publication(&panels, |p| has(p, "id", "easing:details"));
    let details = closed
        .surface
        .nodes()
        .values()
        .find(|n| n.props.get("id").and_then(Value::as_str) == Some("easing:details"))
        .unwrap()
        .id;
    finish(
        panels
            .event(
                "easing",
                closed.generation,
                closed.surface.revision(),
                details,
                "click",
                Default::default(),
            )
            .unwrap(),
    );
    let mounted = publication(&panels, |p| has(p, "id", "easing:save-preset"));
    let publication = &mounted;
    let components: Vec<(String, String)> = publication
        .surface
        .nodes()
        .values()
        .filter_map(|n| {
            Some((
                n.props.get("data-pm-component")?.as_str()?.to_owned(),
                n.props.get("label")?.as_str()?.to_owned(),
            ))
        })
        .collect();
    assert!(components.contains(&("ease-curve".into(), "Easing curve".into())));
    let thumbnails = components
        .iter()
        .filter(|(c, _)| c == "ease-thumbnail")
        .count();
    assert_eq!(thumbnails, 38, "a thumbnail per built-in preset");
    let labels: Vec<String> = publication
        .surface
        .nodes()
        .values()
        .filter_map(|n| {
            n.props
                .get("label")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    for label in [
        "Expo Out",
        "Outgoing influence (%)",
        "Incoming influence (%)",
        "Interpolation",
        "Mirror curve",
        "Preset group",
        "More easing tools",
    ] {
        assert!(labels.iter().any(|l| l == label), "{label}: {labels:?}");
    }
    // Saving a named preset opens the editor, then persists through the same
    // service as the Timeline without requiring a prior library import.
    let fire = |publication: &Publication, name: &str, event, detail| {
        let node = publication
            .surface
            .nodes()
            .values()
            .find(|node| node.props.get("id").and_then(Value::as_str) == Some(name))
            .unwrap();
        finish(
            panels
                .event(
                    "easing",
                    publication.generation,
                    publication.surface.revision(),
                    node.id,
                    event,
                    detail,
                )
                .unwrap(),
        );
    };
    fire(publication, "easing:save-preset", "click", Default::default());
    let editor = crate::tests::publication(&panels, |p| has(p, "id", "easing:save-name"));
    fire(
        &editor,
        "easing:save-name",
        "input",
        EventDetail {
            value: Some(json!("Test preset")),
            ..Default::default()
        },
    );
    // The field already shows what was typed, so nothing is published for it.
    fire(&editor, "easing:save", "click", Default::default());
    let stored = data::wire(&kernel.state().settings[crate::timeline_easing::STORAGE]);
    let library = &stored[pm_services::surfaces::easing::STORAGE_KEY];
    assert_eq!(library["groups"][0]["presets"][0]["name"], "Test preset");
    assert_eq!(library["groups"][0]["presets"].as_array().unwrap().len(), 1);
}
#[test]
fn an_edit_the_project_refuses_is_told_and_still_fails() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "refusal".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "timeline", false).unwrap();
    backend
        .start_timeline(json!({"type":"proEdit","operation":"move","ids":["missing"],
            "delta":1,"linked":false}))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let told = loop {
        assert!(backend.poll_timeline().is_none(), "answered before it was told");
        if let Some((operation, input)) = backend.native.platform.pop() {
            assert_eq!(operation, "timeline.effect");
            break input;
        }
        assert!(Instant::now() < deadline, "the kernel must answer");
        thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(told["kind"], "status");
    assert!(!told["message"].as_str().unwrap().is_empty());
    // The status line has it; the control hears that nothing was done.
    backend.native.timeline_effect_pending = 0;
    assert!(backend.poll_timeline().unwrap().is_err());
}
#[test]
fn composition_tab_closing_preserves_the_last_tab() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "tabs".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "timeline", false).unwrap();
    let frame = backend
        .timeline_frame(&json!({"first":0,"visible":20}))
        .unwrap();
    assert_eq!(frame["tabs"].as_array().unwrap().len(), 1);
    assert_eq!(frame["tabs"][0]["showClose"], false);
    backend
        .native_command(
            "panel.timeline",
            &json!({"type":"tab","id":"c","close":true}),
        )
        .unwrap();
    let frame = backend
        .timeline_frame(&json!({"first":0,"visible":20}))
        .unwrap();
    assert_eq!(frame["tabs"].as_array().unwrap().len(), 1);
    assert!(
        backend
            .native_command(
                "panel.timeline",
                &json!({"type":"tabMenu","id":"missing","action":"closeOthers"})
            )
            .is_err()
    );
    backend
        .native_command(
            "panel.timeline",
            &json!({"type":"tabMenu","id":"c","action":"settings"}),
        )
        .unwrap();
    assert!(
        backend
            .native
            .platform
            .iter()
            .any(|(_, action)| action["kind"] == "compositionSettings" && action["id"] == "c")
    );
}
#[test]
fn composition_tab_closing_switches_to_neighbor_and_does_not_reopen_pending_tabs() {
    let actor = actor();
    let kernel = actor.handle();
    let identity = pm_surface::host_api::Identity {
        realm: "tabs".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "timeline", false).unwrap();
    backend
        .timeline_frame(&json!({"first":0,"visible":20}))
        .unwrap();
    let ack = kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                pm_kernel::Call::Transact {
                    label: None,
                    expected_revision: None,
                    body: pm_kernel::WriteBody::Commands(vec![
                        pm_kernel::CompCommand::Create {
                            comp_id: "logo".into(),
                            settings: Default::default(),
                        }
                        .into(),
                        pm_kernel::CompCommand::Open {
                            comp_id: "logo".into(),
                        }
                        .into(),
                    ]),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
    let frame = backend
        .timeline_frame(&json!({"first":0,"visible":20}))
        .unwrap();
    assert_eq!(frame["tabs"].as_array().unwrap().len(), 2);
    let ack = kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                pm_kernel::Call::Transact {
                    label: None,
                    expected_revision: None,
                    body: pm_kernel::WriteBody::Commands(vec![
                        pm_kernel::CompCommand::Create {
                            comp_id: "spinner".into(),
                            settings: Default::default(),
                        }
                        .into(),
                        pm_kernel::CompCommand::Open {
                            comp_id: "spinner".into(),
                        }
                        .into(),
                    ]),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
    backend
        .timeline_frame(&json!({"first":0,"visible":20}))
        .unwrap();
    let document = kernel.published("synthetic").unwrap().snapshot.doc_id;
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                pm_kernel::Call::OpenComposition {
                    comp_id: "logo".into(),
                    document,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let frame = backend
        .timeline_frame(&json!({"first":0,"visible":20}))
        .unwrap();
    assert_eq!(frame["tabs"].as_array().unwrap().len(), 3);
    let menu = backend
        .native_command(
            "panel.timeline.menu",
            &json!({"type":"tabContext","id":"logo"}),
        )
        .unwrap();
    if let crate::models::NativeCommand::Value(menu) = menu {
        let labels: Vec<_> = menu
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row["label"].as_str())
            .collect();
        assert_eq!(
            labels,
            [
                "Composition Settings…",
                "New Composition…",
                "Close",
                "Close Others"
            ]
        );
    }
    backend
        .native_command(
            "panel.timeline",
            &json!({"type":"tab","id":"logo","close":true}),
        )
        .unwrap();
    assert!(
        backend
            .native
            .platform
            .iter()
            .any(|(_, action)| action["kind"] == "openComposition" && action["id"] == "spinner")
    );
    let pending = backend
        .timeline_frame(&json!({"first":0,"visible":20}))
        .unwrap();
    assert_eq!(pending["tabs"].as_array().unwrap().len(), 2);
    assert_eq!(pending["tabs"][1]["id"], "spinner");
    assert_eq!(pending["tabs"][0]["id"], "c");
}

#[test]
fn the_export_sheet_knows_the_work_area_it_would_export() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "export-work".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let kernel = actor.handle();
    let mut export = data::Backend::new(kernel.clone(), identity, "export", false).unwrap();
    let project = export.export_snapshot().unwrap()["project"].clone();
    assert_eq!(project["duration"], json!(10.0), "{project}");
    assert_eq!(project["workArea"], Value::Null, "{project}");
    let seen = kernel.published("synthetic").unwrap().revision();
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                pm_kernel::Call::Transact {
                    label: Some("Set Work Area".into()),
                    expected_revision: Some(seen),
                    body: pm_kernel::WriteBody::Commands(vec![
                        pm_kernel::CompCommand::SetWorkArea {
                            comp: None,
                            start: Some(2.0),
                            end: Some(5.0),
                        }
                        .into(),
                    ]),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let project = export.export_snapshot().unwrap()["project"].clone();
    assert_eq!(project["hasWorkArea"], json!(true), "{project}");
    assert_eq!(project["workArea"], json!([2.0, 5.0]), "{project}");
}

#[test]
fn delete_toast_is_emitted_only_after_project_delete_acknowledgement() {
    use pm_surface::host_api::{HOST_API_VERSION, HostOperation, HostRequest, Identity};
    use pm_surface::host_data::KernelData;
    for input in [pm_panel_media::Input::DeleteAsset("file".into()), pm_panel_media::Input::Invoke(pm_panel_media::MenuCommand::DeleteComposition("C2".into()))] {
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        kernel.open("toast", OpenSource::Untitled(pm_model::json::parse(r#"{"id":"toast","compId":"C1","compName":"Main","w":640,"h":360,"fps":30,"dur":10,"layers":[],"assets":{"file":{"id":"file","name":"Clip.mov","kind":"video"}},"comps":{"C2":{"id":"C2","name":"Second","w":640,"h":360,"fps":30,"dur":10,"layers":[]}}}"#).unwrap())).wait().unwrap().unwrap();
        let identity = Identity { realm: "assets".into(), generation: 1, project: "toast".into() };
        let backend = Arc::new(Mutex::new(data::Backend::new(kernel.clone(), identity.clone(), "assets", false).unwrap()));
        let before = kernel.published("toast").unwrap();
        let catalog = pm_panel_media::Catalog::published(&before).unwrap();
        let args = serde_json::to_value(pm_panel_media::v4::Request { owner: catalog.stamp, action: pm_panel_media::v4::Action::Input(input) }).unwrap();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        data::Data(backend.clone()).enqueue(HostRequest { version: HOST_API_VERSION, realm: identity.realm, generation: 1, project: "toast".into(), request_id: 1, expected_revision: before.revision(), expected_state_revision: None, operation: HostOperation::Command { command: "panel.project".into(), args } }, tx).unwrap();
        assert!(!backend.lock().unwrap().native.typed_platform.iter().any(|action| matches!(action, PlatformAction::Project(r) if matches!(r.effect, pm_panel_media::Effect::Deleted { .. }))));
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            backend.lock().unwrap().tick().unwrap();
            if rx.try_recv().is_ok() { break; }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        let effects = std::mem::take(&mut backend.lock().unwrap().native.typed_platform);
        let deleted: Vec<_> = effects.into_iter().filter_map(|action| match action { PlatformAction::Project(r) if matches!(r.effect, pm_panel_media::Effect::Deleted { .. }) => Some(r), _ => None }).collect();
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].owner.revision, kernel.published("toast").unwrap().revision());
        kernel.call("toast", Request::new(Caller::native(), pm_kernel::HistoryCall::Undo).with_document(deleted[0].owner.document).outside_revision(deleted[0].owner.revision)).wait().unwrap().unwrap();
        let restored = pm_panel_media::Catalog::published(&kernel.published("toast").unwrap()).unwrap();
        assert!(restored.assets.contains_key("file"));
        assert!(restored.compositions.contains_key("C2"));
    }
}

#[test]
fn layer_and_keyframe_deletion_never_emit_delete_toast() {
    let actor = actor();
    let kernel = actor.handle();
    let identity = pm_surface::host_api::Identity { realm: "assets".into(), generation: 1, project: "synthetic".into() };
    let mut backend = data::Backend::new(kernel.clone(), identity, "assets", false).unwrap();
    let apply = |command: pm_kernel::Command| {
        let ack = kernel.call("synthetic", Request::new(Caller::native(), pm_kernel::Call::Transact { label: None, expected_revision: None, body: pm_kernel::WriteBody::Commands(vec![command]) })).wait().unwrap().unwrap();
        assert!(matches!(ack.reply, pm_kernel::Reply::Applied { .. }));
    };
    apply(pm_kernel::KeyframeCommand::Add { layer_id: "a".into(), channel: "opacity".into(), time: 0., key_id: "toast-key".into(), value: Some(pm_model::Value::Number(50.)) }.into());
    for command in [pm_kernel::Command::Keyframe(pm_kernel::KeyframeCommand::Delete { key_ids: vec!["toast-key".into()] }), pm_kernel::Command::Layer(pm_kernel::LayerCommand::Delete { layer_ids: vec!["a".into()] })] {
        let before = kernel.published("synthetic").unwrap().snapshot.document.to_value().unwrap();
        apply(command);
        backend.sync().unwrap();
        backend.tick().unwrap();
        assert!(!backend.native.typed_platform.iter().any(|action| matches!(action, PlatformAction::Project(r) if matches!(r.effect, pm_panel_media::Effect::Deleted { .. }))));
        kernel.call("synthetic", Request::new(Caller::native(), pm_kernel::HistoryCall::Undo)).wait().unwrap().unwrap();
        assert_eq!(kernel.published("synthetic").unwrap().snapshot.document.to_value().unwrap(), before);
    }
}

#[test]
fn newly_added_effect_ack_publishes_controls_without_another_document_change() {
    for panel in ["layer-effects", "inspector"] {
        for definition in ["blur", "synthetic.glow"] {
            let actor = actor();
            let kernel = actor.handle();
            register_synthetic_effect(&kernel);
            select_layer(&kernel, "a");
            let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
            finish(panels.mount(panel).unwrap());
            let backend = panels
                .broker
                .entry(panel)
                .unwrap()
                .lock()
                .unwrap()
                .backend
                .clone();
            let send = |intent: Value| {
                let p = backend.lock().unwrap().projection().unwrap();
                let args = json!({"documentId":p["documentId"],"revision":p["revision"],"layer":"a","intent":intent});
                finish(
                    panels
                        .realms
                        .lock()
                        .unwrap()
                        .get(panel)
                        .unwrap()
                        .eval(format!(
                            "__pmBuiltin.command('panel.effect-controls',{args})"
                        ))
                        .unwrap(),
                )
            };
            // A zero-height viewport can arrive while the stack is empty.
            send(json!({"type":"range","range":[0,0]}));
            let before = kernel.published("synthetic").unwrap().history.entries;
            send(json!({"type":"add","definition":definition}));
            let p = backend.lock().unwrap().projection().unwrap();
            assert_eq!(p["effectCount"], 1);
            assert!(
                p["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["kind"] == "parameter")
            );
            assert_eq!(
                kernel.published("synthetic").unwrap().history.entries,
                before + 1
            );
        }
    }
}

#[test]
fn properties_effects_stack_add_edit_and_multiselection_undo() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let mut project = data::wire(&pm_model::json::parse(r##"{"id":"synthetic","name":"Effects","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[{"id":"a","type":"shape","name":"Shape","from":0,"dur":10,"on":true,"p":{},"d":{"w":100,"h":100},"fx":[]}]}"##).unwrap());
    let mut second = project["layers"][0].clone();
    second["id"] = json!("b");
    project["layers"].as_array_mut().unwrap().push(second);
    kernel
        .open(
            "synthetic",
            OpenSource::Untitled(data::model(&project).unwrap()),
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
                    ids: vec!["a".into(), "b".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("inspector").unwrap());
    let backend = panels
        .broker
        .entry("inspector")
        .unwrap()
        .lock()
        .unwrap()
        .backend
        .clone();
    let send = |intent: Value| {
        let p = backend.lock().unwrap().projection().unwrap();
        let args = json!({"documentId":p["documentId"],"revision":p["revision"],"layer":p["layer"],"intent":intent});
        finish(
            panels
                .realms
                .lock()
                .unwrap()
                .get("inspector")
                .unwrap()
                .eval(format!(
                    "__pmBuiltin.command('panel.effect-controls',{args})"
                ))
                .unwrap(),
        );
    };
    let before = kernel.published("synthetic").unwrap().history.entries;
    send(json!({"type":"add","definition":"blur"}));
    let p = kernel.published("synthetic").unwrap();
    assert_eq!(p.history.entries, before + 1);
    let mut model = pm_panel_inspector::Inspector::new(p, Default::default());
    for id in ["a", "b"] {
        assert_eq!(
            data::wire(&model.layer(id).unwrap())["fx"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    let snapshot = properties::Properties::default()
        .snapshot(&mut model, 0., false)
        .unwrap();
    let sections = snapshot["sections"].as_array().unwrap();
    let effect_index = sections.iter().position(|s| s["id"] == "effects").unwrap();
    assert!(effect_index < sections.iter().position(|s| s["id"] == "masks").unwrap());
    let projection = backend.lock().unwrap().projection().unwrap();
    assert_eq!(projection["effectCount"], 1);
    assert!(
        projection["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["kind"] == "parameter")
    );
    kernel
        .call(
            "synthetic",
            Request::new(Caller::native(), pm_kernel::HistoryCall::Undo),
        )
        .wait()
        .unwrap()
        .unwrap();
    let model = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    );
    for id in ["a", "b"] {
        assert!(
            data::wire(&model.layer(id).unwrap())["fx"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
    kernel
        .call(
            "synthetic",
            Request::new(Caller::native(), pm_kernel::HistoryCall::Redo),
        )
        .wait()
        .unwrap()
        .unwrap();
    for (_, ticket) in panels.publish() {
        finish(ticket.unwrap());
    }
    let projection = backend.lock().unwrap().projection().unwrap();
    let parameter = projection["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == "parameter" && r["parameter"]["control"] == "number")
        .unwrap()["parameter"]
        .clone();
    finish(
        panels
            .write(
                "inspector",
                parameter["binding"].as_str().unwrap(),
                json!(17.),
            )
            .unwrap(),
    );
    let mut model = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    );
    let id = pm_panel_inspector::PropertyId::from_value(
        &pm_model::json::parse(parameter["id"].as_str().unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        model
            .binding_state(&pm_panel_inspector::Binding::Property(id), 0.)
            .unwrap()
            .value
            .as_f64(),
        Some(17.)
    );
}

#[test]
fn export_destination_choice_does_not_start_or_change_the_draft_and_blocks_duplicate_pickers() {
    let actor = actor();
    let identity = pm_surface::host_api::Identity {
        realm: "export-destination".into(), generation: 1, project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(actor.handle(), identity, "export", false).unwrap();
    let before = backend.export_snapshot().unwrap();
    assert!(backend.native_command("export.destination.choose", &json!({"options":{"format":"invalid"}})).is_err());
    backend.native_command("export.destination.choose", &json!({"options":before["options"]})).unwrap();
    assert_eq!(backend.native.export["run"], before["run"]);
    assert_eq!(backend.native.export["options"], before["options"]);
    assert_eq!(backend.native.export["destinationChoosing"], true);
    assert_eq!(backend.native.platform.len(), 1);
    assert_eq!(backend.native.platform[0].0, "export.destination.choose");
    assert_eq!(backend.native.platform[0].1, before["options"]);
    for command in ["export.destination.choose", "export.begin", "export.queue.add"] {
        assert!(backend.native_command(command, &json!({"options":before["options"]})).is_err());
    }
    assert_eq!(backend.native.platform.len(), 1);
}


#[test]
fn properties_show_and_edit_a_layer_transition() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let project = pm_model::json::parse(r##"{"id":"synthetic","name":"T","compId":"root","w":96,"h":54,"fps":30,"dur":10,"assets":{},"comps":{},"layers":[
      {"id":"a","type":"solid","name":"A","from":0,"dur":6,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[]}},"d":{"w":10,"h":10,"color":"#112233"},"fx":[],
       "transitionIn":{"type":"wipe","dur":0.5,"p":{"angle":{"v":45,"kf":[],"expr":null}}},"transitionOut":null}]}"##).unwrap();
    kernel
        .open("synthetic", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec!["a".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let mut presenter = properties::Properties::default();
    presenter.transitions = crate::models::registered_transitions(&kernel.state());
    assert!(presenter.transitions.iter().any(|t| t.id == "crossfade"));
    let snapshot = |presenter: &mut properties::Properties| {
        let mut model = pm_panel_inspector::Inspector::new(
            kernel.published("synthetic").unwrap(),
            Default::default(),
        );
        let publication = presenter.snapshot(&mut model, 0., false).unwrap();
        let sections: Vec<Value> = publication["sections"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["id"].as_str().is_some_and(|id| id.starts_with("transition-")))
            .cloned()
            .collect();
        (sections, model)
    };
    let send = |request| {
        let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
        assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)), "{:?}", ack.reply);
    };
    let (sections, mut model) = snapshot(&mut presenter);
    assert_eq!(sections.len(), 1, "only the In edge has one");
    let section = &sections[0];
    assert_eq!(section["id"], "transition-in");
    assert_eq!(section["title"], "Wipe · In");
    assert_eq!(section["action"], "remove-transition");
    let rows = section["rows"].as_array().unwrap();
    let row = |label: &str| rows.iter().find(|r| r["label"] == label).unwrap_or_else(|| panic!("{label}"));
    assert_eq!(row("Type")["control"]["value"], "wipe");
    assert!(
        row("Type")["control"]["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["v"] == "crossfade")
    );
    let duration = &row("Duration")["control"]["axes"][0];
    assert_eq!(duration["value"], 0.5);
    assert_eq!(duration["unit"], "s");
    assert!(rows.iter().any(|r| r["control"]["axes"][0]["value"] == 45.), "the angle row");
    // Duration: the same wipe, its angle kept.
    let handle = duration["binding"]["handle"].as_str().unwrap().to_owned();
    send(
        presenter
            .write(&mut model, Caller::native(), &handle, 1.25f64.into(), 0.)
            .unwrap(),
    );
    let (sections, mut model) = snapshot(&mut presenter);
    let rows = sections[0]["rows"].as_array().unwrap();
    assert!(rows.iter().any(|r| r["label"] == "Duration" && r["control"]["axes"][0]["value"] == 1.25));
    assert!(rows.iter().any(|r| r["control"]["axes"][0]["value"] == 45.), "kept");
    // Type: a Crossfade, the duration kept.
    let handle = rows.iter().find(|r| r["label"] == "Type").unwrap()["control"]["binding"]["handle"]
        .as_str()
        .unwrap()
        .to_owned();
    let request = presenter
        .write(&mut model, Caller::native(), &handle, "crossfade".into(), 0.)
        .unwrap();
    assert!(matches!(&request.call, pm_kernel::Call::Transact { label: Some(l), .. } if l == "Set Crossfade"));
    send(request);
    let (sections, mut model) = snapshot(&mut presenter);
    let rows = sections[0]["rows"].as_array().unwrap();
    assert!(rows.iter().any(|r| r["label"] == "Type" && r["control"]["value"] == "crossfade"));
    assert!(rows.iter().any(|r| r["label"] == "Duration" && r["control"]["axes"][0]["value"] == 1.25));
    // Remove.
    let request = presenter
        .intent(
            &mut model,
            Caller::native(),
            &serde_json::json!({"type":"section-action","section":"transition-in","action":"remove-transition"}),
            0.,
        )
        .unwrap()
        .unwrap();
    send(request);
    assert!(snapshot(&mut presenter).0.is_empty());
}

#[test]
fn properties_key_intent_reveals_the_row_in_the_next_timeline_projection() {
    let actor = actor();
    let kernel = actor.handle();
    select_layer(&kernel, "a");
    let identity = pm_surface::host_api::Identity {
        realm: "reveal-contract".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "inspector", false).unwrap();
    let before = backend
        .timeline_frame(&json!({"first":0,"visible":20}))
        .unwrap();
    assert!(
        !before["window"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["path"] == "opacity")
    );
    backend.inspector_snapshot().unwrap();
    let models::NativeCommand::Kernel(request) = backend
        .native_command("panel.inspector", &json!({"type":"key","row":"opacity"}))
        .unwrap()
    else {
        panic!("Properties diamond must edit the kernel")
    };
    kernel.call("synthetic", request).wait().unwrap().unwrap();
    let after = backend
        .timeline_frame(&json!({"first":0,"visible":20}))
        .unwrap();
    let row = after["window"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == "opacity")
        .expect("new row");
    assert_eq!(row["animated"], true);
    assert_eq!(row["keyAtPlayhead"], true);
}

#[test]
fn settings_extensions_use_host_health_and_only_reload_an_enabled_error() {
    use pm_kernel::state::{ExtensionEntry, StateOp, StateTransaction};
    let actor = actor();
    let kernel = actor.handle();
    let ops = [
        ("broken", "activation-error", false, true),
        ("away", "ok", true, true),
        ("off", "disabled", false, false),
    ]
    .into_iter()
    .map(|(id, health, unavailable, enabled)| {
        StateOp::Extension(ExtensionEntry {
            id: id.into(),
            installed: true,
            enabled,
            version: "1.0.0".into(),
            source: pm_model::json::parse(&json!({"hostRecord":{
                "name":id, "author":if enabled { "Synthetic Labs" } else { "powermove" }, "health":{"state":health},
                "unavailable":unavailable
            }}).to_string()).unwrap(),
        })
    })
    .collect();
    kernel.state_transaction(StateTransaction { expected_revision: None, ops })
        .wait().unwrap().unwrap();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel, identity, "settings", false).unwrap();
    let snapshot = backend.settings_snapshot().unwrap();
    let extension = |id: &str| snapshot["extensions"].as_array().unwrap().iter()
        .find(|extension| extension["id"] == id).unwrap();
    assert_eq!(extension("broken")["attention"], "error");
    assert_eq!(extension("broken")["author"], "Synthetic Labs");
    // Saved by an earlier version, from what the extension's files say.
    assert!(extension("off")["author"].is_null());
    assert_eq!(extension("away")["attention"], "missing");
    assert!(extension("off")["attention"].is_null());

    let reload = |id| json!({"revision":snapshot["revision"],"action":{"type":"extension.reload","id":id}});
    assert!(backend.native_command("panel.settings", &reload("away")).is_err());
    assert!(backend.native_command("panel.settings", &reload("off")).is_err());
    assert!(backend.native_command("panel.settings", &reload("broken")).is_ok());
    assert!(backend.native.platform.iter().any(|(op, request)| {
        op == "command" && request["name"] == "extensionReload.broken"
    }));
}

fn transform_rows(snapshot: &Value) -> &[Value] {
    snapshot["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|section| section["id"] == "transform")
        .unwrap()["rows"]
        .as_array()
        .unwrap()
}

#[test]
fn properties_expose_editable_3d_transforms_when_enabled_on_a_saved_layer() {
    let actor = actor();
    let kernel = actor.handle();
    select_layer(&kernel, "a");
    let mut model = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    );
    let mut presenter = properties::Properties::default();
    let plane = presenter.snapshot(&mut model, 0., false).unwrap();
    assert!(
        transform_rows(&plane)
            .iter()
            .all(|r| r["id"] != "orientation")
    );
    let request = model
        .set(
            Caller::native(),
            pm_panel_inspector::Binding::Layer {
                layer: "a".into(),
                field: "threeD".into(),
            },
            true.into(),
            0.,
        )
        .unwrap();
    let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
    model.sync(kernel.published("synthetic").unwrap());

    let projection = presenter.snapshot(&mut model, 0., false).unwrap();
    let rows = transform_rows(&projection);
    let row = |id: &str| {
        rows.iter()
            .find(|r| r["id"] == id)
            .unwrap()
    };
    for id in ["position", "scale", "anchor", "rotation3d"] {
        let axes = row(id)["control"]["axes"].as_array().unwrap();
        assert_eq!(
            axes.iter()
                .map(|axis| axis["axis"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["X", "Y", "Z"]
        );
    }
    assert_eq!(row("rotation3d")["label"], "Rotation");
    assert!(
        rows.iter()
            .all(|r| r["id"] != "orientation"),
        "untouched orientation row should be hidden in favor of unified Rotation"
    );
    assert!(rows.iter().all(|r| r["id"] != "perspective"));
}

#[test]
fn properties_3d_perspective_is_editable_only_for_camera_selections() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let project = json!({
        "id":"synthetic", "compId":"c", "w":640, "h":360, "fps":30, "dur":10,
        "assets":{}, "comps":{}, "layers":[
            {"id":"cam","type":"camera","threeD":true,"p":{"opacity":{"v":100,"kf":[]},"perspective":{"v":50,"kf":[]}},"d":{}},
            {"id":"shape","type":"shape","threeD":true,"p":{"opacity":{"v":100,"kf":[]},"perspective":{"v":50,"kf":[]}},"d":{}}
        ]
    });
    kernel
        .open("synthetic", OpenSource::Untitled(data::model(&project).unwrap()))
        .wait()
        .unwrap()
        .unwrap();
    select_layer(&kernel, "cam");
    let mut model = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    );
    let mut presenter = properties::Properties::default();
    let camera = presenter.snapshot(&mut model, 0., false).unwrap();
    let perspective = &transform_rows(&camera)
        .iter()
        .find(|row| row["id"] == "perspective")
        .unwrap()["control"]["axes"][0];
    assert_eq!(perspective["value"], 50.);
    assert_eq!(perspective["unit"], "mm");
    let request = presenter
        .write(
            &mut model,
            Caller::native(),
            perspective["binding"]["handle"].as_str().unwrap(),
            35.into(),
            0.,
        )
        .unwrap();
    let ack = kernel.call("synthetic", request).wait().unwrap().unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
    model.sync(kernel.published("synthetic").unwrap());
    assert_eq!(
        model
            .layer("cam")
            .unwrap()
            .get("p")
            .unwrap()
            .get("perspective")
            .unwrap()
            .get("v")
            .unwrap()
            .as_f64(),
        Some(35.)
    );
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec!["cam".into(), "shape".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    model.sync(kernel.published("synthetic").unwrap());
    let mixed = presenter.snapshot(&mut model, 0., false).unwrap();
    assert_eq!(mixed["target"]["first"]["type"], "camera");
    assert!(transform_rows(&mixed).iter().all(|row| row["id"] != "perspective"));
}

#[test]
fn properties_keyframing_3d_transform_rows_keys_all_three_axes() {
    let actor = actor();
    let kernel = actor.handle();
    select_layer(&kernel, "a");
    let mut model = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    );
    let mut presenter = properties::Properties::default();
    let enable = model
        .set(
            Caller::native(),
            pm_panel_inspector::Binding::Layer {
                layer: "a".into(),
                field: "threeD".into(),
            },
            true.into(),
            0.,
        )
        .unwrap();
    let ack = kernel.call("synthetic", enable).wait().unwrap().unwrap();
    assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
    model.sync(kernel.published("synthetic").unwrap());

    for (row, expected_paths) in [
        ("position", ["position.x", "position.y", "position.z"]),
        ("scale", ["scale.x", "scale.y", "scale.z"]),
        ("anchor", ["anchor.x", "anchor.y", "anchor.z"]),
        ("rotation3d", ["rotation.x", "rotation.y", "rotation"]),
    ] {
        presenter.snapshot(&mut model, 1., false).unwrap();
        let req = presenter
            .intent(
                &mut model,
                Caller::native(),
                &json!({"type":"key","row":row}),
                1.,
            )
            .unwrap()
            .expect("keyframe intent request");
        let ack = kernel.call("synthetic", req).wait().unwrap().unwrap();
        assert!(
            !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
            "keyframing {row} failed: {:?}",
            ack.reply
        );
        model.sync(kernel.published("synthetic").unwrap());
        let layer = model.layer("a").unwrap();
        let p = layer.get("p").unwrap();
        for path in expected_paths {
            let kf = p
                .get(path)
                .unwrap_or_else(|| panic!("missing channel {path} after keyframing {row}"))
                .get("kf")
                .and_then(|v| v.as_array())
                .unwrap();
            assert_eq!(kf.len(), 1, "expected 1 keyframe on {path} for row {row}");
        }
        // Toggling again at the same playhead removes keyframes from all 3 axes.
        presenter.snapshot(&mut model, 1., false).unwrap();
        let req = presenter
            .intent(
                &mut model,
                Caller::native(),
                &json!({"type":"key","row":row}),
                1.,
            )
            .unwrap()
            .expect("remove keyframe intent request");
        let ack = kernel.call("synthetic", req).wait().unwrap().unwrap();
        assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)));
        model.sync(kernel.published("synthetic").unwrap());
        let layer = model.layer("a").unwrap();
        let p = layer.get("p").unwrap();
        for path in expected_paths {
            let kf = p
                .get(path)
                .unwrap()
                .get("kf")
                .and_then(|v| v.as_array())
                .unwrap();
            assert!(
                kf.is_empty(),
                "expected 0 keyframes on {path} after toggling off {row}"
            );
        }
    }
}

/// PM-699: the Export panel's worker holds its entry and backend for a whole
/// host call (a slow `host.poll` tick, or one stalled with `pm_perf::stall`).
/// A check that finished meanwhile is still taken by main within one 120 Hz
/// frame, exactly once, and the sheet's publication runs once the worker is
/// free.
#[test]
fn a_finished_export_check_is_taken_while_the_worker_is_busy() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("export").unwrap());
    panels.take_publications();
    let entry = panels.broker.entry("export").unwrap();
    let backend = entry.lock().unwrap().backend.clone();
    let probe = backend.lock().unwrap().native.export_probe.clone();
    // The sheet's own first check lands and publishes first.
    let deadline = Instant::now() + Duration::from_secs(20);
    while probe.lock().unwrap().done.is_none() {
        assert!(Instant::now() < deadline, "the first check finishes");
        thread::sleep(Duration::from_millis(1));
    }
    if let Some(Ok(first)) = panels.publish_finished_checks() {
        finish(first);
    }
    assert!(panels.publish_finished_checks().is_none(), "nothing new finished");
    panels.take_publications();
    let (held, is_held) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let worker = thread::spawn(move || {
        let _entry = entry.lock().unwrap();
        let _backend = backend.lock().unwrap();
        held.send(()).unwrap();
        let _ = released.recv_timeout(Duration::from_secs(10));
    });
    is_held.recv().unwrap();
    {
        // A check for the asked stamp finishes while the worker is busy.
        let mut probe = probe.lock().unwrap();
        let found = crate::delivery::FORMATS
            .iter()
            .map(|f| (f.to_string(), json!({"available":false,"reason":"Marker check"})))
            .collect::<serde_json::Map<_, _>>();
        probe.done = Some((probe.asked.clone(), Value::Object(found)));
        probe.unpublished = true;
    }
    let at = Instant::now();
    let ticket = panels.publish_finished_checks();
    let took = at.elapsed();
    let again = panels.publish_finished_checks();
    release.send(()).unwrap();
    worker.join().unwrap();
    assert!(
        took < Duration::from_micros(8_333),
        "main waited {took:?} on the busy Export worker"
    );
    assert!(again.is_none(), "one finished check publishes once");
    assert!(!probe.lock().unwrap().unpublished, "the completion is taken");
    // The sheet's publication runs on its worker once it is free.
    finish(ticket.expect("the finished check publishes").unwrap());
    panels.close();
    actor.shutdown();
}

/// PM-699: starting a Properties gain drag never waits on the inspector's
/// worker. While it holds the panel (a host call, a slow tick) the start
/// answers at once without a request, and the drag scrubs the ordinary way.
#[test]
fn a_gain_drag_starts_without_waiting_on_a_busy_inspector() {
    let actor = KernelActor::spawn(KernelConfig::default());
    let project = pm_model::json::parse(r##"{"id":"synthetic","name":"Gain","compId":"c","w":640,"h":360,"fps":30,"dur":8,"bg":"#000000","assets":{},"comps":{},"layers":[{"id":"audio","name":"Music","type":"audio","from":0,"dur":8,"on":true,"d":{"gain":1,"fadeIn":0,"fadeOut":0},"p":{},"fx":[]}]}"##).unwrap();
    let kernel = actor.handle();
    kernel
        .open("synthetic", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                SelectionCall::Layers {
                    ids: vec!["audio".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("inspector").unwrap());
    let publication = panels.take_publications().pop().unwrap();
    let entry = panels.broker.entry("inspector").unwrap();
    let backend = entry.lock().unwrap().backend.clone();
    let handle = publication
        .surface
        .nodes()
        .values()
        .filter_map(|n| n.props.get("binding").and_then(Value::as_str))
        .find(|h| backend.lock().unwrap().native.properties.is_gain_handle(h))
        .expect("the audio layer's gain row")
        .to_owned();
    assert!(
        panels
            .try_gain_scrub_request("inspector", &handle, 0.5)
            .is_some(),
        "a free inspector resolves the gain lease"
    );
    let (held, is_held) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let worker = thread::spawn(move || {
        let _entry = entry.lock().unwrap();
        let _backend = backend.lock().unwrap();
        held.send(()).unwrap();
        let _ = released.recv_timeout(Duration::from_secs(10));
    });
    is_held.recv().unwrap();
    let at = Instant::now();
    let busy = panels.try_gain_scrub_request("inspector", &handle, 0.5);
    let took = at.elapsed();
    release.send(()).unwrap();
    worker.join().unwrap();
    assert!(
        took < Duration::from_micros(8_333),
        "the drag start waited {took:?} on the busy inspector"
    );
    assert!(
        busy.is_none(),
        "a busy inspector sends the drag the ordinary way"
    );
    panels.close();
    actor.shutdown();
}

#[test]
fn composition_background_lives_in_properties_and_not_project_settings() {
    let actor = actor();
    let kernel = actor.handle();
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("inspector").unwrap());
    let proj = {
        let backend = panels
            .broker
            .entry("inspector")
            .unwrap()
            .lock()
            .unwrap()
            .backend
            .clone();
        let mut guard = backend.lock().unwrap();
        let b = &mut *guard;
        b.native
            .properties
            .snapshot(b.model.as_mut().unwrap(), 0., false)
            .unwrap()
    };
    let comp_rows = proj["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "composition")
        .expect("composition section when nothing is selected")["rows"]
        .as_array()
        .unwrap();
    let bg_row = comp_rows
        .iter()
        .find(|r| r["id"] == "bg")
        .expect("Background row in Properties Composition section");
    assert_eq!(bg_row["label"], "Background");
    let binding = bg_row["control"]["binding"]["handle"].as_str().unwrap();
    finish(panels.write("inspector", binding, json!("#1E2535")).unwrap());
    let published = kernel.published("synthetic").unwrap();
    let root = published.snapshot.root().unwrap();
    let comp = pm_kernel::model::comp_node(root, published.snapshot.open_comp().as_deref()).unwrap();
    assert_eq!(
        comp.get("bg").and_then(|n| match n.kind() {
            pm_model::NodeKind::String(s) => s.as_str(),
            _ => None,
        }),
        Some("#1E2535")
    );
    finish(panels.mount("settings").unwrap());
    let settings_proj = panels
        .broker
        .entry("settings")
        .unwrap()
        .lock()
        .unwrap()
        .backend
        .clone()
        .lock()
        .unwrap()
        .settings_snapshot()
        .unwrap();
    let has_bg = settings_proj["rows"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["id"] == "project.background");
    assert!(
        !has_bg,
        "Background should be moved out of Project Settings into Properties"
    );
    panels.close();
    actor.shutdown();
}

/// A composition without a background renders black: its row says so.
#[test]
fn a_composition_without_a_background_shows_black_in_properties() {
    let actor = KernelActor::spawn(KernelConfig::default());
    actor
        .handle()
        .open(
            "synthetic",
            OpenSource::Untitled(
                pm_model::json::parse(
                    r#"{"id":"synthetic","name":"Plain","compId":"c","w":640,"h":360,"fps":30,"dur":10,"assets":{},"comps":{},"layers":[]}"#,
                )
                .unwrap(),
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let mut model = pm_panel_inspector::Inspector::new(
        actor.handle().published("synthetic").unwrap(),
        Default::default(),
    );
    let publication = properties::Properties::default().snapshot(&mut model, 0., false).unwrap();
    let rows = publication["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "composition")
        .unwrap()["rows"]
        .clone();
    let row = rows.as_array().unwrap().iter().find(|r| r["id"] == "bg").expect("Background row");
    assert_eq!(row["control"]["value"], "#000000", "{row}");
    actor.shutdown();
}

#[test]
fn linking_a_studio_cube_keeps_the_default_2d_null_unchanged() {
    let actor = actor();
    let kernel = actor.handle();
    let published = kernel.published("synthetic").unwrap();
    let (_, cmds, cube_id) =
        pm_panel_studio3d::view::add_layer(&published, 0., "box", "cube-3d").unwrap();
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                pm_kernel::EditCall::Apply {
                    body: pm_kernel::WriteBody::Commands(cmds),
                    base_revision: None,
                    label: Some("Add Cube".into()),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let add_null = pm_kernel::commands::layers::AddLayer {
        id: "rig-null".into(),
        layer_type: "null".into(),
        comp: None,
        name: Some("Rig Null".into()),
        from: Some(0.),
        duration: Some(5.),
        content: pm_model::Map::new(),
        properties: pm_model::Map::new(),
        color: None,
        index: None,
        parent: None,
        blend: None,
        motion_blur: None,
        visible: None,
        shy: None,
        collapsed: None,
        track: None,
        time: 0.,
    };
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                pm_kernel::EditCall::Apply {
                    body: pm_kernel::WriteBody::Commands(vec![
                        pm_kernel::LayerCommand::Add(Box::new(add_null)).into(),
                    ]),
                    base_revision: None,
                    label: Some("Add Null".into()),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let before = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    )
    .layer("rig-null")
    .unwrap();
    kernel
        .call(
            "synthetic",
            Request::new(
                Caller::native(),
                pm_kernel::EditCall::Apply {
                    body: pm_kernel::WriteBody::Commands(vec![
                        pm_kernel::LayerCommand::Set {
                            layer_id: cube_id.clone(),
                            patch: pm_kernel::commands::layers::LayerPatch {
                                parent: Some(pm_kernel::commands::layers::ParentChange {
                                    parent: Some("rig-null".into()),
                                    time: 0.,
                                }),
                                time: 0.,
                                ..Default::default()
                            },
                        }
                        .into(),
                    ]),
                    base_revision: None,
                    label: Some("Parent".into()),
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    select_layer(&kernel, "rig-null");
    let mut model = pm_panel_inspector::Inspector::new(
        kernel.published("synthetic").unwrap(),
        Default::default(),
    );
    let mut presenter = properties::Properties::default();
    let proj = presenter.snapshot(&mut model, 0., false).unwrap();
    assert_eq!(model.layer("rig-null").unwrap(), before);
    assert_eq!(
        model
            .layer(&cube_id)
            .unwrap()
            .get("parent")
            .and_then(pm_model::Value::as_str),
        Some("rig-null")
    );
    assert_eq!(proj["target"]["first"]["typeLabel"], "Null");
    actor.shutdown();
}

#[test]
fn semantic_activate_retargets_after_node_id_republish() {
    let actor = actor();
    let kernel = actor.handle();
    let mut panels = Builtins::new(kernel.clone(), "synthetic", || {}).unwrap();
    finish(panels.mount("inspector").unwrap());
    let publication = panels.take_publications().pop().unwrap();
    let entry_arc = panels.broker.entry("inspector").unwrap();
    let mut entry = entry_arc.lock().unwrap();
    // Pick any existing node that carries a semantic props["id"] and invoke
    // `event_source` with a stale numeric target id + stale revision.
    let (live_id, semantic_id) = entry
        .surface
        .nodes()
        .iter()
        .find_map(|(&id, node)| {
            node.props
                .get("id")
                .and_then(Value::as_str)
                .map(|sid| (id, sid.to_owned()))
        })
        .expect("inspector surface has semantic nodes");
    let stale_target = live_id + 10_000;
    let stale_revision = publication.surface.revision().saturating_sub(1);
    let source = Builtins::event_source(
        &mut entry,
        publication.generation,
        stale_revision,
        stale_target,
        "click",
        EventDetail::default(),
        Some(semantic_id.clone()),
    )
    .expect("semantic id should retarget to the live node after republish");
    assert!(
        source.contains(&format!("\"target\":{live_id}")),
        "expected retargeted node id {live_id} in {source}"
    );
    drop(entry);
    actor.shutdown();
}

#[test]
fn v4_surface_catalog_excludes_settings_and_accepts_safe_panel_slots() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = graph_of("export function activate() {}");
    let generation = finish(
        panels
            .mount_extension("surface-catalog", &graph, None)
            .unwrap(),
    )
    .generation;
    let call = |op, input: Value| {
        panels.broker.call(
            &generation,
            op,
            &input,
            HostBudget {
                cancellation: Cancellation::default(),
                deadline: Instant::now() + Duration::from_secs(5),
                max_response_bytes: 128 * 1024,
            },
        )
    };
    let surfaces = call("ui.surfaces", Value::Null).unwrap();
    assert_eq!(
        surfaces["toolbarTargets"],
        json!([
            "title",
            "tools",
            "add",
            "tasks",
            "sync",
            "agent",
            "export",
            "panelLibrary"
        ])
    );
    assert_eq!(
        surfaces["toolbarZones"],
        json!(["leading", "center", "after-add", "trailing"])
    );
    assert_eq!(
        surfaces["statusBarTargets"],
        json!(["state", "offline", "dimensions", "workspace"])
    );
    assert_eq!(
        surfaces["statusBarSides"],
        json!(["left", "center", "right"])
    );
    assert_eq!(
        surfaces["contextMenus"],
        json!([
            "panel:context",
            "layer:context",
            "timeline:context",
            "viewer:context",
            "assets:context",
            "inspector:context",
            "effects:context",
            "home:context",
            "toolbar:context",
            "statusBar:context"
        ])
    );
    assert_eq!(surfaces["excluded"], json!(["settings"]));
    let listed_slots = surfaces["slots"].as_array().unwrap();
    assert_eq!(listed_slots.len(), 48);
    for slot in BUILTIN_SLOTS {
        assert!(is_valid_slot(slot), "{slot}");
        assert!(listed_slots.contains(&json!(slot)), "{slot}");
    }
    for suffix in ["top", "bottom"] {
        assert!(listed_slots.contains(&json!(format!("panel:<panelId>.{suffix}"))));
        assert!(is_valid_slot(&format!(
            "panel:third-party.viewer_2.{suffix}"
        )));
    }
    for slot in [
        "panel:.top",
        "panel:../viewer.top",
        "panel:viewer .top",
        "panel:a:b.bottom",
        "panel:viewer.middle",
        "unknown.top",
    ] {
        assert!(!is_valid_slot(slot), "{slot}");
    }
    let replaceable = surfaces["replaceablePanels"].as_array().unwrap();
    assert_eq!(replaceable.len() + 1, BUILTIN_PANELS.len());
    assert!(replaceable.contains(&json!("viewer")));
    assert!(
        !replaceable
            .iter()
            .any(|id| is_protected_surface(id.as_str().unwrap()))
    );

    for id in [
        "settings",
        "SeTtInGs",
        "settings.extensions",
        "settings:main",
        "panel:settings",
        "panel:SETTINGS.main",
    ] {
        assert!(is_protected_surface(id), "{id}");
        assert!(matches!(
            panels.replace(id, "fork", &graph),
            Err(Error::Invalid("Settings cannot be replaced by extensions"))
        ));
        for (op, input) in [
            (
                "toolbar.modify.set",
                json!([{"target": id, "hidden": true}]),
            ),
            (
                "panelHeader.set",
                json!([{"panelId": id, "id": "try", "key": "try"}]),
            ),
            (
                "panelHeader.modify.set",
                json!([{"panelId": id, "hidden": true}]),
            ),
            ("slot.validate", json!({"slot": format!("{id}.top")})),
            ("slot.commit", json!({"slot": format!("panel:{id}.bottom")})),
        ] {
            assert!(call(op, input).is_err(), "{op} accepted {id}");
        }
    }
    assert!(is_protected_surface("panel:settings2"));
    assert!(!is_protected_surface("settings-helper"));
    assert!(
        panels
            .gather_menus("panel:context", &json!({"panelId": "Settings"}))
            .is_empty()
    );
    assert!(panels.toolbar_mods_since(0).is_none());
    assert!(panels.panel_headers_since(0).is_none());
    assert!(panels.panel_header_mods_since(0).is_none());
    panels.close();
    actor.shutdown();
}

#[test]
fn v4_chrome_registries_scope_sets_and_cleanup_to_the_owner_generation() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = graph_of("export function activate() {}");
    let mount = |owner| finish(panels.mount_extension(owner, &graph, None).unwrap()).generation;
    let first = mount("chrome-a");
    let second = mount("chrome-b");
    let call = |generation, op, input: &Value| {
        panels.broker.call(
            generation,
            op,
            input,
            HostBudget {
                cancellation: Cancellation::default(),
                deadline: Instant::now() + Duration::from_secs(5),
                max_response_bytes: 128 * 1024,
            },
        )
    };
    type Since = fn(&Builtins, u64) -> Option<(u64, Vec<Value>)>;
    let cases: [(&str, Since, &str, Value, Value); 5] = [
        (
            "toolbar.modify.set",
            Builtins::toolbar_mods_since,
            "panel",
            json!({"target": "tools", "hidden": true, "label": "Tools", "icon": "star", "tooltip": "Edit", "badge": "3", "order": -4}),
            json!({"target": "missing"}),
        ),
        (
            "toolbar.addMenu.set",
            Builtins::toolbar_add_items_since,
            "panel",
            json!({"id": "new", "label": "New", "icon": "plus", "section": "Items", "tooltip": "Add"}),
            json!({"label": "Missing id"}),
        ),
        (
            "statusBar.set",
            Builtins::status_bar_items_since,
            "panel",
            json!({"id": "status", "side": "right", "order": 5, "text": "Ready", "tone": "accent", "icon": "checkmark", "tooltip": "Done", "clickable": true}),
            json!({"id": "bad", "side": "bottom", "text": "Invalid"}),
        ),
        (
            "statusBar.modify.set",
            Builtins::status_bar_mods_since,
            "panel",
            json!({"target": "dimensions", "hidden": false, "text": "HD"}),
            json!({"target": "dimensions", "hidden": "no"}),
        ),
        (
            "panelHeader.modify.set",
            Builtins::panel_header_mods_since,
            "owner",
            json!({"panelId": "viewer", "title": "Preview", "icon": "eye", "badge": "4", "hidden": false}),
            json!({"panelId": ""}),
        ),
    ];
    let mut revisions = Vec::new();
    for (op, since, key, valid, invalid) in &cases {
        assert!(since(&panels, 0).is_none());
        call(&first, op, &json!([valid])).unwrap();
        let (rev, items) = since(&panels, 0).unwrap();
        let mut expected = valid.clone();
        expected[*key] = json!("chrome-a");
        assert_eq!(items, vec![expected]);
        assert!(since(&panels, rev).is_none());
        assert!(call(&first, op, &json!([valid, invalid])).is_err(), "{op}");
        assert!(
            since(&panels, rev).is_none(),
            "invalid {op} changed revision"
        );
        call(&second, op, &json!([valid])).unwrap();
        let (rev, items) = since(&panels, rev).unwrap();
        assert_eq!(items.len(), 2);
        revisions.push(rev);
    }
    panels.unmount_extension("chrome-a");
    let remounted = mount("chrome-a");
    assert_ne!(first.number, remounted.number);
    for ((op, since, key, valid, _), rev) in cases.iter().zip(&mut revisions) {
        let (now, items) = since(&panels, *rev).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0][*key], "chrome-b");
        assert!(matches!(
            call(&first, op, &json!([valid])),
            Err(Error::StaleGeneration)
        ));
        call(&remounted, op, &json!([valid])).unwrap();
        *rev = since(&panels, now).unwrap().0;
    }

    panels.broker.revoke_generation(&first);
    for ((_, since, _, _, _), rev) in cases.iter().zip(&revisions) {
        assert!(
            since(&panels, *rev).is_none(),
            "stale revocation changed live state"
        );
    }
    panels.broker.revoke_generation(&remounted);
    for ((op, since, key, valid, _), rev) in cases.iter().zip(&mut revisions) {
        assert!(matches!(
            call(&remounted, op, &json!([valid])),
            Err(Error::StaleGeneration)
        ));
        let (now, items) = since(&panels, *rev).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0][*key], "chrome-b");
        *rev = now;
    }

    let remaining = panels.realm_of("chrome-b").unwrap();
    panels.close();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !remaining.is_disposed() {
        assert!(Instant::now() < deadline, "realm did not shut down");
        thread::sleep(Duration::from_millis(1));
    }
    for ((_, since, _, _, _), rev) in cases.iter().zip(&revisions) {
        let (now, items) = since(&panels, *rev).unwrap();
        assert!(items.is_empty());
        assert!(since(&panels, now).is_none());
    }
    actor.shutdown();
}

#[test]
fn v4_chrome_sdk_routes_actions_and_disposes_registrations() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = graph_of(
        r#"
        export function activate({ api, toolbar, statusBar, panelHeader, menuBar, tools, ui, slots, menus, commands, workspace }) {
            const expectRejection = (action) => {
                try { action(); } catch (error) {
                    if (String(error).includes('Settings')) return;
                    throw error;
                }
                throw Error('Settings contribution should fail');
            };
            expectRejection(() => toolbar.modify('settings', {hidden: true}));
            expectRejection(() => panelHeader.contribute('settings', {id: 'settings', onClick() {}}));
            expectRejection(() => panelHeader.modify('settings', {hidden: true}));
            expectRejection(() => slots.contribute('panel:settings.bottom', () => null));
            if (ui.surfaces().excluded.join() !== 'settings') throw Error('Bad discovery');
            for (const name of ['statusBar', 'ui', 'toolbar.modify', 'panelHeader.modify', 'workspace.setLayout']) {
                if (!api.has(name)) throw Error('Missing capability ' + name);
            }

            const clicks = [];
            const note = (name) => () => clicks.push(name);
            const disposers = [
                toolbar.contribute({id: 'legacy', label: 'Legacy', onClick: note('legacy')}),
                toolbar.contribute({
                    id: 'dropdown', label: 'Actions', zone: 'leading', order: -2, variant: 'subtle',
                    disabled: false, menu: [{label: 'More', submenu: [
                        {id: 'leaf', label: 'Run', icon: 'bolt', key: 'Cmd+R', checked: true, run: note('menu')},
                        {label: 'Disabled', disabled: true, run: note('disabled')},
                    ]}],
                }),
                toolbar.modify('title', {label: 'Title'}),
                toolbar.contributeAddItem({id: 'custom-add', label: 'Custom', onClick: note('add')}),
                statusBar.contribute({id: 'ready', side: 'right', text: 'Ready', onClick: note('status')}),
                statusBar.modify('offline', {hidden: true}),
                panelHeader.contribute('*', {id: 'help', label: 'Help', onClick: note('header')}),
                panelHeader.modify('viewer', {title: 'Preview'}),
                menuBar.contribute('Custom', [{label: 'Action', run: note('menuBar')}]),
                tools.register({id: 'brush', title: 'Brush', showInToolbar: true}),
                slots.contribute('panel:viewer.top', () => jsx('text', {children: 'Generic slot'})),
                menus.contribute('statusBar:context', () => [{label: 'Status actions'}]),
            ];
            slots.contribute('panel:viewer.bottom', () => jsx('text', {children: 'Remove on unload'}));
            commands.register({id: 'dispose', title: 'Dispose'}, () => {
                if (clicks.join() !== 'legacy,menu,add,status,header,menuBar')
                    throw Error('Unexpected clicks: ' + clicks.join());
                disposers.forEach((dispose) => dispose());
            });
            commands.register({id: 'layout', title: 'Layout'}, () => workspace.setLayout({openPanels: ['viewer']}));
        }
    "#,
    );
    finish(panels.mount_extension("chrome-sdk", &graph, None).unwrap());
    let (toolbar_rev, toolbar) = panels.toolbar_items_since(0).unwrap();
    assert_eq!(toolbar[0]["zone"], "after-add");
    assert_eq!(toolbar[0]["order"], 0);
    assert_eq!(toolbar[1]["zone"], "leading");
    assert_eq!(toolbar[1]["order"], -2);
    assert_eq!(toolbar[1]["variant"], "subtle");
    assert_eq!(toolbar[1]["disabled"], false);
    let nested = &toolbar[1]["menu"][0]["submenu"];
    let leaf = &nested[0];
    assert_eq!(leaf["icon"], "bolt");
    assert_eq!(leaf["key"], "Cmd+R");
    assert!(leaf.get("run").is_none());
    assert!(nested[1]["actionKey"].is_null());
    let (status_rev, status) = panels.status_bar_items_since(0).unwrap();
    assert_eq!(status[0]["clickable"], true);
    assert_eq!(panels.tools_since(0).unwrap().1[0]["showInToolbar"], true);
    assert_eq!(panels.panel_headers_since(0).unwrap().1[0]["panelId"], "*");

    finish(panels.run_toolbar("chrome-sdk", "legacy").unwrap());
    finish(
        panels
            .run_toolbar_menu("chrome-sdk", leaf["actionKey"].as_str().unwrap())
            .unwrap(),
    );
    finish(
        panels
            .run_toolbar_add_item("chrome-sdk", "custom-add")
            .unwrap(),
    );
    finish(panels.run_status_bar("chrome-sdk", "ready").unwrap());
    finish(panels.run_panel_header("chrome-sdk", "*:help").unwrap());
    finish(panels.run_menu_bar("chrome-sdk", "mb1").unwrap());
    let (_, menu) = panels
        .gather_menus("statusBar:context", &json!({}))
        .pop()
        .unwrap();
    assert!(finish(menu.unwrap()).value.contains("Status actions"));

    let layout = panels.run_command("chrome-sdk", "layout", &[]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let request = loop {
        if let Some(request) = panels.take_platform_requests().pop() {
            break request;
        }
        assert!(Instant::now() < deadline, "no workspace layout request");
        thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(request.operation, "ext.workspace.runCommand");
    assert_eq!(
        request.input,
        json!({"name": "workspaceSetLayout", "args": [{"openPanels": ["viewer"]}]})
    );
    panels.platform_reply(request.id, Ok(Value::Null));
    finish(layout);

    // Both slots have already reached the renderer before it gets the clears.
    let mut published = std::collections::BTreeSet::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while published.len() < 2 {
        assert!(
            Instant::now() < deadline,
            "missing slot publications: {published:?}"
        );
        published.extend(
            panels
                .take_publications()
                .into_iter()
                .map(|p| p.panel)
                .filter(|id| id.starts_with("chrome-sdk@slot:")),
        );
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        published,
        [
            "chrome-sdk@slot:panel:viewer.bottom".into(),
            "chrome-sdk@slot:panel:viewer.top".into()
        ]
        .into()
    );
    finish(panels.run_command("chrome-sdk", "dispose", &[]).unwrap());
    assert!(
        panels
            .toolbar_items_since(toolbar_rev)
            .unwrap()
            .1
            .is_empty()
    );
    assert!(
        panels
            .status_bar_items_since(status_rev)
            .unwrap()
            .1
            .is_empty()
    );
    assert!(panels.toolbar_mods_since(0).unwrap().1.is_empty());
    assert!(panels.toolbar_add_items_since(0).unwrap().1.is_empty());
    assert!(panels.status_bar_mods_since(0).unwrap().1.is_empty());
    assert!(panels.panel_header_mods_since(0).unwrap().1.is_empty());
    assert_eq!(
        panels.take_cleared_slots(),
        ["chrome-sdk@slot:panel:viewer.top"]
    );
    panels.unmount_extension("chrome-sdk");
    assert_eq!(
        panels.take_cleared_slots(),
        ["chrome-sdk@slot:panel:viewer.bottom"]
    );
    panels.close();
    actor.shutdown();
}

#[test]
fn v4_chrome_failed_activation_removes_partially_published_ui() {
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = graph_of(
        r#"
        export async function activate({ toolbar, statusBar, panelHeader }) {
            toolbar.modify('title', { hidden: true });
            toolbar.contributeAddItem({ id: 'add', label: 'Add', onClick() {} });
            statusBar.contribute({ id: 'label', side: 'left', text: 'Loading' });
            statusBar.modify('state', { hidden: true });
            panelHeader.modify('viewer', { title: 'Preview' });
            await Promise.resolve();
            throw Error('activation stopped');
        }
    "#,
    );
    let ticket = panels
        .mount_extension("failed-chrome", &graph, None)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let failure = loop {
        if let Some(result) = ticket.try_take() {
            break result.unwrap_err();
        }
        assert!(Instant::now() < deadline, "activation did not finish");
        thread::sleep(Duration::from_millis(1));
    };
    assert!(failure.to_string().contains("activation stopped"));
    for since in [
        Builtins::toolbar_mods_since,
        Builtins::toolbar_add_items_since,
        Builtins::status_bar_items_since,
        Builtins::status_bar_mods_since,
        Builtins::panel_header_mods_since,
    ] {
        assert_eq!(since(&panels, 0), Some((2, vec![])));
    }
    panels.close();
    actor.shutdown();
}

#[test]
fn main_thread_drain_helpers_never_block_on_busy_panel_locks() {
    let wait = |ticket: Ticket<Evaluation>| -> pm_runtime_v8::Result<Evaluation> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(result) = ticket.try_take() {
                return result;
            }
            assert!(Instant::now() < deadline, "panel ticket timed out");
            thread::sleep(Duration::from_millis(1));
        }
    };
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let settings_eval = wait(panels.mount("settings").unwrap()).unwrap();
    let agent_eval = wait(panels.mount("agent").unwrap()).unwrap();
    let settings_gen = settings_eval.generation.number;
    assert!(panels.is_panel_generation("settings", settings_gen));
    assert!(!panels.is_panel_generation("settings", settings_gen + 1));
    assert!(panels.is_panel_generation("agent", agent_eval.generation.number));

    let rev_before = panels.native_effects_revision();
    let graph = graph_of(
        r#"
        export async function mount(env) {
            env.effects.register({
                id: 'nonblocking.fx',
                label: 'Nonblocking FX',
                group: 'Test',
                params: [{ k: 'amount', label: 'Amount', min: 0, max: 1, def: 0.5 }],
                frag: 'o = src(v_uv) * u_amount;',
            });
            const root = env.root();
            await root.render(null);
            return { root, dispose: () => root.dispose() };
        }
    "#,
    );
    let _ext_eval = wait(panels.mount_extension("nonblocking-ext", &graph, None).unwrap()).unwrap();
    let rev_after_register = panels.native_effects_revision();
    assert!(
        rev_after_register > rev_before,
        "registering a v4 effect must bump native_effects_revision"
    );

    // Hold Entry + Backend locks for settings, agent, and the extension on this
    // thread. Any call that tries to lock Entry or Backend would deadlock here.
    let agent_entry = panels.broker.entry("agent").unwrap();
    let settings_entry = panels.broker.entry("settings").unwrap();
    let ext_entry = panels.broker.entry("nonblocking-ext").unwrap();
    let agent_guard = agent_entry.lock().unwrap();
    let agent_backend_guard = agent_guard.backend.lock().unwrap();
    let settings_guard = settings_entry.lock().unwrap();
    let settings_backend_guard = settings_guard.backend.lock().unwrap();
    let ext_guard = ext_entry.lock().unwrap();
    let ext_backend_guard = ext_guard.backend.lock().unwrap();

    // `is_panel_generation` and `extension_effects` must complete immediately
    // without touching any panel's Entry or Backend mutex.
    assert!(panels.is_panel_generation("settings", settings_gen));
    let effects = panels.extension_effects();
    assert!(
        effects
            .iter()
            .any(|(owner, def)| owner == "nonblocking-ext" && def.id.as_str() == "nonblocking.fx"),
        "expected nonblocking.fx in {effects:?}"
    );

    drop(ext_backend_guard);
    drop(ext_guard);
    drop(settings_backend_guard);
    drop(settings_guard);
    drop(agent_backend_guard);
    drop(agent_guard);

    panels.unmount_extension("nonblocking-ext");
    assert!(
        panels.native_effects_revision() > rev_after_register,
        "unmounting an extension must bump native_effects_revision"
    );
    assert!(panels.extension_effects().is_empty());
    panels.close();

    // Application-mode `carry_agent` must never block when the Agent panel's
    // Entry, Backend, or AgentState mutex is held by a busy worker.
    let mut app_panels = Builtins::application(actor.handle(), || {}, None).unwrap();
    let _ = wait(app_panels.mount("agent").unwrap()).unwrap();
    let app_agent_entry = app_panels.broker.entry("agent").unwrap();
    let app_agent_guard = app_agent_entry.lock().unwrap();
    let app_agent_backend_guard = app_agent_guard.backend.lock().unwrap();
    let app_agent_state = app_agent_backend_guard.native.agent.clone().unwrap();
    let app_agent_state_guard = app_agent_state.lock().unwrap();

    // Must not deadlock even with Entry, Backend, and AgentState all locked.
    let carried = app_panels.carry_agent();
    assert!(
        carried.is_some(),
        "busy application agent state should carry without blocking"
    );

    drop(app_agent_state_guard);
    drop(app_agent_backend_guard);
    drop(app_agent_guard);
    drop(carried);
    app_panels.close();
    actor.shutdown();
}

#[test]
fn toolbar_source_declares_native_defaults_and_a_replacement_can_reorder_remove_add() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("toolbar").unwrap());
    let (rev, list) = panels.toolbar_declaration_since(u64::MAX).unwrap();
    let defaults = list[0]["items"].as_array().unwrap();
    assert_eq!(defaults.iter().map(|i| i["kind"].as_str().unwrap()).collect::<Vec<_>>(),
        ["builtin:title", "flexibleSpace", "builtin:tools", "builtin:add", "flexibleSpace", "builtin:tasks", "space", "builtin:sync", "space", "builtin:agent", "builtin:export", "space", "builtin:panelLibrary", "builtin:settings"]);
    let graph = graph_of(r#"
        export async function mount(env) {
            env.native("toolbar.declare", [
                { id: "title", kind: "builtin:title" },
                { id: "export", kind: "builtin:export" },
                { id: "tools", kind: "builtin:tools" },
                { id: "snap", kind: "button", label: "Snapping", icon: "magnet", command: "timeline.toggleSnapping", args: [] }
            ]);
            const root = env.root();
            return { root, dispose: () => root.dispose() };
        }
    "#);
    finish(panels.replace("toolbar", "toolbar-fork", &graph).unwrap());
    let (rev, list) = panels.toolbar_declaration_since(rev).unwrap();
    let items = &list[0]["items"];
    assert_eq!(items[1]["id"], "export");
    assert_eq!(items[3]["command"], "timeline.toggleSnapping");
    assert_eq!(items.as_array().unwrap().len(), 4);
    assert!(panels.take_errors().is_empty());
    finish(panels.restore("toolbar").unwrap());
    assert_ne!(panels.toolbar_declaration_since(rev).unwrap().1[0]["items"], *items);
    panels.close();
    actor.shutdown();
}

#[test]
fn toolbar_source_invalid_or_crashing_fork_clears_owned_declaration() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("toolbar").unwrap());
    let bad = graph_of(r#"export function activate(ctx) {
        ctx.toolbar.declare([{kind:"button",id:"x",label:"X",command:"timeline.toggleSnapping"}]);
        ctx.toolbar.declare([{kind:"invalid",id:"bad"}]);
    }"#);
    let result = toolbar_source_wait_error(panels.replace("toolbar", "toolbar-fork", &bad).unwrap());
    assert!(result.contains("toolbar"), "{result}");
    assert!(panels.toolbar_declaration_since(u64::MAX).unwrap().1.is_empty());
    assert!(!panels.take_errors().is_empty());
    let crash = graph_of(r#"export function activate(ctx) {
        ctx.toolbar.declare([{kind:"button",id:"x",label:"X",command:"timeline.toggleSnapping"}]);
        throw new Error("crashing toolbar");
    }"#);
    let result = toolbar_source_wait_error(panels.replace("toolbar", "toolbar-fork", &crash).unwrap());
    assert!(result.contains("crashing toolbar"), "{result}");
    assert!(panels.toolbar_declaration_since(u64::MAX).unwrap().1.is_empty());
    panels.close();
    actor.shutdown();
}

fn toolbar_source_wait_error(ticket: Ticket<Evaluation>) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(result) = ticket.try_take() {
            return result.err().expect("invalid toolbar accepted").to_string();
        }
        assert!(Instant::now() < deadline, "toolbar fork activation timed out");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn panel_header_regions_are_keyed_and_generation_scoped() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let one = json!({"key":"one","kind":"docked","tabs":[{"id":"assets","title":"Project"},{"id":"fxbrowser","title":"Effects"}]});
    let two = json!({"key":"two","kind":"floating","tabs":[{"id":"color","title":"Color"}]});
    let protected = json!({"key":"protected","tabs":[{"id":"settings","title":"Settings"}]});
    panels.update_panel_header_regions(vec![one.clone(), two.clone(), protected]);
    let generation = finish(panels.mount("panel-header").unwrap()).generation.number;
    let plans = panels.panel_header_plans(generation);
    assert_eq!(plans.len(), 2, "{plans:?}, {:?}", panels.take_errors());
    assert_eq!(plans["one"].1, [("assets".into(), "Project".into()), ("fxbrowser".into(), "Effects".into())]);
    assert_eq!(plans["two"].1, [("color".into(), "Color".into())]);
    // Removing a region invalidates it immediately, before JS catches up.
    panels.update_panel_header_regions(vec![two.clone()]);
    assert!(!panels.panel_header_plans(generation).contains_key("one"));
    panels.update_panel_header_regions(vec![one, two]);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if panels.panel_header_plans(generation).len() == 2 { break; }
        assert!(Instant::now() < deadline, "recreated region never published: {:?}", panels.take_errors());
        thread::sleep(Duration::from_millis(5));
    }
    finish(panels.realm_of("panel-header").unwrap()
        .eval(r#"runtime.engine("report", "synthetic header failure")"#).unwrap());
    assert!(panels.panel_header_plans(generation).is_empty());
    let restored = finish(panels.restore("panel-header").unwrap()).generation.number;
    assert_ne!(generation, restored);
    assert!(panels.panel_header_plans(generation).is_empty());
    assert_eq!(panels.panel_header_plans(restored).len(), 2);
    panels.retire("panel-header");
    assert!(panels.panel_header_plans(restored).is_empty());
}

#[test]
fn part_organizer_setting_round_trips_without_touching_the_agent_model() {
    let actor = actor();
    let kernel = actor.handle();
    let identity = pm_surface::host_api::Identity {
        realm: "settings".into(),
        generation: 1,
        project: "synthetic".into(),
    };
    let mut backend = data::Backend::new(kernel.clone(), identity, "settings", false).unwrap();
    let row = |p: &Value| p["rows"].as_array().unwrap().iter()
        .find(|r| r["id"] == "modelPartOrganizer").unwrap().clone();
    let before = backend.settings_snapshot().unwrap();
    assert_eq!(row(&before)["value"], "auto");
    assert!(row(&before)["binding"].is_string());
    let options = row(&before)["options"].clone();
    assert!(options.as_array().unwrap().iter().any(|v|
        v["v"] == "aero-sol" && v["label"] == "GPT Sol · Aero"
    ));
    let write = |value: &str| json!({"revision":before["revision"],"action":{
        "type":"write","id":"modelPartOrganizer","value":value
    }});
    assert!(backend.settings_action(&write("arbitrary")).is_err());
    let models::NativeCommand::State(tx) = backend.settings_action(&write("aero-sol")).unwrap()
        else { panic!("Expected profile setting") };
    kernel.state_transaction(tx).wait().unwrap().unwrap();
    assert_eq!(row(&backend.settings_snapshot().unwrap())["value"], "aero-sol");
}
/// Opening a project never spends an organizing request on the models it
/// already has, linked files the document only names included.
#[test]
fn models_a_project_opens_with_are_not_new_imports() {
    let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
    let document = json!({"id":"linked","name":"Linked","compId":"c","w":640,"h":360,"fps":30,"dur":10,
        "bg":"#000000","comps":{},"layers":[],
        "assets":{"model":{"id":"model","kind":"model","name":"phone.glb","sourcePath":"/models/phone.glb"}}});
    let document = pm_model::json::parse(&document.to_string()).unwrap();
    actor.handle().open("linked", pm_kernel::OpenSource::Untitled(document)).wait().unwrap().unwrap();
    let panels = Builtins::new(actor.handle(), "linked", || {}).unwrap();
    assert!(panels.known_assets.shared().contains("model"));
    panels.close();
    actor.shutdown();
}
/// The same source draws the same surface tree whether it runs here or in a
/// confined helper: only where the JavaScript runs differs.
#[test]
fn a_confined_store_extension_commits_the_same_surface_tree_as_a_local_one() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    panels.confine_store(|_| Some(Arc::new(|_: &str| Ok(())) as StoreAdmission));
    let graph = |confined: bool| {
        json!({
            "confined": confined,
            "sources": {
                "powermove:bundle": "export * from './index.tsx';",
                "index.tsx": "import { jsx } from 'powermove/jsx-runtime';
                    import { Section } from 'powermove/ui';
                    export function view() {
                        return jsx(Section, { title: 'Tally', children: [
                            jsx('text', { id: 'tally:count', children: 'Tallied 0' }),
                            jsx('button', { id: 'tally:add', role: 'button', label: 'Tally',
                                onClick: () => {}, children: 'Tally' }),
                            jsx('div', { style: { display: 'flex', gap: 8, padding: 12 },
                                children: jsx('text', { children: 'Clicked 0 times' }) }),
                        ] });
                    }"
            },
            "edges": {
                "powermove:bundle": {"./index.tsx":"index.tsx"},
                "index.tsx": {
                    "powermove/jsx-runtime":"runtime:powermove/jsx-runtime",
                    "powermove/ui":"runtime:powermove/ui"
                }
            }
        })
    };
    let drawn = |panels: &mut Builtins, confined: bool| {
        finish(
            panels
                .mount_extension("tally", &graph(confined), None)
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        let publication = loop {
            if let Some(found) = panels
                .take_publications()
                .into_iter()
                .rev()
                .find(|p| p.panel == "tally" && !p.surface.nodes().is_empty())
            {
                break found;
            }
            assert!(Instant::now() < deadline, "{:?}", panels.take_errors());
            thread::sleep(Duration::from_millis(5));
        };
        panels.unmount_extension("tally");
        publication.surface.nodes().clone()
    };
    let local = drawn(&mut panels, false);
    let confined = drawn(&mut panels, true);
    assert!(
        local
            .values()
            .any(|n| n.props.get("control") == Some(&json!("section")))
    );
    assert_eq!(local, confined);
    panels.close();
    actor.shutdown();
}

/// A Store v4 extension: its module graph runs in the confined helper and its
/// surface is drawn from the same publications as any panel's.
#[test]
fn a_confined_store_extension_draws_natively_and_calls_only_what_it_was_granted() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let graph = json!({
        "confined": true,
        "sources": {
            "powermove:bundle": "export * from './index.tsx';",
            "index.tsx": "import { jsx } from 'powermove/jsx-runtime';
                import { useState } from 'powermove/hooks';
                let ctx;
                export function activate(c) {
                    ctx = c;
                    c.commands.register({ id: 'reset', title: 'Reset Tally' }, () => {});
                }
                export function view() {
                    const [count, setCount] = useState(0);
                    const [note, setNote] = useState('');
                    const home = () => ctx.fs.homeDir().then(setNote, e => setNote(String(e.message ?? e)));
                    return jsx('div', { children: [
                        jsx('text', { children: 'Tallied ' + count }),
                        jsx('button', { id: 'tally', onClick: () => setCount(count + 1), children: 'Tally' }),
                        jsx('button', { id: 'home', onClick: home, children: 'Home' }),
                        jsx('text', { children: note }),
                    ] });
                }"
        },
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {
                "powermove/jsx-runtime":"runtime:powermove/jsx-runtime",
                "powermove/hooks":"runtime:powermove/hooks"
            }
        }
    });
    // Without grants a Store graph does not mount.
    assert!(panels.mount_extension("tally", &graph, None).is_err());
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let heard = asked.clone();
    panels.confine_store(move |id| {
        let heard = heard.clone();
        (id == "tally").then(|| -> StoreAdmission {
            Arc::new(move |member: &str| {
                heard.lock().unwrap().push(member.into());
                match member.strip_prefix("platform.enqueue/ext.") {
                    Some(name) if name.starts_with("fs.") => {
                        Err(Error::Host(format!("{name} needs full access")))
                    }
                    _ => Ok(()),
                }
            })
        })
    });
    finish(panels.mount_extension("tally", &graph, None).unwrap());
    let text = |publication: &Publication| -> Vec<String> {
        let surface = &publication.surface;
        surface.nodes().values().map(|node| node.text.clone()).collect()
    };
    let until = |panels: &mut Builtins, wanted: &str| -> Publication {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(found) = panels
                .take_publications()
                .into_iter()
                .rev()
                .find(|p| p.panel == "tally" && text(p).iter().any(|t| t.contains(wanted)))
            {
                return found;
            }
            assert!(Instant::now() < deadline, "{wanted}: {:?}", panels.take_errors());
            thread::sleep(Duration::from_millis(5));
        }
    };
    let first = until(&mut panels, "Tallied 0");
    let (_, commands) = panels.commands_since(0).unwrap();
    assert_eq!(commands, [json!({"panel":"tally","id":"reset","title":"Reset Tally","key":null})]);
    let node = |publication: &Publication, id: &str| {
        publication
            .surface
            .nodes()
            .values()
            .find(|node| node.props.get("id") == Some(&json!(id)))
            .unwrap()
            .id
    };
    let click = |panels: &Builtins, publication: &Publication, id: &str| {
        finish(
            panels
                .event(
                    "tally",
                    publication.generation,
                    publication.surface.revision(),
                    node(publication, id),
                    "click",
                    EventDetail::default(),
                )
                .unwrap(),
        );
    };
    click(&panels, &first, "tally");
    let counted = until(&mut panels, "Tallied 1");
    click(&panels, &counted, "home");
    // The refusal reads as an in-process one does, across the helper.
    let refused = until(&mut panels, "fs.homeDir needs full access");
    // The panel shows the reason, never the host's error chain.
    assert!(text(&refused).contains(&"fs.homeDir needs full access.".to_owned()));
    assert!(!text(&refused).iter().any(|t| t.contains("Host(")));
    let asked = asked.lock().unwrap();
    assert!(asked.contains(&"commands.set".to_owned()), "{asked:?}");
    assert!(
        asked.contains(&"platform.enqueue/ext.fs.homeDir".to_owned()),
        "{asked:?}"
    );
    drop(asked);
    panels.unmount_extension("tally");
    panels.close();
    actor.shutdown();
}

/// String-literal match arms at `indent` spaces in `body`: the routes a
/// dispatcher names (`"a" | "b" =>`, `"c" if …`, continued `| "d"` lines).
fn match_arms(body: &str, indent: usize) -> Vec<String> {
    let mut arms = vec![];
    for line in body.lines() {
        let Some(rest) = line.strip_prefix(&" ".repeat(indent)) else {
            continue;
        };
        let mut rest = rest.strip_prefix('|').map_or(rest, str::trim_start);
        while let Some(quoted) = rest.strip_prefix('"') {
            let Some((arm, after)) = quoted.split_once('"') else {
                break;
            };
            arms.push(arm.to_owned());
            match after.trim_start().strip_prefix('|') {
                Some(next) => rest = next.trim_start(),
                None => break,
            }
        }
    }
    arms
}
fn between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let from = source
        .find(start)
        .unwrap_or_else(|| panic!("{start} moved"));
    let to = from
        + source[from..]
            .find(end)
            .unwrap_or_else(|| panic!("{end} moved"));
    &source[from..to]
}

/// The app's platform dispatcher (`app/src/builtins.rs`) and everything it
/// hands on to, by route. A route is either on the confined allowlist
/// (`v4-permissions.json` `ops`) or here: a new route fails this test until
/// someone decides which.
const REFUSED_PLATFORM: &[&str] = &[
    "agent.attach",
    "agent.attachInput",
    "agent.blur",
    "agent.changes",
    "agent.close",
    "agent.consent",
    "agent.copy",
    "agent.cut",
    "agent.delete",
    "agent.media",
    "agent.open",
    "agent.pin",
    "agent.previewAttachment",
    "agent.settings",
    "agent.subscribe",
    "agent.visual",
    "agentMenu",
    "announce",
    "chrome.statusBar.action",
    "command",
    "contextMenu",
    "effectMenu",
    "focus",
    "fontMenu",
    "list.show",
    "partMenu",
    "partPick",
    "media.settings",
    "screen.action",
    "storage.settings",
    "project.notes",
    "timeline.effect",
    "viewer.action",
    "project.effect",
    "project.menu",
    "project.view",
    "export.ask",
    "export.ask.press",
    "export.begin",
    "export.cancel",
    "export.destination.choose",
    "export.dismiss",
    "export.estimate",
    "export.queue.action",
    "export.queue.add",
    "export.queue.finder",
    "export.queue.list",
    "export.queue.render",
    "export.retry",
    "export.reveal",
    "export.send",
    "export.send.press",
    "export.showInFinder",
    "export.without",
    "settings.close",
    "settings.present",
    "settings.project",
    "settings.reveal",
    "settings.scroll",
    "settings.sidebar",
    "settings.title",
    "ext.chrome.get",
    "ext.chrome.panelHeaders",
    "ext.chrome.panelHeaders.clear",
    "ext.chrome.panelHeaders.get",
    "ext.chrome.panelHeaders.set",
    "ext.chrome.statusBar",
    "ext.chrome.statusBar.get",
    "ext.chrome.statusBar.set",
    "ext.chrome.strings.clear",
    "ext.chrome.strings.get",
    "ext.chrome.strings.set",
    "ext.chrome.timeline.get",
    "ext.chrome.timeline.set",
    "ext.chrome.toolbar",
    "ext.chrome.toolbar.get",
    "ext.chrome.toolbar.set",
    "ext.chrome.window.get",
    "ext.chrome.window.set",
    "ext.controls.get",
    "ext.controls.inventory",
    "ext.controls.mount",
    "ext.controls.preset",
    "ext.controls.reset",
    "ext.controls.set",
    "ext.controls.setMany",
    "ext.controls.unmount",
    "ext.keymap.bind",
    "ext.keymap.conflicts",
    "ext.keymap.get",
    "ext.keymap.presets",
    "ext.keymap.set",
    "ext.keymap.setPreset",
    "ext.keymap.unbind",
    "ext.layout.close",
    "ext.layout.collapse",
    "ext.layout.dockFloating",
    "ext.layout.get",
    "ext.layout.maximize",
    "ext.layout.movePanel",
    "ext.layout.open",
    "ext.layout.popout",
    "ext.layout.set",
    "ext.layout.setSizes",
    "ext.layout.tabWith",
    "ext.panels.listRegistered",
    "ext.panels.replace",
    "ext.panels.restore",
    "ext.panels.slots",
    "ext.theme.applyCss",
    "ext.theme.get",
    "ext.theme.patch",
    "ext.theme.reset",
    "ext.theme.schema",
    "ext.theme.setMode",
    "ext.tools.getDefaults",
    "ext.tools.getState",
    "ext.tools.set",
    "ext.tools.setDefaults",
    "ext.tools.setTool",
    "ext.workspace.activate",
    "ext.workspace.applyPreset",
    "ext.workspace.create",
    "ext.workspace.delete",
    "ext.workspace.duplicate",
    "ext.workspace.export",
    "ext.workspace.exportJson",
    "ext.workspace.get",
    "ext.workspace.import",
    "ext.workspace.importJson",
    "ext.workspace.list",
    "ext.workspace.rename",
    "ext.workspace.reset",
    "ext.workspace.update",
    "workspaces.settings",
];
/// The two queues, gated by what they queue (`host.enqueue/<type>`,
/// `platform.enqueue/<operation>`), never by their own name.
const QUEUES: &[&str] = &["host.enqueue", "platform.enqueue"];
/// The broker's own engine ops no Store extension makes.
const REFUSED_ENGINE: &[&str] = &[
    "agent.snapshot",
    "chrome.panelHeader.commit",
    "chrome.panelHeaders",
    "chrome.statusBar",
    "easing.state",
    "effects.bindings",
    "effects.registry",
    "effects.target",
    "export.askObserve",
    "export.destinationObserve",
    "export.observe",
    "export.queueObserve",
    "export.sendObserve",
    "inspector.anchorPreset",
    "inspector.snapshot",
    "outliner.state",
    "platform.activatePanel",
    "platform.announce",
    "platform.contextMenu",
    "platform.effectMenu",
    "platform.focus",
    "presets.action",
    "presets.list",
    "project.layout",
    "screen.actionError",
    "screen.state",
    "settings.snapshot",
    "timeline.easing.library",
    "timeline.frame",
    "tokens.row",
];

/// Every route in the app's platform dispatcher and every op of the broker,
/// called through `runtime.engine` from a real confined Store extension with
/// no grants: only the allowlisted ops that need none reach the app.
#[test]
fn a_confined_extension_without_grants_reaches_only_allowlisted_routes() {
    use pm_store_host::v4::{Requirement, allowlist};
    use std::collections::BTreeSet;
    let app = include_str!("../../app/src/builtins.rs");
    let mut routes: BTreeSet<String> = match_arms(
        between(
            app,
            "pub fn builtin_platform(",
            r#"_ => Err(format!("Native service unavailable"#,
        ),
        16,
    )
    .into_iter()
    .chain(match_arms(
        between(app, "fn handle_control_plane_ext_request(", "\n    }\n"),
        12,
    ))
    .chain(match_arms(
        between(
            include_str!("../../app/src/ext_capabilities.rs"),
            "pub fn run_worker_op(",
            "\n}\n",
        ),
        8,
    ))
    .collect();
    // What the control plane executes, behind `is_control_plane_ext_op`.
    let control = include_str!("../../shell/src/control_plane.rs");
    let families: Vec<&str> = between(app, "fn is_control_plane_ext_op(", "\n}\n")
        .split("starts_with(\"")
        .skip(1)
        .filter_map(|rest| rest.split_once('"').map(|(family, _)| family))
        .collect();
    assert!(families.contains(&"ext.keymap."), "{families:?}");
    for arm in match_arms(between(control, "    pub fn execute(", "\n    }\n"), 12) {
        let route = format!("ext.{arm}");
        if families.iter().any(|family| route.starts_with(family)) {
            routes.insert(route);
        }
    }
    assert!(
        routes.len() > 150 && routes.contains("ext.keymap.set"),
        "{routes:?}"
    );
    let engine: BTreeSet<String> = match_arms(
        between(
            include_str!("lib.rs"),
            r#"            "tokens.row" => Ok(json!("#,
            r#"_ => Err(Error::Invalid("unknown built-in host operation"))"#,
        ),
        12,
    )
    .into_iter()
    .chain(["identity".into(), "extension.activationFailed".into()])
    .collect();

    // Classified: on the allowlist, or refused by name above.
    let allowed: BTreeMap<String, Requirement> = allowlist()
        .map(|(op, needs)| (op.to_owned(), needs))
        .collect();
    let queued = |route: &str| format!("platform.enqueue/{route}");
    let unclassified: Vec<_> = routes
        .iter()
        .filter(|r| !allowed.contains_key(&queued(r)) && !REFUSED_PLATFORM.contains(&r.as_str()))
        .chain(engine.iter().filter(|op| {
            !allowed.contains_key(*op)
                && !REFUSED_ENGINE.contains(&op.as_str())
                && !QUEUES.contains(&op.as_str())
        }))
        .collect();
    assert!(
        unclassified.is_empty(),
        "new routes: add each to v4-permissions.json `ops` or to REFUSED_PLATFORM/REFUSED_ENGINE: {unclassified:?}"
    );
    for refused in REFUSED_PLATFORM {
        assert!(routes.contains(*refused), "{refused} is no longer a route");
        assert!(
            !allowed.contains_key(&queued(refused)),
            "{refused} is allowlisted too"
        );
    }
    for refused in REFUSED_ENGINE {
        assert!(engine.contains(*refused), "{refused} is no longer an op");
        assert!(
            !allowed.contains_key(*refused),
            "{refused} is allowlisted too"
        );
    }
    for op in allowed.keys() {
        let route = op.strip_prefix("platform.enqueue/");
        assert!(
            route.is_some_and(|r| routes.contains(r))
                || op.starts_with("host.enqueue/")
                || engine.contains(op)
                || op == "fetch",
            "{op} is allowlisted but nothing serves it"
        );
    }

    // Then each, through the real helper, with no grants. A family's unknown
    // name probes its prefix route too.
    let probes: Vec<String> = routes
        .iter()
        .cloned()
        .chain(
            [
                "fs",
                "storage",
                "net",
                "shell",
                "tools",
                "workspace",
                "layout",
                "theme",
                "chrome",
                "keymap",
                "panels",
                "controls",
            ]
            .map(|family| format!("ext.{family}.probe")),
        )
        .collect();
    let engine_probes: Vec<&String> = engine
        .iter()
        .filter(|op| !allowed.contains_key(*op) && !QUEUES.contains(&op.as_str()))
        .collect();
    let actor = actor();
    let panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    panels.confine_store(|_| {
        Some(
            Arc::new(|op: &str| match pm_store_host::v4::requirement(op) {
                Some(Requirement::None) => Ok(()),
                _ => Err(Error::Host(format!("gate refused {op}"))),
            }) as StoreAdmission,
        )
    });
    let source = format!(
        "import {{ jsx }} from 'powermove/jsx-runtime';
        const reached = [];
        const refused = e => String(e?.message ?? e).startsWith('Gate refused');
        for (const operation of {routes}) {{
            try {{ runtime.engine('platform.enqueue', {{ operation, input: {{}} }}); reached.push('platform.enqueue/' + operation); }}
            catch (e) {{ if (!refused(e)) reached.push('platform.enqueue/' + operation); }}
        }}
        for (const op of {engine}) {{
            try {{ runtime.engine(op, {{}}); reached.push(op); }}
            catch (e) {{ if (!refused(e)) reached.push(op); }}
        }}
        export function view() {{ return jsx('text', {{ children: 'reached ' + JSON.stringify(reached) }}); }}",
        routes = json!(probes),
        engine = json!(engine_probes),
    );
    let graph = json!({
        "confined": true,
        "sources": {"powermove:bundle": "export * from './index.tsx';", "index.tsx": source},
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {"powermove/jsx-runtime":"runtime:powermove/jsx-runtime"}
        }
    });
    finish(panels.mount_extension("probe", &graph, None).unwrap());
    let deadline = Instant::now() + Duration::from_secs(30);
    let reached: Vec<String> = loop {
        let text = panels.take_publications().into_iter().rev().find_map(|p| {
            p.surface
                .nodes()
                .values()
                .find_map(|node| node.text.strip_prefix("reached ").map(str::to_owned))
        });
        if let Some(text) = text {
            break serde_json::from_str(&text).unwrap();
        }
        assert!(Instant::now() < deadline, "{:?}", panels.take_errors());
        thread::sleep(Duration::from_millis(5));
    };
    let expected: Vec<String> = probes
        .iter()
        .map(|route| queued(route))
        .filter(|op| allowed.get(op) == Some(&Requirement::None))
        .collect();
    assert_eq!(reached, expected);
    let arrived: Vec<String> = panels
        .take_platform_requests()
        .into_iter()
        .map(|request| queued(&request.operation))
        .collect();
    assert_eq!(arrived, expected);
    panels.unmount_extension("probe");
    panels.close();
    actor.shutdown();
}

/// The web's `fetch()` in a v4 extension: a local one's goes out as asked;
/// a Store one's needs `network` and is asked for public hosts only.
#[test]
fn web_fetch_works_locally_and_confined_under_network() {
    struct Answered(Option<Result<FetchResponse>>);
    impl pm_runtime_v8::HostRequest for Answered {
        fn poll(&mut self) -> Option<Result<FetchResponse>> {
            self.0.take()
        }
        fn cancel(&mut self) {}
    }
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let asked = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
    let heard = asked.clone();
    panels.set_fetch(move |request, confined, _| {
        heard.lock().unwrap().push((request.url.clone(), confined));
        Ok(Box::new(Answered(Some(Ok(FetchResponse {
            status: 200,
            url: request.url,
            headers: vec![],
            body: b"pong".to_vec(),
        })))))
    });
    let network = Arc::new(Mutex::new(true));
    let granted = network.clone();
    panels.confine_store(move |_| {
        let granted = granted.clone();
        Some(Arc::new(
            move |op: &str| match op == "fetch" && !*granted.lock().unwrap() {
                true => Err(Error::Host("fetch needs the network permission".into())),
                false => Ok(()),
            },
        ) as StoreAdmission)
    });
    let graph = |confined: bool| {
        json!({
            "confined": confined,
            "sources": {
                "powermove:bundle": "export * from './index.tsx';",
                "index.tsx": "import { jsx } from 'powermove/jsx-runtime';
                    import { useState, useEffect } from 'powermove/hooks';
                    export function view() {
                        const [note, setNote] = useState('waiting');
                        useEffect(() => {
                            fetch('https://example.com/ping').then(r => r.text())
                                .then(t => setNote('fetched ' + t), e => setNote('failed ' + String(e.message ?? e)));
                        }, []);
                        return jsx('text', { children: note });
                    }"
            },
            "edges": {
                "powermove:bundle": {"./index.tsx":"index.tsx"},
                "index.tsx": {
                    "powermove/jsx-runtime":"runtime:powermove/jsx-runtime",
                    "powermove/hooks":"runtime:powermove/hooks"
                }
            }
        })
    };
    let note = |panels: &mut Builtins, confined: bool| -> String {
        finish(
            panels
                .mount_extension("pinger", &graph(confined), None)
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        let note = loop {
            let found = panels.take_publications().into_iter().rev().find_map(|p| {
                p.surface
                    .nodes()
                    .values()
                    .map(|node| node.text.clone())
                    .find(|text| text.starts_with("fetched") || text.starts_with("failed"))
            });
            if let Some(found) = found {
                break found;
            }
            assert!(Instant::now() < deadline, "{:?}", panels.take_errors());
            thread::sleep(Duration::from_millis(5));
        };
        panels.unmount_extension("pinger");
        note
    };
    assert_eq!(note(&mut panels, false), "fetched pong");
    assert_eq!(note(&mut panels, true), "fetched pong");
    *network.lock().unwrap() = false;
    let refused = note(&mut panels, true);
    // The page sees the reason as a sentence, not the host's error chain.
    assert!(
        refused.ends_with("Fetch needs the network permission."),
        "{refused}"
    );
    assert_eq!(
        *asked.lock().unwrap(),
        [
            ("https://example.com/ping".to_owned(), false),
            ("https://example.com/ping".to_owned(), true)
        ]
    );
    panels.close();
    actor.shutdown();
}

/// A third-party extension that fills its memory used to take the built-in
/// panels down with it: they ran in the same isolate.
#[test]
fn an_extension_that_runs_out_of_memory_leaves_the_apps_panels_alone() {
    let actor = actor();
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    let source = "import { jsx } from 'powermove/jsx-runtime';const rows=[];for(;;)rows.push(new Array(131072).fill(rows.length));export const view = () => jsx('text', {children:'never'});";
    let graph = json!({
        "confined": false,
        "sources": {
            "powermove:bundle": "export * from './index.tsx';",
            "index.tsx": source
        },
        "edges": {
            "powermove:bundle": {"./index.tsx":"index.tsx"},
            "index.tsx": {"powermove/jsx-runtime":"runtime:powermove/jsx-runtime"}
        }
    });
    finish(panels.mount("easing").unwrap());
    let ticket = panels.mount_extension("synthetic-greedy", &graph, None).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let failed = loop {
        if let Some(result) = ticket.try_take() {
            break result.is_err();
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    };
    assert!(failed, "the extension fails");
    let easing = panels.realm_of("easing").unwrap();
    assert_eq!(finish(easing.eval("'still here'").unwrap()).value, "still here");
}
