//! Host tests: real GPUI input events through the real v4 host, V8 panels and
//! kernel. AppKit slots are absent in the test window; every other path is live.
use crate::v4_view::{Natives, SurfaceView};
use gpui::{
    AppContext, Bounds, Context, Entity, InteractiveElement as _, IntoElement, Modifiers,
    MouseButton, MouseDownEvent, MouseUpEvent, ParentElement, PinchEvent, Pixels, Render,
    ScrollDelta, ScrollWheelEvent, StatefulInteractiveElement as _, StyleRefinement, Styled,
    TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use pm_builtins::{Builtins, Publication};
use pm_kernel::{KernelActor, KernelConfig, KernelHandle, OpenSource};
use pm_surface::{Commit, Op, Surface, kit::Component};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration, time::Instant};

pub(crate) const PROJECT: &str = "host";
pub(crate) fn project_json(layers: usize) -> String {
    let rows = (0..layers)
        .map(|i| {
            format!(
                r##"{{"id":"l{i}","type":"shape","name":"Layer {i}","solo":{solo},"from":{from},"dur":2,"on":true,"p":{{"opacity":{{"v":100,"kf":[]}},"x":{{"v":10,"kf":[]}},"y":{{"v":20,"kf":[]}},"sx":{{"v":100,"kf":[]}},"sy":{{"v":100,"kf":[]}},"r":{{"v":0,"kf":[]}}}},"d":{{"w":100,"h":100}},"fx":[]}}"##,
                from = i as f64 * 0.5,
                solo = i == 0
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        r##"{{"id":"integration","name":"Synthetic Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{{}},"comps":{{}},"layers":[{rows}]}}"##
    )
}
pub(crate) struct Rig {
    pub kernel: KernelHandle,
    pub runtime: Arc<Builtins>,
    _actor: KernelActor,
}
/// A test's window outlives the test (GPUI's test app keeps it), and with it
/// the panel's runtime: its isolates are closed when the test ends, or every
/// test kept one and the process's heap account filled over the suite.
impl Drop for Rig {
    fn drop(&mut self) {
        self.runtime.close();
    }
}
/// Three adjacent static strips on one lane, with handles: pro-edit material.
pub(crate) fn strips_json() -> String {
    let strip = |id: &str, from: f64| {
        format!(
            r##"{{"id":"{id}","type":"video","name":"{id}","from":{from},"dur":2,"track":0,"on":true,"d":{{"asset":"source","trim":{{"v":{trim},"kf":[],"expr":null}},"speed":1}},"p":{{}},"fx":[]}}"##,
            trim = from + 2.
        )
    };
    format!(
        r##"{{"id":"integration","name":"Strips","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{{"source":{{"id":"source","kind":"video","dur":100}}}},"comps":{{}},"layers":[{},{},{}]}}"##,
        strip("a", 0.),
        strip("b", 2.),
        strip("c", 4.)
    )
}
pub(crate) fn rig(panel: &str, layers: usize) -> Rig {
    rig_project(panel, &project_json(layers))
}
pub(crate) fn rig_project(panel: &str, project: &str) -> Rig {
    rig_source(
        panel,
        OpenSource::Untitled(pm_model::json::parse(project).unwrap()),
    )
}
pub(crate) fn rig_source(panel: &str, source: OpenSource) -> Rig {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    kernel.open(PROJECT, source).wait().unwrap().unwrap();
    if let Ok(comp_id) = std::env::var("PM_PANEL_CAPTURE_COMP") {
        let document = kernel.published(PROJECT).unwrap().snapshot.doc_id;
        kernel
            .call(
                PROJECT,
                pm_kernel::Request::new(
                    pm_kernel::Caller::native(),
                    pm_kernel::Call::OpenComposition { comp_id, document },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
    }
    rig_opened(panel, actor)
}
pub(crate) fn rig_opened(panel: &str, actor: KernelActor) -> Rig {
    let kernel = actor.handle();
    let mut runtime = Builtins::new(kernel.clone(), PROJECT, || {}).unwrap();
    let ticket = runtime.mount(panel).unwrap();
    // A mount waits its turn in the process's shared heap account while
    // other tests' isolates hold it (the whole suite runs in parallel), then
    // runs: the time in line counts here too.
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        if let Some(result) = ticket.try_take() {
            result.expect("built-in mount");
            break;
        }
        assert!(Instant::now() < deadline, "panel did not mount");
        std::thread::sleep(Duration::from_millis(1));
    }
    Rig {
        kernel,
        runtime: Arc::new(runtime),
        _actor: actor,
    }
}
pub(crate) fn publication(rig: &Rig) -> Publication {
    rig.runtime
        .take_publications()
        .pop()
        .expect("accepted surface")
}
/// Lets real worker threads and the deterministic GPUI queue make progress.
pub(crate) fn settle(cx: &mut TestAppContext, until: impl Fn(&mut TestAppContext) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        if until(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "input did not settle");
        std::thread::sleep(Duration::from_millis(1));
    }
}
pub(crate) fn tokens() -> pm_design::Tokens {
    pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default())
}
pub(crate) fn window(
    cx: &mut TestAppContext,
    rig: &Rig,
    first: Publication,
    natives: Natives,
) -> (Entity<SurfaceView>, VisualTestContext) {
    // Kernel and V8 workers are real threads: their wakeups are expected here.
    cx.executor().allow_parking();
    let runtime = rig.runtime.clone();
    let (view, vcx) = cx.add_window_view(|window, cx| {
        SurfaceView::new(runtime, first, tokens(), natives, window, cx)
    });
    let mut owned = vcx.clone();
    owned.update(|window, _| window.activate());
    owned.simulate_resize(size(px(1000.), px(600.)));
    (view, owned)
}
pub(crate) fn bounds(vcx: &mut VisualTestContext, name: &str) -> Bounds<Pixels> {
    vcx.debug_bounds(Box::leak(name.to_owned().into_boxed_str()))
        .unwrap_or_else(|| panic!("{name} was not painted"))
}
pub(crate) fn node_ops(id: u64, parent: u64, kind: &str, props: Value, events: &[&str]) -> Vec<Op> {
    vec![
        Op::Create {
            id,
            r#type: kind.into(),
        },
        Op::InsertBefore {
            parent,
            id,
            before: None,
        },
        Op::SetProps {
            id,
            patch: props.as_object().unwrap().clone(),
        },
        Op::SetListeners {
            id,
            flags: events
                .iter()
                .map(|e| {
                    (
                        (*e).to_owned(),
                        pm_surface::Listener {
                            bubble: true,
                            ..Default::default()
                        },
                    )
                })
                .collect(),
        },
    ]
}
/// Host-only publication: exercises delivery without a panel's JS opinion.
pub(crate) fn synthetic(_: &Rig, ops: Vec<Op>) -> Publication {
    let mut surface = Surface::default();
    surface
        .apply(Commit {
            base_revision: 0,
            ops,
        })
        .unwrap();
    Publication {
        panel: "timeline".into(),
        generation: 1,
        surface: Arc::new(surface),
    }
}
fn events(view: &Entity<SurfaceView>, vcx: &mut VisualTestContext) -> Vec<(u64, String)> {
    view.update(vcx, |v, _| {
        v.log.drain(..).map(|(id, e, _)| (id, e)).collect()
    })
}
fn modifiers_of(shift: bool) -> Modifiers {
    Modifiers {
        shift,
        ..Default::default()
    }
}
#[gpui::test]
fn press_drag_release_stays_on_the_captured_node_outside_its_bounds(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(1, 0, "div", json!({"style":{"width":100,"height":40}}), &[]);
    ops.extend(node_ops(
        2,
        1,
        "div",
        json!({"id":"target","style":{"width":60,"height":20}}),
        &["pointerdown", "pointermove", "pointerup"],
    ));
    let (view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    let at = bounds(&mut vcx, "target").center();
    vcx.simulate_mouse_down(at, MouseButton::Left, modifiers_of(true));
    vcx.simulate_mouse_move(
        point(px(900.), px(500.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        point(px(900.), px(500.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_move(point(px(10.), px(10.)), None, Modifiers::none());
    vcx.run_until_parked();
    let log = view.update(&mut vcx, |v, _| std::mem::take(&mut v.log));
    assert_eq!(
        log.iter()
            .map(|(id, e, _)| (*id, e.as_str()))
            .collect::<Vec<_>>(),
        vec![(2, "pointerdown"), (2, "pointermove"), (2, "pointerup")]
    );
    assert_eq!(log[0].2.shift_key, Some(true));
    assert_eq!(log[0].2.button, Some(0));
    assert_eq!(log[1].2.x, Some(900.));
    assert_eq!(log[1].2.buttons, Some(1));
    assert_eq!(log[2].2.buttons, Some(0));
}
/// A Project panel item released on a file target reaches it only where the
/// target asks for media (`dropMedia`), and says that is what it is.
#[gpui::test]
fn a_project_item_drops_only_on_a_target_that_takes_media(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(1, 0, "div", json!({"style":{"width":100,"height":80}}), &[]);
    for (id, name, media) in [(2, "files", false), (3, "media", true)] {
        ops.extend(node_ops(
            id,
            1,
            "div",
            json!({"id":name,"data-pm-drop":"files","metadata":{"dropMedia":media},"style":{"width":60,"height":20}}),
            &["drop"],
        ));
    }
    let (view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    for target in ["files", "media"] {
        let at = bounds(&mut vcx, target).center();
        vcx.update(|_, cx| {
            let drag = crate::v4_view::PanelDrag::of(pm_builtins::PROJECT_PANEL, "clip.mov", None);
            let image = cx.new(|_| drag.clone());
            cx.start_drag(gpui::AnyDrag::new(drag, image));
        });
        vcx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
    }
    let log = view.update(&mut vcx, |v, _| std::mem::take(&mut v.log));
    let drops: Vec<_> = log.iter().filter(|(_, event, _)| event == "drop").collect();
    assert_eq!(drops.len(), 1, "{log:?}");
    assert_eq!(drops[0].0, 3);
    assert_eq!(drops[0].2.drag.as_ref().unwrap().types, ["app.powermove.media"]);
}
/// A reloaded extension or a swapped fork reuses node ids under a new
/// generation: nothing bound to the old tree (here a pointer capture) carries over.
#[gpui::test]
fn a_new_generation_drops_what_the_old_tree_held(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let tree = || {
        let mut ops = node_ops(1, 0, "div", json!({"style":{"width":100,"height":40}}), &[]);
        ops.extend(node_ops(
            2,
            1,
            "div",
            json!({"id":"target","style":{"width":60,"height":20}}),
            &["pointerdown", "pointermove", "pointerup", "click"],
        ));
        ops
    };
    let (view, mut vcx) = window(cx, &rig, synthetic(&rig, tree()), Default::default());
    vcx.run_until_parked();
    let at = bounds(&mut vcx, "target").center();
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    let mut next = synthetic(&rig, tree());
    next.generation = 2;
    view.update(&mut vcx, |v, cx| v.publish(next, cx));
    vcx.run_until_parked();
    vcx.simulate_mouse_move(
        point(px(900.), px(500.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.run_until_parked();
    assert_eq!(view.read_with(&vcx, |v, _| v.publication.generation), 2);
    assert_eq!(events(&view, &mut vcx), vec![(2, "pointerdown".to_owned())]);
    // The new tree takes input at once.
    vcx.simulate_click(at, Modifiers::none());
    vcx.run_until_parked();
    assert!(
        events(&view, &mut vcx).contains(&(2, "click".to_owned())),
        "a click after the swap reaches the new tree"
    );
}
#[gpui::test]
fn a_click_survives_a_burst_of_panel_publications(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let tree = |label: &str| {
        let mut ops = node_ops(
            1, 0, "button",
            json!({"id":"target","style":{"width":100,"height":40}}),
            &["click"],
        );
        ops.push(Op::SetText { id: 1, text: label.into() });
        synthetic(&rig, ops)
    };
    let (view, mut vcx) = window(cx, &rig, tree("Choose Folder"), Default::default());
    vcx.run_until_parked();
    let at = bounds(&mut vcx, "target").center();
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    view.update(&mut vcx, |v, cx| {
        for i in 0..20 {
            v.publish(tree(&format!("Choose Folder {i}")), cx);
        }
        assert!(v.compiling());
    });
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    settle(cx, |cx| !view.read_with(cx, |v, _| v.compiling()));
    assert_eq!(events(&view, &mut vcx), vec![(1, "click".to_owned())]);
}

/// An export's progress came faster than a busy computer compiled it, and the
/// sheet stood still till the updates stopped.
#[gpui::test]
fn a_panel_shows_what_it_compiled_while_newer_trees_keep_coming(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let tree = |label: &str| {
        let mut ops = node_ops(1, 0, "div", json!({"id":"progress"}), &[]);
        ops.push(Op::SetText { id: 1, text: label.into() });
        synthetic(&rig, ops)
    };
    let (view, mut vcx) = window(cx, &rig, tree("Frame 0"), Default::default());
    vcx.run_until_parked();
    let first = view.read_with(&vcx, |v, _| v.shown());
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = seen.clone();
    vcx.update(|_, cx| cx.observe(&view, move |v, cx| sink.borrow_mut().push(v.read(cx).shown())).detach());
    view.update(&mut vcx, |v, cx| {
        v.publish(tree("Frame 1"), cx);
        v.publish(tree("Frame 2"), cx);
        v.publish(tree("Frame 3"), cx);
    });
    settle(cx, |cx| !view.read_with(cx, |v, _| v.compiling()));
    let mut seen = seen.take();
    seen.dedup();
    assert!(seen.len() >= 2 && seen.iter().all(|shown| *shown > first), "only the last was shown: {seen:?}");
    assert_eq!(seen.last(), Some(&(first + 3)), "and the newest in the end");
}

/// Switching interfaces lays the Agent panel out again, and its Comment
/// button can leave a still pointer between the press and the release. That
/// is one click of the button: what is there by then gets none, nothing is
/// sent, and the focus goes where an ordinary click leaves it.
#[gpui::test]
fn a_comment_click_counts_once_when_the_button_moves_under_it(cx: &mut TestAppContext) {
    const FIELD: u64 = 2;
    const COMMENT: u64 = 4;
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    // `above` is what the layout puts over the composer's buttons.
    let agent = |above: f32| {
        let mut ops = node_ops(1, 0, "div", json!({"style":{"width":300,"height":400,"display":"flex","flexDirection":"column"}}), &[]);
        ops.extend(node_ops(FIELD, 1, "textarea", json!({"id":"agent-composer-text","data-pm-component":"text-field","control":"text","label":"Message","value":""}), &["change", "input", "keydown"]));
        ops.extend(node_ops(3, 1, "div", json!({"id":"above","style":{"height":above,"flexShrink":0}}), &[]));
        ops.extend(node_ops(COMMENT, 1, "button", json!({"id":"agent-comment","role":"button","tabIndex":0,"label":"Comment","style":{"width":28,"height":28,"flexShrink":0}}), &["click", "keydown"]));
        ops.extend(node_ops(5, 1, "button", json!({"id":"agent-send","role":"button","label":"Send","style":{"width":28,"height":28,"flexShrink":0}}), &["click"]));
        Publication { panel: "agent".into(), ..synthetic(&rig, ops) }
    };
    let (view, mut vcx) = window(cx, &rig, agent(60.), Default::default());
    vcx.run_until_parked();
    // All the panel was told, the field and Send included.
    let told = |view: &Entity<SurfaceView>, vcx: &mut VisualTestContext| {
        vcx.run_until_parked();
        events(view, vcx)
    };
    let once = || vec![(COMMENT, "click".to_owned())];
    let lay_out = |view: &Entity<SurfaceView>, vcx: &mut VisualTestContext, above: f32| {
        view.update(vcx, |v, cx| v.publish(agent(above), cx));
        settle(vcx, |cx| !view.read_with(cx, |v, _| v.compiling()));
        vcx.run_until_parked();
    };
    let focused = |view: &Entity<SurfaceView>, vcx: &mut VisualTestContext| {
        view.update_in(vcx, |v, window, _| v.focused_node(window))
    };
    // The composer has the focus.
    let field = bounds(&mut vcx, "agent-composer-text").center();
    vcx.simulate_click(field, Modifiers::none());
    let _ = told(&view, &mut vcx);
    let composer = focused(&view, &mut vcx);

    // An ordinary click, for comparison.
    let at = bounds(&mut vcx, "agent-comment").center();
    vcx.simulate_click(at, Modifiers::none());
    assert_eq!(told(&view, &mut vcx), once());
    let ordinary = focused(&view, &mut vcx);

    // It moves down 28: Send's place is then its own, and up 28: Send's is
    // under the pointer. Either way the click was Comment's, once.
    for above in [88., 32.] {
        vcx.simulate_click(field, Modifiers::none());
        let _ = told(&view, &mut vcx);
        assert_eq!(focused(&view, &mut vcx), composer);
        vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        lay_out(&view, &mut vcx, above);
        assert!(!bounds(&mut vcx, "agent-comment").contains(&at), "the button moved");
        vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        assert_eq!(told(&view, &mut vcx), once(), "above {above}");
        assert_eq!(focused(&view, &mut vcx), ordinary);
        // The press is spent: a later release there is nobody's.
        vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        assert_eq!(told(&view, &mut vcx), []);
        lay_out(&view, &mut vcx, 60.);
    }

    // Sliding off the button before letting go still takes the click back.
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    let off = at + point(px(60.), px(0.));
    vcx.simulate_mouse_move(off, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(off, MouseButton::Left, Modifiers::none());
    assert_eq!(told(&view, &mut vcx), []);
    // So does a press elsewhere after a release that never came.
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_down(off, MouseButton::Left, Modifiers::none());
    lay_out(&view, &mut vcx, 88.);
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    assert_eq!(told(&view, &mut vcx), []);
}

/// A drawn canvas that skims (Final Cut's timeline): entering it and moving
/// over it with no button down say where in it the pointer is, in its own
/// points, beside `{ u, v }`. Without them every skim read its start.
#[gpui::test]
fn a_canvas_hovered_hears_where_the_pointer_is(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let ops = node_ops(
        1,
        0,
        "canvas",
        json!({"id":"strip","ops":[{"t":"rect","x":0,"y":0,"w":10,"h":10,"color":"#fff"}],"style":{"width":400,"height":100}}),
        &["pointerenter", "pointermove", "pointerleave"],
    );
    let (view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    let b = bounds(&mut vcx, "strip");
    let at = b.origin + point(px(300.), px(40.));
    vcx.simulate_mouse_move(at, None, Modifiers::none());
    vcx.run_until_parked();
    vcx.simulate_mouse_move(at + point(px(10.), px(0.)), None, Modifiers::none());
    vcx.run_until_parked();
    let log: Vec<(String, serde_json::Value)> = view.update(&mut vcx, |v, _| {
        v.log.drain(..).map(|(_, e, d)| (e, d.value.unwrap_or_default())).collect()
    });
    let enter = log.iter().find(|(e, _)| e == "pointerenter").expect("an enter");
    // The test platform reports the mouse at the window's corner when it
    // draws; AppKit reports where it is. Either way the enter has a place.
    assert!(enter.1["x"].is_number() && enter.1["width"].is_number(), "{log:?}");
    let moved = log.iter().rfind(|(e, _)| e == "pointermove").expect("a hover move");
    assert_eq!(moved.1["x"].as_f64().map(f64::round), Some(310.), "{log:?}");
    assert_eq!(moved.1["width"].as_f64().map(f64::round), Some(400.));
    assert!(moved.1["u"].as_f64().is_some_and(|u| (u - 0.775).abs() < 0.01), "{log:?}");
}

/// A reply's table wider than the panel scrolls sideways and is as tall as
/// its rows, a wrapped cell's last line included.
#[gpui::test]
fn a_table_that_scrolls_sideways_is_as_tall_as_its_rows(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let column = json!({"display":"flex","flexDirection":"column","minWidth":0,"flexShrink":1});
    let with = |base: &Value, more: Value| {
        let mut style = base.clone();
        style.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        style
    };
    let mut ops = node_ops(1, 0, "div", json!({"id":"reply","style":with(&column, json!({"width":290}))}), &[]);
    ops.extend(node_ops(2, 1, "div", json!({"id":"table","style":with(&column, json!({"overflowX":"scroll"}))}), &[]));
    ops.extend(node_ops(3, 2, "div", json!({"id":"row","style":{"display":"flex","alignItems":"start","minWidth":340,"gap":14}}), &[]));
    // Boxes stand in for words: the headless window has no text to wrap.
    let mut id = 4;
    for (i, (grow, least, words)) in
        [(16, 75, vec![75, 32]), (6, 45, vec![30]), (6, 45, vec![30]), (8, 60, vec![55]), (8, 60, vec![40])]
            .into_iter()
            .enumerate()
    {
        let cell = json!({"id":format!("cell{i}"),"style":{"flexShrink":1,"flexGrow":grow,"minWidth":least,"paddingTop":6,"paddingBottom":6,"overflow":"hidden"}});
        ops.extend(node_ops(id, 3, "div", cell, &[]));
        ops.extend(node_ops(id + 1, id, "div", json!({"style":{"display":"flex","flexWrap":"wrap","flexShrink":1,"overflow":"hidden"}}), &[]));
        let line = id + 1;
        id += 2;
        for w in words {
            ops.extend(node_ops(id, line, "div", json!({"style":{"width":w,"height":19,"flexShrink":0}}), &[]));
            id += 1;
        }
    }
    let (_view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    let (table, row, cell) =
        (bounds(&mut vcx, "table"), bounds(&mut vcx, "row"), bounds(&mut vcx, "cell0"));
    assert!(f32::from(cell.size.height) > 40., "the first cell wraps: {cell:?}");
    assert!(
        table.size.height == row.size.height && row.bottom() == cell.bottom(),
        "table {table:?}, row {row:?}, cell {cell:?}"
    );
}

#[gpui::test]
fn double_click_right_click_hover_wheel_and_pinch_reach_their_listeners(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let ops = node_ops(
        1,
        0,
        "div",
        json!({"id":"target","style":{"width":200,"height":100}}),
        &[
            "click",
            "doubleclick",
            "contextmenu",
            "pointerenter",
            "pointerleave",
            "wheel",
        ],
    );
    let (view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    let at = bounds(&mut vcx, "target").center();
    vcx.simulate_mouse_move(at, None, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(
        events(&view, &mut vcx),
        vec![(1, "pointerenter".to_owned())]
    );
    vcx.simulate_event(MouseDownEvent {
        button: MouseButton::Right,
        position: at,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    vcx.simulate_event(MouseUpEvent {
        button: MouseButton::Right,
        position: at,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    assert_eq!(events(&view, &mut vcx), vec![(1, "contextmenu".to_owned())]);
    for clicks in [1, 2] {
        vcx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::none(),
            click_count: clicks,
            first_mouse: false,
        });
        vcx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Modifiers::none(),
            click_count: clicks,
        });
    }
    vcx.run_until_parked();
    assert_eq!(
        events(&view, &mut vcx),
        vec![
            (1, "click".to_owned()),
            (1, "click".to_owned()),
            (1, "doubleclick".to_owned())
        ]
    );
    vcx.simulate_event(ScrollWheelEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(3.), px(7.))),
        ..Default::default()
    });
    vcx.simulate_event(PinchEvent {
        position: at,
        delta: 0.5,
        ..Default::default()
    });
    vcx.run_until_parked();
    let log = view.update(&mut vcx, |v, _| std::mem::take(&mut v.log));
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].2.delta_y, Some(-7.));
    assert_eq!(log[1].2.ctrl_key, Some(true));
    assert_eq!(log[1].2.delta_y, Some(-50.));
    vcx.simulate_mouse_move(point(px(900.), px(500.)), None, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(
        events(&view, &mut vcx),
        vec![(1, "pointerleave".to_owned())]
    );
}
#[gpui::test]
fn the_kit_popover_consumes_dismissal_clicks_and_escape_refocuses_its_trigger(
    cx: &mut TestAppContext,
) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(
        1, 0, "div",
        json!({"style":{"width":560,"height":240,"flexDirection":"row","gap":20}}),
        &["keydown"],
    );
    for (id, name, popup) in [(2, "trigger", true), (3, "other-menu", true), (4, "outside", false)] {
        let mut props = json!({"id":name,"role":"button","tabIndex":0,"style":{"width":100,"height":24}});
        if popup {
            props["aria-haspopup"] = json!("menu");
        }
        ops.extend(node_ops(id, 1, "button", props, &["click"]));
    }
    ops.extend(node_ops(
        5, 1, "anchored",
        json!({"id":"popover","data-pm-component":"popover-anchor","anchor":2,
               "data-pm-dismiss-outside":true,"style":{"width":160,"height":40}}),
        &["keydown"],
    ));
    ops.extend(node_ops(
        6, 5, "button",
        json!({"id":"inside","role":"button","tabIndex":0,"style":{"width":100,"height":24}}),
        &["click"],
    ));
    let (view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    // The anchored popup reads the trigger geometry from the previous frame.
    view.update(&mut vcx, |_, cx| cx.notify());
    vcx.run_until_parked();
    let click = |vcx: &mut VisualTestContext, name| {
        let at = bounds(vcx, name).center();
        vcx.simulate_click(at, Modifiers::none());
    };
    for name in ["trigger", "outside"] {
        click(&mut vcx, name);
        assert_eq!(events(&view, &mut vcx), [(5, "keydown".to_owned())]);
    }
    click(&mut vcx, "other-menu");
    assert_eq!(
        events(&view, &mut vcx),
        [(5, "keydown".to_owned()), (3, "click".to_owned())],
    );
    vcx.update(|window, cx| view.update(cx, |v, cx| v.focus_semantic("inside", window, cx)));
    vcx.simulate_keystrokes("escape");
    vcx.update(|window, cx| {
        assert_eq!(view.read(cx).focused_node(window), Some(2));
    });
}
#[gpui::test]
fn every_kit_component_renders_a_real_element(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(
        1,
        0,
        "div",
        json!({"style":{"width":600,"height":560}}),
        &[],
    );
    let names: Vec<String> = Component::catalog()
        .map(|c| {
            serde_json::to_value(c)
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(names.len(), 37);
    for (i, name) in names.iter().enumerate() {
        let primitive = match name.as_str() {
            "sheet-anchor" | "popover-anchor" | "colour-popover" => "anchored",
            "number-field" | "text-field" | "slider" => "input",
            _ => "div",
        };
        let mut props = json!({"id":name,"data-pm-component":name,"label":name,"style":{"height":16,"width":20}});
        match name.as_str() {
            "number-field" => props["control"] = json!("number"),
            "text-field" => props["control"] = json!("text"),
            "slider" => {
                props["control"] = json!("slider");
                props["value"] = json!(0.5);
            }
            "progress-row" => props["aria-valuenow"] = json!(0.5),
            "colour-well" => props["value"] = json!("#ff0000"),
            "viewer-gizmo" => {
                props["metadata"] = json!({"pmKit":{"kind":"transform","position":{"x":4.,"y":5.}}})
            }
            "color-wheel" => {
                props["value"] = json!([0.1, 0., -0.1]);
                props["binding"] = json!("r+g+b");
                props["metadata"] = json!({"pmKit":{"neutral":0.,"min":-1.,"max":1.}});
            }
            "curve-editor" => {
                props["value"] = json!([2., 0., 0., 1., 1.]);
                props["binding"] = json!("curve");
                props["metadata"] = json!({"pmKit":{"channel":1}});
            }
            "ease-curve" | "ease-thumbnail" => {
                props["value"] = json!([0.42, 0., 0.58, 1.]);
            }
            "point-pad" => {
                props["value"] = json!([10., -20.]);
                props["binding"] = json!("x+y");
                props["metadata"] = json!({"pmKit":{"minX":-100.,"maxX":100.,"minY":-100.,"maxY":100.}});
            }
            "gradient-bar" => {
                props["value"] = json!(40.);
                props["binding"] = json!("midpoint");
                props["metadata"] = json!({"pmKit":{"start":"#000000","end":"#ffffff","min":1.,"max":99.}});
            }
            "ramp-editor" => {
                props["value"] = json!([
                    {"position":0.,"color":[0.,0.,0.,1.]},
                    {"position":1.,"color":[1.,1.,1.,1.]},
                ]);
                props["binding"] = json!("stops");
                props["metadata"] = json!({"pmKit":{"blend":0,"picked":0}});
            }
            _ => {}
        }
        ops.extend(node_ops(2 + i as u64, 1, primitive, props, &[]));
    }
    let (view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    for name in names {
        assert!(
            vcx.debug_bounds(Box::leak(name.clone().into_boxed_str()))
                .is_some(),
            "{name} rendered no element"
        );
    }
    assert!(view.read_with(&vcx, |v, _| v.renders) > 0);
}
#[gpui::test]
fn cached_panel_does_not_rerender_for_a_parent_frame(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let ops = node_ops(1, 0, "div", json!({"style":{"width":60,"height":60}}), &[]);
    let surface = synthetic(&rig, ops);
    let runtime = rig.runtime.clone();
    let (root, vcx) = cx.add_window_view(|window, cx| {
        let child = cx
            .new(|cx| SurfaceView::new(runtime, surface, tokens(), Default::default(), window, cx));
        Host { child }
    });
    let mut vcx = vcx.clone();
    vcx.run_until_parked();
    let child = root.read_with(&vcx, |r, _| r.child.clone());
    let first = child.read_with(&vcx, |v, _| v.renders);
    assert!(first > 0);
    for _ in 0..8 {
        root.update(&mut vcx, |_, cx| cx.notify());
        vcx.run_until_parked();
    }
    assert_eq!(child.read_with(&vcx, |v, _| v.renders), first);
    child.update(&mut vcx, |_, cx| cx.notify());
    vcx.run_until_parked();
    assert_eq!(child.read_with(&vcx, |v, _| v.renders), first + 1);
}
/// A wheel step on a panel's scroller (PM-311) moves its rows without the
/// panel rendering again: the pointer lands on the row drawn under it, a step
/// past what was recorded renders, and the panel renders once the steps stop.
#[gpui::test]
fn a_wheel_step_moves_the_rows_without_rendering_the_panel(cx: &mut TestAppContext) {
    wheel_steps(cx, pm_builtins::PROJECT_PANEL, true);
}
/// Elsewhere a step draws the panel again (its hover and controls follow
/// the content at once: PM-389, PM-390).
#[gpui::test]
fn outside_the_project_panel_a_wheel_step_draws_the_panel_again(cx: &mut TestAppContext) {
    wheel_steps(cx, "fxbrowser", false);
}
fn wheel_steps(cx: &mut TestAppContext, panel: &str, layer: bool) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(
        1,
        0,
        "scroll",
        json!({"style":{"width":100,"height":100}}),
        &[],
    );
    for i in 0..20u64 {
        ops.extend(node_ops(
            2 + i,
            1,
            "div",
            json!({"id": format!("row-{i}"), "style":{"width":100,"height":20,"flexShrink":0}}),
            &["pointerdown"],
        ));
    }
    let mut surface = synthetic(&rig, ops);
    surface.panel = panel.into();
    let runtime = rig.runtime.clone();
    cx.executor().allow_parking();
    let (root, vcx) = cx.add_window_view(|window, cx| {
        let child = cx
            .new(|cx| SurfaceView::new(runtime, surface, tokens(), Default::default(), window, cx));
        Slot { child }
    });
    let mut vcx = vcx.clone();
    vcx.run_until_parked();
    let view = root.read_with(&vcx, |r, _| r.child.clone());
    let row = |vcx: &mut VisualTestContext, i: u64| bounds(vcx, &format!("row-{i}")).origin.y;
    let top = row(&mut vcx, 0);
    let at = point(px(50.), top + px(55.));
    vcx.simulate_mouse_move(at, None, Modifiers::none());
    vcx.run_until_parked();
    let rendered = view.read_with(&vcx, |v, _| v.renders);
    let wheel = |vcx: &mut VisualTestContext, dy: f32| {
        vcx.simulate_event(ScrollWheelEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            ..Default::default()
        });
        vcx.run_until_parked();
    };
    wheel(&mut vcx, -30.);
    if !layer {
        assert!(view.read_with(&vcx, |v, _| v.renders) > rendered);
        assert_eq!(row(&mut vcx, 4), top + px(50.));
        return;
    }
    assert_eq!(view.read_with(&vcx, |v, _| v.renders), rendered);
    // 55 + 30 lands in row 4 (80..100) now.
    events(&view, &mut vcx);
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(events(&view, &mut vcx), vec![(6, "pointerdown".to_owned())]);
    // Another step, then the steps stop: the panel renders once, its rows
    // where they were shown.
    vcx.executor().advance_clock(std::time::Duration::from_millis(400));
    vcx.run_until_parked();
    let rendered = view.read_with(&vcx, |v, _| v.renders);
    wheel(&mut vcx, -20.);
    assert_eq!(view.read_with(&vcx, |v, _| v.renders), rendered);
    vcx.executor().advance_clock(std::time::Duration::from_millis(400));
    vcx.run_until_parked();
    assert_eq!(view.read_with(&vcx, |v, _| v.renders), rendered + 1);
    assert_eq!(row(&mut vcx, 4), top + px(30.));
    // A step past what was recorded (one height each way) renders at once.
    let rendered = view.read_with(&vcx, |v, _| v.renders);
    wheel(&mut vcx, -150.);
    assert_eq!(view.read_with(&vcx, |v, _| v.renders), rendered + 1);
    assert_eq!(row(&mut vcx, 10), top + px(200. - 200.));
}
/// A panel in a 100 pt slot, as a dock gives one.
/// PM-387: a list built while its slot was short asks for the rows that show
/// once the slot grows (its page held only the rows of the short slot).
#[gpui::test]
fn a_list_that_grows_taller_asks_for_the_rows_that_now_show(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let ops = node_ops(
        1,
        0,
        "virtual-list",
        json!({"count": 100, "range": [0, 2], "itemSize": 20, "style": {"width": 100}}),
        &["rangechange"],
    );
    let surface = synthetic(&rig, ops);
    let runtime = rig.runtime.clone();
    cx.executor().allow_parking();
    let (root, vcx) = cx.add_window_view(|window, cx| {
        let child = cx
            .new(|cx| SurfaceView::new(runtime, surface, tokens(), Default::default(), window, cx));
        Tall { child, height: 40. }
    });
    let mut vcx = vcx.clone();
    vcx.run_until_parked();
    let view = root.read_with(&vcx, |r, _| r.child.clone());
    let last_range = |vcx: &mut VisualTestContext| {
        view.update(vcx, |v, _| {
            v.log
                .iter()
                .rev()
                .find(|(_, e, _)| e == "rangechange")
                .and_then(|(_, _, d)| d.range)
        })
    };
    assert_eq!(last_range(&mut vcx), Some((0, 2)));
    root.update(&mut vcx, |r, cx| {
        r.height = 200.;
        cx.notify();
    });
    vcx.run_until_parked();
    assert_eq!(last_range(&mut vcx), Some((0, 10)));
}
/// PM-743: a list given more rows in a slot that keeps its size
/// (effects added in Effect Controls) asks for the rows that now show. It
/// asked only when it scrolled or its size changed, so the panel kept its
/// old window and drew nothing more until it was scrolled.
#[gpui::test]
fn a_list_given_more_rows_asks_for_the_rows_that_now_show(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let list = |count: u64| json!({"count": count, "range": [0, 2], "itemSize": 20, "style": {"width": 100, "height": 200}});
    let mut surface = Surface::default();
    surface
        .apply(Commit {
            base_revision: 0,
            ops: node_ops(1, 0, "virtual-list", list(2), &["rangechange"]),
        })
        .unwrap();
    let first = Publication {
        panel: "timeline".into(),
        generation: 1,
        surface: Arc::new(surface.clone()),
    };
    let runtime = rig.runtime.clone();
    cx.executor().allow_parking();
    let (root, vcx) = cx.add_window_view(|window, cx| {
        let child =
            cx.new(|cx| SurfaceView::new(runtime, first, tokens(), Default::default(), window, cx));
        Tall {
            child,
            height: 200.,
        }
    });
    let mut vcx = vcx.clone();
    vcx.run_until_parked();
    let view = root.read_with(&vcx, |r, _| r.child.clone());
    let last_range = |vcx: &mut VisualTestContext| {
        view.update(vcx, |v, _| {
            v.log
                .iter()
                .rev()
                .find(|(_, e, _)| e == "rangechange")
                .and_then(|(_, _, d)| d.range)
        })
    };
    assert_eq!(last_range(&mut vcx), Some((0, 2)), "both rows show");
    // Eight more rows, the list's size the same: the window it has is the
    // two rows it held.
    surface
        .apply(Commit {
            base_revision: surface.revision(),
            ops: vec![Op::SetProps {
                id: 1,
                patch: list(10).as_object().unwrap().clone(),
            }],
        })
        .unwrap();
    let next = Publication {
        panel: "timeline".into(),
        generation: 1,
        surface: Arc::new(surface),
    };
    view.update(&mut vcx, |v, cx| v.publish(next, cx));
    vcx.run_until_parked();
    assert_eq!(
        last_range(&mut vcx),
        Some((0, 10)),
        "it asks for the ten that show"
    );
}
/// PM-447: the Project panel's grid takes its width even when its list was
/// published again after the tree the window drew (a page, a rename, an
/// import republish it while a project lands). The width goes to the
/// current tree; sent to the older one it was refused and never sent again,
/// and the grid stayed one column of rows under a lit Grid toggle.
#[gpui::test]
fn the_project_grid_hears_its_width_from_a_list_published_again(cx: &mut TestAppContext) {
    let project = |first: &str| {
        let assets = (0..12)
            .map(|i| {
                let name = if i == 0 {
                    first.to_owned()
                } else {
                    format!("Clip {i}")
                };
                format!(r#""a{i}":{{"id":"a{i}","kind":"video","dur":10,"name":"{name}"}}"#)
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r##"{{"id":"integration","name":"Media","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{{{assets}}},"comps":{{}},"layers":[]}}"##
        )
    };
    let rig = rig_project("assets", &project("Clip 0"));
    let rows = |p: &Publication| {
        p.surface
            .nodes()
            .values()
            .find(|n| n.r#type == "virtual-list")
            .and_then(|n| n.props.get("count"))
            .and_then(Value::as_u64)
    };
    // The project was left in the grid: the host says so when asked.
    let older = std::cell::RefCell::new(publication(&rig));
    settle(cx, |_| {
        for request in rig.runtime.take_platform_requests() {
            assert_eq!(request.operation, "project.view");
            rig.runtime.platform_reply(request.id, Ok(json!("grid")));
        }
        let _ = rig.runtime.publish();
        for p in rig.runtime.take_publications() {
            older.replace(p);
        }
        rows(&older.borrow()) == Some(13)
    });
    let older = older.into_inner();
    // Before its width, the grid is one column: a row for each item (the
    // twelve clips and the composition).
    let items = rows(&older).expect("the media list");
    assert_eq!(items, 13);
    // A clip is renamed: the panel publishes its list again before the
    // window has drawn the older tree.
    let published = rig.kernel.published(PROJECT).unwrap();
    rig.kernel
        .call(
            PROJECT,
            pm_kernel::Request::new(
                pm_kernel::Caller::native(),
                pm_kernel::Call::Restore {
                    project: pm_model::json::parse(&project("Renamed")).unwrap(),
                    label: "Rename".into(),
                    fonts: None,
                    expected_revision: published.revision(),
                    expected_document: published.snapshot.doc_id,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    for (_, ticket) in rig.runtime.publish() {
        let ticket = ticket.unwrap();
        while ticket.try_take().is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let newer = std::cell::RefCell::new(vec![]);
    settle(cx, |_| {
        newer.borrow_mut().extend(rig.runtime.take_publications());
        newer.borrow().iter().any(|p| {
            p.surface
                .nodes()
                .values()
                .any(|n| n.text.contains("Renamed") || format!("{:?}", n.props).contains("Renamed"))
        })
    });
    let (view, mut vcx) = window(cx, &rig, older, Default::default());
    vcx.run_until_parked();
    for p in newer.into_inner() {
        view.update(&mut vcx, |v, cx| v.publish(p, cx));
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        vcx.run_until_parked();
        let _ = rig.runtime.publish();
        for p in rig.runtime.take_publications() {
            view.update(&mut vcx, |v, cx| v.publish(p, cx));
        }
        let count = view.read_with(&vcx, |v, _| rows(&v.publication));
        if count.is_some_and(|c| c < items) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the grid never heard its width: {count:?} rows of one column"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
/// A slot whose height the test sets.
struct Tall {
    child: Entity<SurfaceView>,
    height: f32,
}
impl Render for Tall {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(100.)).h(px(self.height)).flex().flex_col().child(
            self.child
                .clone()
                .cached(StyleRefinement::default().w(px(100.)).h(px(self.height))),
        )
    }
}
struct Slot {
    child: Entity<SurfaceView>,
}
impl Render for Slot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size(px(100.)).child(
            self.child
                .clone()
                .cached(StyleRefinement::default().size(px(100.))),
        )
    }
}
struct Host {
    child: Entity<SurfaceView>,
}
impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(
            self.child
                .clone()
                .cached(StyleRefinement::default().size_full()),
        )
    }
}
/// A real Timeline click travels GPUI -> host -> V8 -> kernel; undo reverts it.
#[gpui::test]
fn a_real_control_click_edits_the_document_and_undo_reverts(cx: &mut TestAppContext) {
    let rig = rig("timeline", 2);
    let first = publication(&rig);
    let (view, mut vcx) = window(cx, &rig, first, Default::default());
    vcx.run_until_parked();
    // A layer row's Visibility switch (always on the row).
    let id = view.read_with(&vcx, |v, _| v.semantic_id_starting("timeline:visibility:"));
    let name = id.unwrap();
    let at = bounds(&mut vcx, &name).center();
    // Every layer shows; the click hides the row's layer.
    let visible = |kernel: &pm_kernel::KernelHandle| {
        let p = kernel.published(PROJECT).unwrap();
        pm_kernel::model::list_layers(p.snapshot.root().unwrap(), None)
            .iter()
            .all(|l| l.visible)
    };
    assert!(visible(&rig.kernel));
    vcx.simulate_click(at, Modifiers::none());
    let check = rig.kernel.clone();
    settle(cx, move |_| !visible(&check));
    rig.kernel
        .call(
            PROJECT,
            pm_kernel::Request::new(
                pm_kernel::Caller::native(),
                pm_kernel::Call::History(pm_kernel::HistoryCall::Undo),
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    assert!(visible(&rig.kernel));
}
/// Layers | Tracks keeps one control across a switch (w201): the same node,
/// lease and options (`reconcile` would make a new AppKit control otherwise).
#[gpui::test]
fn the_timeline_mode_switch_keeps_its_control_across_a_choice(
    cx: &mut TestAppContext,
) {
    let rig = rig("timeline", 1);
    let first = publication(&rig);
    let (view, mut vcx) = window(cx, &rig, first, Default::default());
    vcx.run_until_parked();
    let key = view.read_with(&vcx, |v, _| v.control_key("timeline:mode"));
    assert!(key.is_some(), "the mode switch is a kit control");
    let tracks = view
        .read_with(&vcx, |v, _| {
            v.semantic_ids()
                .into_iter()
                .find(|id| id.ends_with(":Tracks"))
        })
        .expect("the Tracks segment");
    // The mode each publication's switch shows.
    let checked = |p: &Publication| {
        let surface = &p.surface;
        let switch = surface
            .nodes()
            .values()
            .find(|n| n.props.get("id") == Some(&json!("timeline:mode")))?;
        switch.children.iter().find_map(|id| {
            let segment = surface.node(*id)?;
            (segment.props.get("aria-checked") == Some(&json!(true)))
                .then(|| segment.props["label"].as_str().unwrap_or("").to_owned())
        })
    };
    view.update(&mut vcx, |v, cx| v.click_semantic(&tracks, cx));
    let shown = std::cell::RefCell::new(vec![]);
    settle(cx, |_| {
        let mut context = vcx.clone();
        for p in rig.runtime.take_publications() {
            shown.borrow_mut().extend(checked(&p));
            view.update(&mut context, |v, cx| v.publish(p, cx));
        }
        shown.borrow().last().is_some_and(|m| m == "Tracks")
    });
    vcx.run_until_parked();
    assert_eq!(
        view.read_with(&vcx, |v, _| v.control_key("timeline:mode")),
        key
    );
}
/// A press on the Gradient Ramp's bar places a stop in the colour it lands on
/// and the same drag moves it, as one undo step; a drag away takes it off.
#[gpui::test]
fn a_ramp_stop_is_placed_dragged_and_pulled_off(cx: &mut TestAppContext) {
    let mut project: Value = serde_json::from_str(&project_json(1)).unwrap();
    let ch = |v: Value| json!({"v": v, "kf": []});
    project["layers"][0]["fx"] = json!([{
        "id": "ramp", "type": "gradient", "version": 4, "on": true, "open": true,
        "p": {
            "stops": ch(json!([
                {"position": 0, "color": [0, 0, 0, 1]},
                {"position": 1, "color": [1, 1, 1, 1]},
            ])),
            "blend": ch(json!(1)),
        }
    }]);
    let rig = rig_project("layer-effects", &project.to_string());
    let first = select_overlap_layer(&rig);
    let editor = |p: &Publication| {
        let node = p.surface.nodes().values().find(|n| Component::of(n) == Some(Component::RampEditor));
        node.unwrap().props["id"].as_str().unwrap().to_owned()
    };
    let name = editor(&first);
    let (view, mut vcx) = window(cx, &rig, first, Default::default());
    vcx.run_until_parked();
    let kernel = rig.kernel.clone();
    let stops = move || {
        let root = kernel.published(PROJECT).unwrap().snapshot.root().unwrap().to_value();
        let root: Value =
            serde_json::from_str(&pm_model::json::to_canonical_string(&root)).unwrap();
        // Opening moves the layers into their composition.
        fn find(v: &Value) -> Option<&Value> {
            match v {
                Value::Object(o) => o.get("stops").or_else(|| o.values().find_map(find)),
                Value::Array(list) => list.iter().find_map(find),
                _ => None,
            }
        }
        pm_fx_defs::handles::validate_stops(&find(&root).unwrap()["v"]).unwrap()
    };
    let b = bounds(&mut vcx, &name);
    let at = point(b.center().x, b.top() + px(6.));
    let tenth = b.size.width.as_f32() / 10.;
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    let placed = stops.clone();
    settle(cx, move |_| placed().len() == 3);
    let grey = stops()[1].color[0];
    assert!((grey - 0.5).abs() < 0.01, "placed in the ramp's own colour: {grey}");
    for step in 1..=4 {
        let to = at + point(px(tenth * step as f32 / 2.), px(0.));
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        settle(cx, |_| false_after(10));
    }
    vcx.simulate_mouse_up(at + point(px(tenth * 2.), px(0.)), MouseButton::Left, Modifiers::none());
    let check = rig.kernel.clone();
    settle(cx, move |_| check.published(PROJECT).unwrap().history.can_undo);
    assert!(view.read_with(&vcx, |v, _| v.error.clone()).is_none());
    let moved = stops();
    assert!((0.68..0.75).contains(&moved[1].position), "{moved:?}");
    assert!((moved[1].color[0] - grey).abs() < 1e-9, "a moved stop keeps its colour");
    // Pull it off again.
    let next = select_overlap_layer(&rig);
    assert_eq!(editor(&next), name);
    view.update(&mut vcx, |v, cx| v.publish(next, cx));
    settle(cx, |cx| !view.read_with(cx, |v, _| v.compiling()));
    vcx.run_until_parked();
    let ramp = b.size.width - px(15.);
    let on = point(b.left() + px(7.5) + ramp * moved[1].position as f32, b.bottom() - px(6.));
    vcx.simulate_mouse_down(on, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(on + point(px(0.), px(30.)), MouseButton::Left, Modifiers::none());
    settle(cx, |_| false_after(10));
    vcx.simulate_mouse_move(on + point(px(0.), px(90.)), MouseButton::Left, Modifiers::none());
    let gone = stops.clone();
    settle(cx, move |_| gone().len() == 2);
    vcx.simulate_mouse_up(on + point(px(0.), px(90.)), MouseButton::Left, Modifiers::none());
    settle(cx, |_| false_after(20));
    let undo = || {
        let call = pm_kernel::Call::History(pm_kernel::HistoryCall::Undo);
        let request = pm_kernel::Request::new(pm_kernel::Caller::native(), call);
        rig.kernel.call(PROJECT, request).wait().unwrap().unwrap();
    };
    undo();
    assert_eq!(stops(), moved, "the pull was one undo step");
    undo();
    assert_eq!(stops().len(), 2, "placing and moving were one undo step");
    assert!(!rig.kernel.published(PROJECT).unwrap().history.can_undo);
}
/// Dragging a real Properties number field writes through one kernel gesture.
#[gpui::test]
fn dragging_a_number_field_scrubs_as_one_undo_step(cx: &mut TestAppContext) {
    let rig = rig("inspector", 1);
    rig.kernel
        .call(
            PROJECT,
            pm_kernel::Request::new(
                pm_kernel::Caller::native(),
                pm_kernel::SelectionCall::Layers {
                    ids: vec!["l0".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    for (_, ticket) in rig.runtime.publish() {
        let ticket = ticket.unwrap();
        while ticket.try_take().is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let first = publication(&rig);
    let (view, mut vcx) = window(cx, &rig, first, Default::default());
    vcx.run_until_parked();
    let name = view
        .read_with(&vcx, |v, _| v.first_number())
        .expect("a bound number field");
    let at = bounds(&mut vcx, &name).center();
    let opacity = |rig: &Rig| rig.kernel.published(PROJECT).unwrap().revision();
    let start = opacity(&rig);
    let history = |rig: &Rig| rig.kernel.published(PROJECT).unwrap().history.can_undo;
    assert!(!history(&rig));
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    for step in 1..=5 {
        vcx.simulate_mouse_move(
            at + point(px(step as f32 * 8.), px(0.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        settle(cx, |_| false_after(10));
    }
    vcx.simulate_mouse_up(
        at + point(px(40.), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    let check = rig.kernel.clone();
    settle(cx, move |_| {
        check.published(PROJECT).unwrap().history.can_undo
    });
    assert!(view.read_with(&vcx, |v, _| v.error.clone()).is_none());
    assert!(opacity(&rig) > start);
    let root = rig.kernel.published(PROJECT).unwrap();
    let edited = root.snapshot.root().unwrap().to_value();
    rig.kernel
        .call(
            PROJECT,
            pm_kernel::Request::new(
                pm_kernel::Caller::native(),
                pm_kernel::Call::History(pm_kernel::HistoryCall::Undo),
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let p = rig.kernel.published(PROJECT).unwrap();
    assert_ne!(p.snapshot.root().unwrap().to_value(), edited);
    assert!(!p.history.can_undo, "the whole scrub was one undo step");
}
#[gpui::test]
fn right_click_cancels_a_number_scrub_without_undo_or_a_click(cx: &mut TestAppContext) {
    let rig = rig("inspector", 1);
    rig.kernel
        .call(
            PROJECT,
            pm_kernel::Request::new(
                pm_kernel::Caller::native(),
                pm_kernel::SelectionCall::Layers {
                    ids: vec!["l0".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    for (_, ticket) in rig.runtime.publish() {
        let ticket = ticket.unwrap();
        while ticket.try_take().is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let (view, mut vcx) = window(cx, &rig, publication(&rig), Default::default());
    vcx.run_until_parked();
    let name = view.read_with(&vcx, |v, _| v.first_number()).unwrap();
    let field = bounds(&mut vcx, &name);
    let at = field.center();
    let far = at + point(px(-80.), field.size.height + px(25.));
    let before = rig.kernel.published(PROJECT).unwrap().snapshot.root().unwrap().to_value();
    let none = Modifiers::none();
    vcx.simulate_mouse_down(at, MouseButton::Left, none);
    vcx.simulate_mouse_move(far, MouseButton::Left, none);
    let kernel = rig.kernel.clone();
    let original = before.clone();
    settle(cx, move |_| {
        let published = kernel.published(PROJECT).unwrap();
        published.entry.is_some() && published.snapshot.root().unwrap().to_value() != original
    });
    let live = rig.kernel.published(PROJECT).unwrap();
    assert!(live.snapshot.root().unwrap().to_value() != before);
    vcx.simulate_mouse_down(far, MouseButton::Right, none);
    vcx.simulate_mouse_up(far, MouseButton::Right, none);
    vcx.simulate_mouse_move(at, MouseButton::Left, none);
    vcx.simulate_mouse_up(at, MouseButton::Left, none);
    let kernel = rig.kernel.clone();
    settle(cx, move |_| kernel.published(PROJECT).unwrap().entry.is_none());
    let after = rig.kernel.published(PROJECT).unwrap();
    assert_eq!(after.snapshot.root().unwrap().to_value(), before);
    assert!(after.entry.is_none());
    assert!(!after.history.can_undo);
    view.read_with(&vcx, |v, _| {
        assert!(!v.scrubbing());
        assert!(!v.number_edit_requested(&name));
        assert!(!v.log.iter().any(|(_, event, _)| event == "contextmenu" || event == "click"));
    });
}

/// Headless input: panel handoff, phase filtering and one kernel undo.
#[gpui::test]
fn horizontal_wheel_scrub_is_one_undo_and_ignores_momentum(cx: &mut TestAppContext) {
    wheel_scrub_scenario(cx, false);
}
#[gpui::test]
fn horizontal_wheel_scrub_adds_an_animated_key(cx: &mut TestAppContext) {
    wheel_scrub_scenario(cx, true);
}
fn wheel_scrub_scenario(cx: &mut TestAppContext, animated: bool) {
    let mut project: Value = serde_json::from_str(&project_json(1)).unwrap();
    if animated {
        project["layers"][0]["p"]["opacity"]["kf"] = json!([{"i":"existing","t":1,"v":100}]);
    }
    let rig = rig_project("inspector", &project.to_string());
    rig.kernel
        .call(
            PROJECT,
            pm_kernel::Request::new(
                pm_kernel::Caller::native(),
                pm_kernel::SelectionCall::Layers {
                    ids: vec!["l0".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    for (_, ticket) in rig.runtime.publish() {
        let ticket = ticket.unwrap();
        while ticket.try_take().is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let first = publication(&rig);
    let (view, mut vcx) = window(cx, &rig, first, Default::default());
    vcx.run_until_parked();
    let name = view
        .read_with(&vcx, |v, _| v.number_containing("opacity"))
        .unwrap();
    let n = view.read_with(&vcx, |v, _| v.numeric_facts(&name));
    let at = bounds(&mut vcx, &name).center();
    let before = rig
        .kernel
        .published(PROJECT)
        .unwrap()
        .snapshot
        .root()
        .unwrap()
        .to_value();
    let wheel = |vcx: &mut VisualTestContext, x: f32, y: f32, phase| {
        vcx.simulate_event(ScrollWheelEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(x), px(y))),
            touch_phase: phase,
            ..Default::default()
        });
    };
    vcx.deactivate_window();
    vcx.run_until_parked();
    wheel(&mut vcx, 24., 0., gpui::TouchPhase::Started);
    wheel(&mut vcx, 24., 0., gpui::TouchPhase::Moved);
    assert_eq!(view.read_with(&vcx, |v, _| v.wheel_reading()), None);
    vcx.update(|window, _| window.activate());
    vcx.run_until_parked();

    wheel(&mut vcx, 0., 24., gpui::TouchPhase::Started);
    assert!(!rig.kernel.published(PROJECT).unwrap().history.can_undo);
    wheel(&mut vcx, 24., 0., gpui::TouchPhase::Started);
    wheel(&mut vcx, 24., 0., gpui::TouchPhase::Moved);
    wheel(&mut vcx, 0., 0., gpui::TouchPhase::Ended);
    wheel(&mut vcx, 500., 0., gpui::TouchPhase::Moved);
    let expected = (n.value - 48. * 0.25 * n.step * n.speed).clamp(n.min, n.max);
    assert_eq!(
        view.read_with(&vcx, |v, _| v.wheel_reading()),
        Some((expected * 10_000.).round() / 10_000.)
    );
    vcx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(301));
    let check = rig.kernel.clone();
    settle(cx, move |_| {
        check.published(PROJECT).unwrap().history.can_undo
    });
    assert!(view.read_with(&vcx, |v, _| v.error.clone()).is_none());
    if animated {
        let p = rig.kernel.published(PROJECT).unwrap();
        let root = p.snapshot.root().unwrap();
        let at = pm_kernel::model::find_layer(root, "l0").unwrap();
        let layer = pm_kernel::model::layer_at(root, &at).unwrap().to_value();
        let keys = layer
            .get("p")
            .and_then(|p| p.get("opacity"))
            .and_then(|p| p.get("kf"))
            .and_then(pm_model::Value::as_array)
            .unwrap();
        assert_eq!(keys.len(), 2, "scrubbing adds a key at the playhead");
        assert!(
            keys.iter()
                .any(|k| k.get("t").and_then(pm_model::Value::as_f64) == Some(0.)
                    && k.get("v").and_then(pm_model::Value::as_f64) == Some(expected))
        );
    }
    rig.kernel
        .call(
            PROJECT,
            pm_kernel::Request::new(
                pm_kernel::Caller::native(),
                pm_kernel::Call::History(pm_kernel::HistoryCall::Undo),
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let after = rig.kernel.published(PROJECT).unwrap();
    assert_eq!(after.snapshot.root().unwrap().to_value(), before);
    assert!(!after.history.can_undo);
}
/// PM-698 review: Escape during a horizontal wheel scrub, before any step
/// reached the view, shows the number it started from. The rollback's tree
/// is the one already shown (not published again), so nothing else would.
#[gpui::test]
fn a_cancelled_wheel_scrub_shows_the_number_it_started_from(cx: &mut TestAppContext) {
    let rig = rig_project("inspector", &project_json(1));
    rig.kernel
        .call(
            PROJECT,
            pm_kernel::Request::new(
                pm_kernel::Caller::native(),
                pm_kernel::SelectionCall::Layers {
                    ids: vec!["l0".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    for (_, ticket) in rig.runtime.publish() {
        let ticket = ticket.unwrap();
        while ticket.try_take().is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let first = publication(&rig);
    let (view, mut vcx) = window(cx, &rig, first, Default::default());
    vcx.update(|window, _| window.activate());
    vcx.run_until_parked();
    let name = view
        .read_with(&vcx, |v, _| v.number_containing("opacity"))
        .unwrap();
    let start = view.read_with(&vcx, |v, _| v.shown_number(&name));
    let at = bounds(&mut vcx, &name).center();
    let before = rig
        .kernel
        .published(PROJECT)
        .unwrap()
        .snapshot
        .root()
        .unwrap()
        .to_value();
    for phase in [gpui::TouchPhase::Started, gpui::TouchPhase::Moved] {
        vcx.simulate_event(ScrollWheelEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(24.), px(0.))),
            touch_phase: phase,
            ..Default::default()
        });
    }
    let preview = view.read_with(&vcx, |v, _| v.wheel_reading()).unwrap();
    assert_ne!(preview, start);
    // Escape before the panel's tree for any step reached the view.
    let _ = rig.runtime.take_publications();
    view.update(&mut vcx, |v, cx| assert!(v.cancel_gesture(cx)));
    let check = rig.kernel.clone();
    settle(cx, move |_| {
        check.published(PROJECT).unwrap().snapshot.root().unwrap().to_value() == before
    });
    // The view takes what the panel publishes from here (as the app does).
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        for p in rig.runtime.take_publications() {
            view.update(&mut vcx, |v, cx| v.publish(p, cx));
        }
        vcx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(view.read_with(&vcx, |v, _| v.shown_number(&name)), start);
    assert!(!rig.kernel.published(PROJECT).unwrap().history.can_undo);
}
/// Timeline's expanded rows mount exactly the same field, with a real lease.
#[gpui::test]
fn timeline_value_drag_is_one_undo_and_click_opens_text(cx: &mut TestAppContext) {
    let mut project: serde_json::Value = serde_json::from_str(&project_json(1)).unwrap();
    project["layers"][0]["p"]["opacity"]["kf"] =
        serde_json::json!([{"i":"opacity0","t":0,"v":100}]);
    let rig = rig_project("timeline", &project.to_string());
    let first = publication(&rig);
    let (view, mut vcx) = window(cx, &rig, first, Default::default());
    vcx.run_until_parked();
    let disclosure = view
        .read_with(&vcx, |v, _| v.semantic_id_starting("timeline:disclosure:"))
        .unwrap();
    view.update(&mut vcx, |v, cx| v.click_semantic(&disclosure, cx));
    settle(cx, |_| {
        let mut context = vcx.clone();
        for p in rig.runtime.take_publications() {
            view.update(&mut context, |v, cx| v.publish(p, cx));
        }
        view.read_with(&context, |v, _| v.first_number().is_some())
    });
    vcx.run_until_parked();
    let name = view
        .read_with(&vcx, |v, _| v.first_number())
        .expect("timeline uses shared numeric field");
    let at = bounds(&mut vcx, &name).center();
    let before = rig
        .kernel
        .published(PROJECT)
        .unwrap()
        .snapshot
        .root()
        .unwrap()
        .to_value();
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(at + point(px(-1.), px(8.)), MouseButton::Left, Modifiers::none());
    assert_eq!(view.read_with(&vcx, |v, _| v.wheel_reading()), None);
    let mut last = 100.;
    for (x, y, modifiers) in [
        (-8., 10., Modifiers::none()),
        (-8., -4., Modifiers { shift: true, ..Modifiers::none() }),
        (-12., 2., Modifiers { shift: true, ..Modifiers::none() }),
        (-12., 9., Modifiers { alt: true, ..Modifiers::none() }),
        (-32., 0., Modifiers { alt: true, ..Modifiers::none() }),
    ] {
        vcx.simulate_mouse_move(at + point(px(x), px(y)), MouseButton::Left, modifiers);
        let shown = view.read_with(&vcx, |v, _| v.wheel_reading()).unwrap();
        if x == -8. && modifiers.shift || x == -12. && modifiers.alt {
            assert_eq!(shown, last, "switching speed in place keeps the live value");
        } else {
            assert!(shown < last, "each horizontal step lowers the value");
        }
        last = shown;
    }
    vcx.simulate_keystrokes("escape");
    assert!(!view.read_with(&vcx, |v, _| v.scrubbing()));
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    settle(cx, |_| view.read_with(&vcx, |v, _| v.wheel_reading()).is_none());
    let restored = rig.kernel.published(PROJECT).unwrap();
    assert_eq!(restored.snapshot.root().unwrap().to_value(), before);
    assert!(!restored.history.can_undo);

    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(at + point(px(-32.), px(0.)), MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(
        at + point(px(-32.), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    let check = rig.kernel.clone();
    settle(cx, move |_| {
        check.published(PROJECT).unwrap().history.can_undo
    });
    assert_ne!(
        rig.kernel
            .published(PROJECT)
            .unwrap()
            .snapshot
            .root()
            .unwrap()
            .to_value(),
        before
    );
    assert!(view.read_with(&vcx, |v, _| v.error.clone()).is_none());
    rig.kernel
        .call(
            PROJECT,
            pm_kernel::Request::new(
                pm_kernel::Caller::native(),
                pm_kernel::Call::History(pm_kernel::HistoryCall::Undo),
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let p = rig.kernel.published(PROJECT).unwrap();
    assert_eq!(p.snapshot.root().unwrap().to_value(), before);
    assert!(!p.history.can_undo);
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(at + point(px(2.), px(0.)), MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert!(
        view.read_with(&vcx, |v, _| v.number_edit_requested(&name)),
        "a click opens the native text editor"
    );
}
/// A scrub whose release never reaches the window (AppKit delivered it
/// elsewhere, owner feedback W4/W5) ends at the next move with the button
/// up, as one Undo step, and stops holding the window's pointer moves.
#[gpui::test]
fn a_scrub_whose_release_is_lost_ends_on_the_next_move(cx: &mut TestAppContext) {
    let rig = rig("inspector", 1);
    rig.kernel
        .call(
            PROJECT,
            pm_kernel::Request::new(
                pm_kernel::Caller::native(),
                pm_kernel::SelectionCall::Layers {
                    ids: vec!["l0".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    for (_, ticket) in rig.runtime.publish() {
        let ticket = ticket.unwrap();
        while ticket.try_take().is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let first = publication(&rig);
    let (view, mut vcx) = window(cx, &rig, first, Default::default());
    vcx.run_until_parked();
    let name = view
        .read_with(&vcx, |v, _| v.first_number())
        .expect("a bound number field");
    let at = bounds(&mut vcx, &name).center();
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    for step in 1..=5 {
        vcx.simulate_mouse_move(
            at + point(px(step as f32 * 8.), px(0.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        settle(cx, |_| false_after(10));
    }
    assert!(view.read_with(&vcx, |v, _| v.scrubbing()));
    // No release; the pointer moves on with the button up.
    vcx.simulate_mouse_move(at + point(px(60.), px(20.)), None, Modifiers::none());
    assert!(
        !view.read_with(&vcx, |v, _| v.scrubbing()),
        "the scrub ended"
    );
    let check = rig.kernel.clone();
    settle(cx, move |_| {
        check.published(PROJECT).unwrap().history.can_undo
    });
    assert!(rig.kernel.published(PROJECT).unwrap().history.can_undo);
    // Again, and this time the next thing is a press elsewhere: the stale
    // scrub ends before that press is handled.
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    for step in 1..=3 {
        vcx.simulate_mouse_move(
            at + point(px(step as f32 * 8.), px(0.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        settle(cx, |_| false_after(10));
    }
    assert!(view.read_with(&vcx, |v, _| v.scrubbing()));
    vcx.simulate_mouse_down(
        at + point(px(0.), px(400.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    assert!(
        !view.read_with(&vcx, |v, _| v.scrubbing()),
        "the next press ended the scrub"
    );
}
fn false_after(ms: u64) -> bool {
    std::thread::sleep(Duration::from_millis(ms));
    true
}
/// Project rows and effect rows open their menus from this press.
#[gpui::test]
fn a_secondary_press_reaches_pointerdown_with_its_button(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(1, 0, "div", json!({"style":{"width":100,"height":40}}), &[]);
    ops.extend(node_ops(
        2,
        1,
        "div",
        json!({"id":"target","style":{"width":60,"height":20}}),
        &["pointerdown"],
    ));
    let (view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    let at = bounds(&mut vcx, "target").center();
    vcx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    vcx.run_until_parked();
    let log = view.update(&mut vcx, |v, _| std::mem::take(&mut v.log));
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].1, "pointerdown");
    assert_eq!(log[0].2.button, Some(2));
}
/// E3: a sheet that just opened has nothing focused; its window hands Return
/// and Escape to the panel's root, where the sheet presses its default
/// button or cancels.
#[gpui::test]
fn a_key_the_window_hands_over_reaches_the_panels_root(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let ops = node_ops(
        1,
        0,
        "div",
        json!({"id":"sheet","style":{"width":100,"height":40}}),
        &["keydown"],
    );
    let (view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    for key in ["enter", "escape"] {
        let event = gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        vcx.update(|window, cx| view.update(cx, |v, cx| v.root_key_down(&event, window, cx)));
    }
    vcx.run_until_parked();
    let log = view.update(&mut vcx, |v, _| std::mem::take(&mut v.log));
    let keys: Vec<_> = log
        .iter()
        .map(|(id, e, d)| (*id, e.clone(), d.key.clone()))
        .collect();
    assert_eq!(
        keys,
        [
            (1, "keydown".to_owned(), Some("Enter".to_owned())),
            (1, "keydown".to_owned(), Some("Escape".to_owned())),
        ]
    );
}
/// U4: a scroller that asks to keep rows keeps them in a body too short for
/// its panel (the body scrolls instead); one that does not may shrink away.
#[gpui::test]
fn a_scroller_keeps_the_rows_its_panel_asks_for_in_a_short_body(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let column = json!({"display":"flex","flexDirection":"column","width":200,"height":60});
    let mut ops = node_ops(1, 0, "div", json!({ "style": column }), &[]);
    ops.extend(node_ops(
        2,
        1,
        "div",
        json!({"style":{"height":50,"flexShrink":0}}),
        &[],
    ));
    ops.extend(node_ops(
        3,
        1,
        "scroll",
        json!({"metadata":{"rowFloor":3}}),
        &[],
    ));
    ops.extend(node_ops(4, 3, "div", json!({"style":{"height":500}}), &[]));
    ops.extend(node_ops(5, 1, "scroll", json!({}), &[]));
    ops.extend(node_ops(6, 5, "div", json!({"style":{"height":500}}), &[]));
    let (_view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    let row = tokens().metrics.row;
    assert_eq!(f32::from(bounds(&mut vcx, "n3").size.height), 3. * row);
    assert!(f32::from(bounds(&mut vcx, "n5").size.height) < row);
}

#[gpui::test]
fn scroll_preserves_authored_min_height_above_smaller_row_floor(cx: &mut TestAppContext) {
    let rig = rig("export", 1);
    let column = json!({"display":"flex","flexDirection":"column","width":420,"height":420});
    let mut ops = node_ops(1, 0, "div", json!({ "style": column }), &[]);
    ops.extend(node_ops(
        2,
        1,
        "div",
        json!({"style":{"height":315,"minHeight":120,"flexShrink":1}}),
        &[],
    ));
    ops.extend(node_ops(
        3,
        1,
        "scroll",
        json!({"metadata":{"rowFloor":2},"style":{"minHeight":120,"maxHeight":440,"flexShrink":1}}),
        &[],
    ));
    ops.extend(node_ops(4, 3, "div", json!({"style":{"height":88}}), &[]));
    let (_view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    assert!(
        f32::from(bounds(&mut vcx, "n3").size.height) >= 120.,
        "scroll minHeight must not be shrunk down to rowFloor: {:?}",
        bounds(&mut vcx, "n3")
    );
}
/// A side panel's body as `panel_body` builds it: a slot that scrolls, the
/// panel as tall as its content and at least the slot.
struct ScrollingBody {
    view: Entity<SurfaceView>,
    scroll: gpui::ScrollHandle,
}
impl Render for ScrollingBody {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui::{InteractiveElement, StatefulInteractiveElement};
        div().w(px(200.)).h(px(60.)).child(
            div()
                .id("body")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child({
                    let content = self.view.read(cx).in_body(60.);
                    self.view.clone().cached(content)
                }),
        )
    }
}
/// U4: a side panel taller than its body grows with its rows (the body then
/// scrolls to them); a panel that fits still fills its body.
#[gpui::test]
fn a_side_panel_taller_than_its_body_gives_the_body_something_to_scroll(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    for (rows, scrolls) in [(3, true), (0, false)] {
        let column = json!({"display":"flex","flexDirection":"column","flexGrow":1});
        let mut ops = node_ops(1, 0, "div", json!({ "style": column }), &[]);
        ops.extend(node_ops(
            2,
            1,
            "div",
            json!({"style":{"height":50,"flexShrink":0}}),
            &[],
        ));
        ops.extend(node_ops(
            3,
            1,
            "scroll",
            json!({"metadata":{"rowFloor":rows}}),
            &[],
        ));
        ops.extend(node_ops(4, 3, "div", json!({"style":{"height":500}}), &[]));
        cx.executor().allow_parking();
        let runtime = rig.runtime.clone();
        let first = synthetic(&rig, ops);
        let scroll = gpui::ScrollHandle::new();
        let handle = scroll.clone();
        let (_, mut vcx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| {
                let mut v =
                    SurfaceView::new(runtime, first, tokens(), Default::default(), window, cx);
                v.grows = true;
                v
            });
            ScrollingBody {
                view,
                scroll: handle,
            }
        });
        vcx.simulate_resize(size(px(400.), px(300.)));
        vcx.run_until_parked();
        // The first frame measures the panel; the next sizes the body by it.
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
        let reach = f32::from(scroll.max_offset().y);
        eprintln!(
            "DEBUG rows={rows} reach={reach} n1={:?} n3={:?}",
            bounds(&mut vcx, "n1"),
            bounds(&mut vcx, "n3")
        );
        if scrolls {
            let row = tokens().metrics.row;
            assert_eq!(reach, 50. + 3. * row - 60., "the rows are within reach");
        } else {
            assert_eq!(reach, 0., "a panel that fits does not scroll");
            // Its list fills what the header leaves.
            assert_eq!(f32::from(bounds(&mut vcx, "n3").size.height), 10.);
        }
    }
}
/// An extension's panel docked in a side column is as tall as its content,
/// as a built-in's is, so the dock's body scrolls to its last button: its
/// inset never shrinks to the slot it was first given.
#[gpui::test]
fn a_docked_extension_panel_gives_its_body_something_to_scroll(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(1, 0, "div", json!({"style":{"display":"flex","flexDirection":"column"}}), &[]);
    ops.extend(node_ops(2, 1, "div", json!({"style":{"height":300,"flexShrink":0}}), &[]));
    ops.extend(node_ops(3, 1, "div", json!({"style":{"height":20,"flexShrink":0}}), &[]));
    cx.executor().allow_parking();
    let runtime = rig.runtime.clone();
    let first = synthetic(&rig, ops);
    let scroll = gpui::ScrollHandle::new();
    let handle = scroll.clone();
    let (_, mut vcx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| {
            let mut v = SurfaceView::new(runtime, first, tokens(), Default::default(), window, cx);
            v.grows = true;
            v.inset_body = true;
            v
        });
        ScrollingBody {
            view,
            scroll: handle,
        }
    });
    vcx.simulate_resize(size(px(400.), px(300.)));
    for _ in 0..3 {
        vcx.run_until_parked();
        vcx.update(|window, _| window.refresh());
    }
    vcx.run_until_parked();
    let inset = tokens().metrics.inset;
    let reach = f32::from(scroll.max_offset().y);
    assert!(
        reach >= 320. + inset - 60. - 0.5,
        "the body reaches the last row: {reach}"
    );
}
/// S3: a real panel and its real V8 worker under the production gate.
#[gpui::test]
fn playback_never_reaches_a_panel_between_its_start_and_end(cx: &mut TestAppContext) {
    let rig = rig("timeline", 2);
    let first = publication(&rig);
    let (view, mut vcx) = window(cx, &rig, first, Default::default());
    vcx.run_until_parked();
    let baseline = view.read_with(&vcx, |v, _| v.renders);
    let mut clock = crate::playback::PanelClock::default();
    let mut deliveries = 0;
    let mut tick = |time: f64, playing: bool, vcx: &mut VisualTestContext| {
        if !clock.due(time, playing) {
            return;
        }
        deliveries += 1;
        rig.runtime
            .update_facts(json!({"time":time,"playing":playing}));
        for (_, ticket) in rig.runtime.publish() {
            let ticket = ticket.unwrap();
            while ticket.try_take().is_none() {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        for p in rig.runtime.take_publications() {
            view.update(vcx, |v, cx| v.publish(p, cx));
        }
        vcx.run_until_parked();
    };
    tick(0., true, &mut vcx);
    let playing = view.read_with(&vcx, |v, _| v.renders);
    for frame in 1..600 {
        tick(frame as f64 / 120., true, &mut vcx);
    }
    assert_eq!(view.read_with(&vcx, |v, _| v.renders), playing);
    tick(5., false, &mut vcx);
    assert!(view.read_with(&vcx, |v, _| v.renders) > playing);
    tick(5.5, false, &mut vcx);
    assert_eq!(deliveries, 3);
    assert!(playing > baseline, "the play button changes once");
}

#[::core::prelude::v1::test]
fn status_nodes_announce_when_they_appear_or_change_never_on_open() {
    use crate::v4_view::status_announcements;
    let mut seen = None;
    let status = |id: u64, text: &str| (id, text.to_owned());
    // Opening state is recorded, not read out.
    assert!(status_announcements(&mut seen, [status(4, "Layer is locked")]).is_empty());
    // Unchanged: silent. Changed or new: announced. Empty: silent.
    assert!(status_announcements(&mut seen, [status(4, "Layer is locked")]).is_empty());
    assert_eq!(
        status_announcements(
            &mut seen,
            [status(4, "Removed marker"), status(9, "2 layers selected")]
        ),
        ["Removed marker", "2 layers selected"]
    );
    assert!(status_announcements(&mut seen, [status(4, "")]).is_empty());
    assert_eq!(
        status_announcements(&mut seen, [status(4, "3 layers selected")]),
        ["3 layers selected"]
    );
}
/// v1's `inspector.focusText(layer)`: asked while another text layer is
/// still selected, Properties waits for the text row bound to that layer
/// (never the other's), and gives up after a moment. The AppKit field's
/// focus and selection need a real window (checked on screen).
#[gpui::test]
fn focus_text_waits_for_the_text_row_of_its_own_layer(cx: &mut TestAppContext) {
    let text = |id: &str, text: &str| {
        format!(
            r##"{{"id":"{id}","type":"text","name":"{id}","from":0,"dur":2,"on":true,"p":{{"opacity":{{"v":100,"kf":[]}},"x":{{"v":10,"kf":[]}},"y":{{"v":20,"kf":[]}},"sx":{{"v":100,"kf":[]}},"sy":{{"v":100,"kf":[]}},"r":{{"v":0,"kf":[]}}}},"d":{{"text":"{text}"}},"fx":[]}},"##
        )
    };
    let project = project_json(1).replace(
        r#""layers":["#,
        &format!(
            r#""layers":[{}{}"#,
            text("t1", "Hello"),
            text("t2", "Other")
        ),
    );
    let rig = rig_project("inspector", &project);
    let select = |id: &str| {
        rig.kernel
            .call(
                PROJECT,
                pm_kernel::Request::new(
                    pm_kernel::Caller::native(),
                    pm_kernel::SelectionCall::Layers {
                        ids: vec![id.into()],
                        add: false,
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        for (_, ticket) in rig.runtime.publish() {
            let ticket = ticket.unwrap();
            while ticket.try_take().is_none() {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    };
    select("t2");
    let first = publication(&rig);
    let (view, mut vcx) = window(cx, &rig, first, Default::default());
    vcx.run_until_parked();
    let row = |view: &Entity<SurfaceView>, vcx: &mut VisualTestContext| {
        view.read_with(vcx, |v, _| v.focus_text_row())
    };
    view.update(&mut vcx, |v, cx| v.focus_text("t1".into(), cx));
    assert_eq!(row(&view, &mut vcx), None, "t2's text row is not t1's");
    select("t1");
    let publish = |view: &Entity<SurfaceView>, vcx: &mut VisualTestContext| {
        for p in rig.runtime.take_publications() {
            view.update(vcx, |v, cx| v.publish(p, cx));
        }
    };
    publish(&view, &mut vcx);
    // Character starts closed: the request opens it, and the row comes with
    // the tree that follows.
    let check = view.clone();
    settle(cx, |cx| {
        rig.runtime.publish();
        for p in rig.runtime.take_publications() {
            check.update(cx, |v, cx| v.publish(p, cx));
        }
        check.read_with(cx, |v, _| {
            v.focus_text_row().is_some()
                || v.semantic_ids().iter().any(|id| id == "value:content.text")
        })
    });
    // Asked and never shown: forgotten after a moment, not applied later.
    select("l0");
    publish(&view, &mut vcx);
    view.update(&mut vcx, |v, cx| v.focus_text("t2".into(), cx));
    std::thread::sleep(Duration::from_millis(2100));
    select("t2");
    publish(&view, &mut vcx);
    vcx.run_until_parked();
    settle(cx, |_| false_after(50));
    assert_eq!(row(&view, &mut vcx), None);
}

/// A panel window that hosts a kept view, as the app's sheet windows do: it
/// attaches the view on every render (`Controller::builtin_panel`).
struct SheetWindow(Entity<SurfaceView>);
impl Render for SheetWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.0.update(cx, |v, cx| v.attach(window, cx));
        div().size_full().child(self.0.clone())
    }
}
#[gpui::test]
fn a_reopened_sheet_shows_what_was_published_while_it_was_closed(cx: &mut TestAppContext) {
    let wait = |ticket: pm_runtime_v8::Ticket<pm_runtime_v8::Evaluation>| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while ticket.try_take().is_none() {
            assert!(Instant::now() < deadline, "export realm did not settle");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let rig = rig("export", 1);
    wait(rig.runtime.show("export").unwrap());
    let (view, mut first) = window(cx, &rig, publication(&rig), Default::default());
    let shown = |cx: &mut TestAppContext, id: &str| {
        view.read_with(cx, |v, _| v.publication.surface.nodes().values()
            .any(|node| node.props.get("id").and_then(Value::as_str) == Some(id)))
    };
    let deliver = |cx: &mut TestAppContext| {
        for p in rig.runtime.take_publications() {
            view.update(cx, |v, cx| v.publish(p, cx));
        }
    };
    // The export runs to its last frame while the sheet is open.
    wait(
        rig.runtime
            .observe_export(json!({"phase":"rendering","frame":300,"total":300,"elapsed":2}))
            .unwrap(),
    );
    deliver(cx);
    settle(cx, |cx| {
        shown(cx, "export.current")
    });
    // It finishes: the app closes the sheet's window, then the realm
    // publishes the finished run; the person opens Export again and the
    // realm publishes a fresh sheet before the new window exists.
    first.update(|window, _| window.remove_window());
    cx.run_until_parked();
    wait(
        rig.runtime
            .observe_export(json!({"phase":"done","path":"/tmp/Synthetic Film.mp4"}))
            .unwrap(),
    );
    deliver(cx);
    wait(rig.runtime.show("export").unwrap());
    deliver(cx);
    cx.run_until_parked();
    let kept = view.clone();
    cx.add_window(|_, _| SheetWindow(kept));
    settle(cx, |cx| {
        !shown(cx, "export.current") && view.read_with(cx, |v, _| {
            v.publication.surface.nodes().values().any(|node| {
                node.props.get("id").and_then(Value::as_str) == Some("export.sheet")
                    && node.props.get("label").and_then(Value::as_str) == Some("Export")
            })
        })
    });
}

/// Off the Mac the Export sheet takes the height of what is in it in the same
/// frame, and in a small window its settings give way, never its buttons.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn the_export_card_fits_its_content_at_once(cx: &mut TestAppContext) {
    /// Stands for the settings, which scroll (`export_form::Place`).
    struct Rows(f32);
    impl Render for Rows {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let page = div().id("rows").min_h_0().flex().flex_col().overflow_y_scroll();
            div().size_full().flex().flex_col().child(page.child(div().flex_none().h(px(self.0))))
        }
    }
    struct Over(Entity<SurfaceView>);
    impl Render for Over {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.0.update(cx, |v, cx| v.attach(window, cx));
            let most = size(px(600.), px(crate::sheets::room(window, &tokens())));
            let body = div().relative().flex().flex_col().min_h_0().child(self.0.clone());
            div().size_full().child(
                crate::sheets::export::ground(most, body.into_any_element())
                    .debug_selector(|| "card".into()),
            )
        }
    }
    let rig = rig("export", 1);
    let ticket = rig.runtime.show("export").unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while ticket.try_take().is_none() {
        assert!(Instant::now() < deadline, "export realm did not settle");
        std::thread::sleep(Duration::from_millis(1));
    }
    let natives = Natives::default();
    let rows = cx.new(|_| Rows(300.));
    natives.views.borrow_mut().insert(crate::export_form::PAGE.into(), rows.clone().into());
    let (view, _) = window(cx, &rig, publication(&rig), natives);
    view.update(cx, |v, _| v.grows = true);
    let (_, vcx) = cx.add_window_view(|_, _| Over(view.clone()));
    vcx.simulate_resize(size(px(1000.), px(800.)));
    let deadline = Instant::now() + Duration::from_secs(20);
    while vcx.debug_bounds("export.footer").is_none() {
        assert!(Instant::now() < deadline, "the sheet never showed");
        for p in rig.runtime.take_publications() {
            view.update(vcx, |v, cx| v.publish(p, cx));
        }
        vcx.run_until_parked();
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut at = |vcx: &mut VisualTestContext, tall: f32| {
        rows.update(vcx, |rows, cx| {
            rows.0 = tall;
            cx.notify();
        });
        vcx.run_until_parked();
        ["card", "export.options", "export.footer"].map(|name| bounds(vcx, name))
    };
    let [card, options, footer] = at(vcx, 300.);
    assert_eq!(options.size.height, px(300.));
    let under = card.bottom() - footer.bottom();
    assert!(under > px(0.) && under < px(40.), "{under:?} under the buttons");
    let [shorter, ..] = at(vcx, 120.);
    assert_eq!(card.size.height - shorter.size.height, px(180.));
    let [taller, _, footer] = at(vcx, 300.);
    assert_eq!((taller, taller.bottom() - footer.bottom()), (card, under));
    vcx.simulate_resize(size(px(1000.), px(320.)));
    let [card, options, footer] = at(vcx, 400.);
    assert_eq!(card.size.height, vcx.update(|window, _| px(crate::sheets::room(window, &tokens()))));
    assert!(options.size.height < px(300.));
    assert_eq!(card.bottom() - footer.bottom(), under);
}

/// Cancel reaches the app however the export began: Export Video, the
/// refusal naming offline clips, Export Without Them, then Cancel while it
/// renders sends `export.cancel` (the sheet closed and the export ran on).
#[gpui::test]
fn cancel_reaches_the_app_after_export_without_them(cx: &mut TestAppContext) {
    let wait = |ticket: pm_runtime_v8::Ticket<pm_runtime_v8::Evaluation>| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while ticket.try_take().is_none() {
            assert!(Instant::now() < deadline, "export realm did not settle");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let rig = rig_project(
        "export",
        r##"{"id":"integration","name":"Strips","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","exportDefaults":{"format":"mp4"},"assets":{"a0":{"id":"a0","kind":"video","dur":10}},"comps":{},"layers":[]}"##,
    );
    wait(rig.runtime.show("export").unwrap());
    let (view, mut vcx) = window(cx, &rig, publication(&rig), Default::default());
    // The sheet's own window, as the app gives it: its body ends at the
    // footer (in a wider window its rows run on under it).
    vcx.simulate_resize(size(px(600.), px(640.)));
    let mut sent: Vec<String> = Vec::new();
    // Publications to the sheet, the host's platform requests answered as
    // the app answers them, until `operation` is asked for.
    let mut until_asked = |vcx: &mut VisualTestContext, operation: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            for p in rig.runtime.take_publications() {
                view.update(vcx, |v, cx| v.publish(p, cx));
            }
            vcx.run_until_parked();
            for r in rig.runtime.take_platform_requests() {
                sent.push(r.operation.clone());
                rig.runtime.platform_reply(r.id, Ok(Value::Null));
            }
            if sent.iter().any(|s| s == operation) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{operation} never asked; asked {sent:?}; errors {:?}",
                rig.runtime.take_errors()
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    // Clicks a control once it is painted (publications keep arriving).
    let click = |vcx: &mut VisualTestContext, id: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        let b = loop {
            // As the app does on a wake: the sheet's finished encoder checks
            // are published (Export Video is off until they are).
            if let Some(Ok(ticket)) = rig.runtime.publish_finished_checks() {
                wait(ticket);
            }
            for p in rig.runtime.take_publications() {
                view.update(vcx, |v, cx| v.publish(p, cx));
            }
            vcx.run_until_parked();
            if let Some(b) = vcx.debug_bounds(Box::leak(id.to_owned().into_boxed_str())) {
                break b;
            }
            assert!(Instant::now() < deadline, "{id} never painted");
            std::thread::sleep(Duration::from_millis(2));
        };
        vcx.simulate_click(b.center(), Modifiers::none());
        vcx.run_until_parked();
    };
    // Export Video is on once the sheet's encoder checks have finished and
    // been published.
    let checked = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(Ok(ticket)) = rig.runtime.publish_finished_checks() {
            wait(ticket);
            break;
        }
        assert!(Instant::now() < checked, "the encoder checks never finished");
        std::thread::sleep(Duration::from_millis(5));
    }
    click(&mut vcx, "export.start");
    until_asked(&mut vcx, "export.begin");
    wait(
        rig.runtime
            .observe_export(json!({"phase":"failed","message":"1 clip is offline: a.mov. Relink the originals, or export without them.","offline":true}))
            .unwrap(),
    );
    until_asked(&mut vcx, "export.begin");
    click(&mut vcx, "export.without");
    until_asked(&mut vcx, "export.without");
    wait(
        rig.runtime
            .observe_export(json!({"phase":"rendering","frame":12,"total":300,"elapsed":2}))
            .unwrap(),
    );
    until_asked(&mut vcx, "export.without");
    click(&mut vcx, "export.cancel");
    until_asked(&mut vcx, "export.cancel");
}

#[gpui::test]
fn a_disabled_field_still_shows_its_value(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(
        1,
        0,
        "div",
        json!({"style":{"width":400,"height":200}}),
        &[],
    );
    ops.extend(node_ops(
        2,
        1,
        "input",
        json!({"id":"source","data-pm-component":"text-field","control":"text","label":"Source","value":"Cube","disabled":true}),
        &[],
    ));
    ops.extend(node_ops(
        3,
        1,
        "input",
        json!({"id":"depth","data-pm-component":"number-field","control":"number","label":"Depth","value":2.5,"unit":"px","disabled":true}),
        &[],
    ));
    ops.extend(node_ops(
        4,
        1,
        "input",
        json!({"id":"live","data-pm-component":"text-field","control":"text","label":"Live","value":"Editable"}),
        &[],
    ));
    // A locked colour: its well and its hex in one value slot.
    ops.extend(node_ops(5, 1, "div", json!({"data-pm-slot":"value"}), &[]));
    ops.extend(node_ops(
        6,
        5,
        "button",
        json!({"id":"fill","data-pm-component":"colour-well","control":"colour","label":"Fill","value":"#6A6A70","disabled":true}),
        &[],
    ));
    ops.extend(node_ops(
        7,
        5,
        "input",
        json!({"id":"hex","data-pm-component":"text-field","control":"text","label":"Fill Hex","value":"#6A6A70","disabled":true,"style":{"background":{"token":"colors.field"}}}),
        &[],
    ));
    let (view, vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    let hex = view.read_with(&vcx, |v, _| {
        v.prepared.nodes.get(&7).map(|n| {
            (
                n.bare,
                n.style.background.is_some(),
                v.disabled_field_text(n),
            )
        })
    });
    assert_eq!(
        hex,
        Some((true, false, Some("#6A6A70".into()))),
        "a locked hex is its value in the colour's well, with no well of its own"
    );
    let shown = view.read_with(&vcx, |v, _| {
        [2, 3, 4].map(|id| {
            v.prepared
                .nodes
                .get(&id)
                .and_then(|n| v.disabled_field_text(n))
        })
    });
    assert_eq!(shown[0].as_deref(), Some("Cube"));
    assert_eq!(shown[1].as_deref(), Some("2.5 px"));
    // An enabled field draws through its editor instead.
    assert_eq!(shown[2], None);
    // Once: the number decoration leaves a disabled field's value to it (a
    // locked layer's wells read "100 px100 px").
    let decorated = view.read_with(&vcx, |v, _| {
        v.prepared
            .nodes
            .get(&3)
            .map(|n| (n.number.is_some(), v.draws_number(n)))
    });
    assert_eq!(decorated, Some((true, false)));
}

/// The sheet's list fades where it runs past an edge on every wheel step, as
/// it does at rest, and what AppKit draws in it fades along.
#[gpui::test]
fn the_export_sheets_list_fades_while_it_scrolls(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(
        1,
        0,
        "scroll",
        json!({"metadata":{"scrollEdge":"colors.panel"},"style":{"width":400,"height":200,"display":"flex","flexDirection":"column","overflowY":"scroll"}}),
        &[],
    );
    for row in 0..20 {
        ops.extend(node_ops(
            10 + row * 2,
            1,
            "div",
            json!({"style":{"height":40,"minHeight":40,"background":"#336699"}}),
            &[],
        ));
        ops.extend(node_ops(
            11 + row * 2,
            10 + row * 2,
            "button",
            json!({"id":format!("choice.{row}"),"data-pm-component":"pop-up-button","label":"Choice","value":"a","options":[{"v":"a","label":"A"}]}),
            &[],
        ));
    }
    let (_, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.simulate_resize(size(px(400.), px(200.)));
    for _ in 0..3 {
        vcx.run_until_parked();
        vcx.update(|window, _| window.refresh());
    }
    vcx.run_until_parked();
    // Which edges fade: of the rows drawn there, and of the native controls.
    let fades = |vcx: &mut VisualTestContext| {
        vcx.update(|window, _| {
            let rows: Vec<_> = (window.painted_quads().into_iter())
                .filter(|q| (q.bounds.size.height.0 / window.scale_factor() - 40.).abs() < 0.5)
                .collect();
            let drawn = rows.iter().fold([false; 2], |[top, bottom], q| {
                [top || q.content_mask.fade_out.top.0 > 0., bottom || q.content_mask.fade_out.bottom.0 > 0.]
            });
            let native = window.slot_region_geometry().into_iter().fold([false; 2], |[top, bottom], r| {
                [top || r.fade[0] > px(0.), bottom || r.fade[1] > px(0.)]
            });
            (drawn, native)
        })
    };
    let wheel = |vcx: &mut VisualTestContext, dy: f32| {
        vcx.simulate_event(ScrollWheelEvent {
            position: point(px(20.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            ..Default::default()
        });
        vcx.run_until_parked();
    };
    assert_eq!(fades(&mut vcx), ([false, true], [false, true]), "at the top");
    for step in 0..6 {
        wheel(&mut vcx, -30.);
        assert_eq!(fades(&mut vcx), ([true, true], [true, true]), "step {step}, still scrolling");
    }
    wheel(&mut vcx, -5000.);
    assert_eq!(fades(&mut vcx), ([true, false], [true, false]), "at the end");
    wheel(&mut vcx, 5000.);
    assert_eq!(fades(&mut vcx), ([false, true], [false, true]), "back at the top");
}

/// Output settings with an offline-media notice above the pinned actions.
fn export_footer(cx: &mut TestAppContext, offline: usize) -> [Bounds<Pixels>; 5] {
    let wait = |ticket: pm_runtime_v8::Ticket<pm_runtime_v8::Evaluation>| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while ticket.try_take().is_none() {
            assert!(Instant::now() < deadline, "export realm did not settle");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let assets = (0..offline)
        .map(|i| format!(r#""a{i}":{{"id":"a{i}","kind":"video","dur":10}}"#))
        .collect::<Vec<_>>()
        .join(",");
    let rig = rig_project(
        "export",
        &format!(
            r##"{{"id":"integration","name":"Strips","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","exportDefaults":{{"format":"json"}},"assets":{{{assets}}},"comps":{{}},"layers":[]}}"##
        ),
    );
    wait(rig.runtime.show("export").unwrap());
    let (view, mut vcx) = window(cx, &rig, publication(&rig), Default::default());
    let expected = match offline {
        0 => "Strips".to_owned(),
        n => format!("{n} media files are offline"),
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        for p in rig.runtime.take_publications() {
            view.update(&mut vcx, |v, cx| v.publish(p, cx));
        }
        vcx.run_until_parked();
        let shown = view.read_with(&vcx, |v, _| {
            v.publication
                .surface
                .nodes()
                .values()
                .any(|n| n.text.contains(&expected))
        });
        if shown {
            break;
        }
        assert!(Instant::now() < deadline, "{expected:?} never showed");
        std::thread::sleep(Duration::from_millis(1));
    }
    [
        "export.sheet",
        "export.summary",
        "export.queue.add",
        "export.start",
        "export.footer",
    ]
    .map(|n| bounds(&mut vcx, n))
}

/// A long notice wraps above the footer and never squeezes or scrolls its actions.
#[gpui::test]
fn a_long_export_notice_wraps_and_never_squeezes_the_buttons(cx: &mut TestAppContext) {
    let [_, _, add_alone, start_alone, _] = export_footer(cx, 0);
    let [sheet, summary, add, start, footer] = export_footer(cx, 12);
    assert_eq!(
        (add.size.width, start.size.width),
        (add_alone.size.width, start_alone.size.width),
        "buttons squeezed by the notice"
    );
    assert!(summary.bottom() <= footer.top(), "the notice sits above the actions");
    assert!(add.left() >= footer.left() && start.right() <= footer.right(), "actions stay inside the footer");
    assert!(footer.bottom() <= sheet.bottom() && start.bottom() <= footer.bottom(), "footer stays inside the sheet");
}

/// Full Keyboard Access: Tab reaches kit controls in order; `tabIndex` -1
/// (a segmented control's other segments) stays out of the Tab order.
#[gpui::test]
fn tab_reaches_kit_controls_and_skips_roving_segments(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(1, 0, "div", json!({"style":{"width":200,"height":40}}), &[]);
    for (i, (name, tab)) in [("first", 0), ("roving", -1), ("last", 0)].iter().enumerate() {
        ops.extend(node_ops(
            2 + i as u64,
            1,
            "button",
            json!({"id":name,"data-pm-component":"toolbar-item","label":name,"tabIndex":tab,"style":{"width":20,"height":16}}),
            &["click"],
        ));
    }
    let (view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    let mut order = vec![];
    for _ in 0..2 {
        vcx.update(|window, cx| window.focus_next(cx));
        vcx.run_until_parked();
        let focused = view.update_in(&mut vcx, |v, window, _| v.focused_node(window));
        order.push(focused);
    }
    assert_eq!(order, [Some(2), Some(4)], "Tab skips the -1 segment");
}

/// A panel in a tab group: its tab names it, so its header leaves out its
/// own title (the duplicate "Project" beside the tabs) and keeps its actions.
#[gpui::test]
fn a_tabbed_panel_header_leaves_out_its_title(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(
        1,
        0,
        "div",
        json!({"style":{"width":400,"height":200}}),
        &[],
    );
    ops.extend(node_ops(2, 1, "div", json!({"data-pm-slot":"header"}), &[]));
    // As a panel writes it: a styled text holding its words.
    ops.extend(node_ops(
        3,
        2,
        "text",
        json!({"style":{"fontSize":{"token":"typography.title"}}}),
        &[],
    ));
    ops.extend(node_ops(4, 3, "text", json!({}), &[]));
    ops.push(Op::SetText {
        id: 4,
        text: "Project".into(),
    });
    ops.extend(node_ops(
        5,
        2,
        "button",
        json!({"id":"search","data-pm-component":"toolbar-item","label":"Search Media"}),
        &["click"],
    ));
    let (view, vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    let (header, title) = view.read_with(&vcx, |v, _| {
        let header = v.prepared.header;
        (header, header.and_then(|h| v.header_title(h)))
    });
    assert_eq!(header, Some(2));
    assert_eq!(title, Some(3), "the title is its first text, not a control");
    view.read_with(&vcx, |v, _| {
        assert_eq!(v.fallback_header_title(title, false), None);
        assert_eq!(v.fallback_header_title(None, false), None);
        assert_eq!(v.fallback_header_title(None, true), None);
    });
    let mut agent_pub = synthetic(&rig, vec![]);
    agent_pub.panel = "agent".into();
    let (agent_view, agent_vcx) = window(cx, &rig, agent_pub, Default::default());
    agent_vcx.run_until_parked();
    agent_view.read_with(&agent_vcx, |v, _| {
        assert_eq!(v.fallback_header_title(None, false), Some("Agent"));
        assert_eq!(v.fallback_header_title(None, true), None);
    });
}

/// A tooltip says what is not in view: a row titled with the name it
/// already shows has none; an icon-only control keeps its title.
#[gpui::test]
fn a_tooltip_never_repeats_the_text_in_view(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(
        1,
        0,
        "div",
        json!({"style":{"width":400,"height":200}}),
        &[],
    );
    ops.extend(node_ops(
        2,
        1,
        "div",
        json!({"title":"Gaussian Blur","data-pm-component":"list-item","label":"Gaussian Blur"}),
        &["click"],
    ));
    ops.extend(node_ops(3, 2, "text", json!({}), &[]));
    ops.push(Op::SetText {
        id: 3,
        text: "Gaussian Blur".into(),
    });
    ops.extend(node_ops(
        4,
        1,
        "button",
        json!({"title":"Reset Effect","data-pm-component":"toolbar-item","label":"Reset Gaussian Blur","metadata":{"symbol":"arrow.counterclockwise"}}),
        &["click"],
    ));
    // A row's value well that opens a menu: its row says "Font", it shows
    // its value; an icon-only menu button beside it.
    ops.extend(node_ops(
        5,
        1,
        "div",
        json!({"data-pm-component":"inspector-row","label":"Font"}),
        &[],
    ));
    ops.extend(node_ops(
        6,
        5,
        "button",
        json!({"title":"Font","data-pm-component":"toolbar-item","label":"Font","aria-haspopup":"menu"}),
        &["click"],
    ));
    ops.extend(node_ops(7, 6, "text", json!({}), &[]));
    ops.push(Op::SetText {
        id: 7,
        text: "SF Pro Display".into(),
    });
    ops.extend(node_ops(
        8,
        1,
        "button",
        json!({"title":"More","data-pm-component":"toolbar-item","label":"More","aria-haspopup":"menu","metadata":{"symbol":"ellipsis"}}),
        &["click"],
    ));
    let (view, vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    let shown = view.read_with(&vcx, |v, _| (v.shown_text(2, 3), v.shown_text(4, 3)));
    assert_eq!(shown.0, "Gaussian Blur", "the title is in view: no tooltip");
    assert_eq!(shown.1, "", "an icon says nothing: its title stays");
    let tips = view.read_with(&vcx, |v, _| {
        [2, 4, 6, 8].map(|id| v.tooltip_title(id).map(|t| t.to_string()))
    });
    assert_eq!(
        tips,
        [None, Some("Reset Effect".into()), None, Some("More".into())],
        "no tooltip repeats the view or stands over a value's menu; icons keep theirs"
    );
}
/// A tooltip shown before a press that changes its words (a disclosure's
/// Expand becomes Collapse when the panel republishes) says the new words
/// while the pointer stays.
#[gpui::test]
fn a_shown_tooltip_follows_its_nodes_title(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let tree = |title: &str| {
        let mut ops = node_ops(1, 0, "div", json!({"style":{"width":200,"height":200}}), &[]);
        ops.extend(node_ops(
            2,
            1,
            "button",
            json!({"title":title,"data-pm-component":"toolbar-item","label":title,
                "metadata":{"symbol":"chevron.right"}}),
            &["click"],
        ));
        ops
    };
    let (view, mut vcx) = window(cx, &rig, synthetic(&rig, tree("Expand Layer")), Default::default());
    vcx.run_until_parked();
    let tokens = view.read_with(&vcx, |v, _| v.tokens().clone());
    let tip = vcx.update(|_, cx| {
        cx.new(|_| {
            crate::v4_view::Tooltip::following(view.downgrade(), 2, "Expand Layer".into(), tokens)
        })
    });
    view.update(&mut vcx, |v, cx| v.publish(synthetic(&rig, tree("Collapse Layer")), cx));
    settle(cx, |_| true);
    vcx.run_until_parked();
    let shown = vcx.update(|_, cx| tip.update(cx, |t, cx| t.current_title(cx)));
    assert_eq!(shown.as_ref(), "Collapse Layer");
}
/// A value known by its mark alone says its name under the pointer, over the
/// mark and over the value.
#[gpui::test]
fn a_marked_value_says_its_name_under_the_pointer(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(1, 0, "div", json!({"style":{"width":200,"height":200}}), &[]);
    ops.extend(node_ops(
        2,
        1,
        "div",
        json!({"id":"place","title":"Anchor Point X","data-pm-slot":"column","style":{"width":90}}),
        &[],
    ));
    ops.extend(node_ops(
        3,
        2,
        "input",
        json!({"data-pm-component":"number-field","control":"number","value":12,
            "label":"Anchor Point X","metadata":{"prefix":{"symbol":"scope"}}}),
        &["change"],
    ));
    let (_view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    let place = bounds(&mut vcx, "place");
    for x in [px(8.), px(60.)] {
        vcx.simulate_mouse_move(point(px(190.), px(190.)), None, Modifiers::none());
        vcx.run_until_parked();
        let at = point(place.origin.x + x, place.center().y);
        vcx.simulate_mouse_move(at, None, Modifiers::none());
        vcx.executor().advance_clock(std::time::Duration::from_millis(600));
        vcx.run_until_parked();
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("v4-tooltip").is_some(), "at {x:?}");
    }
}
/// A mark that shows only on hover is there for the keyboard too: it shows
/// while the keyboard is in its row, so Tab goes from the value to the mark.
#[gpui::test]
fn tab_reaches_a_mark_that_shows_on_hover(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(1, 0, "div", json!({"style":{"width":200,"height":200}}), &[]);
    for row in 0..2u64 {
        let id = 10 * (row + 1);
        ops.extend(node_ops(
            id,
            1,
            "div",
            json!({"id": format!("row-{row}"), "metadata": {"hoverGroup": "rest"},
                "style": {"width": 180, "height": 24}}),
            &[],
        ));
        for (at, name, hover) in [(1, "value", false), (2, "mark", true)] {
            ops.extend(node_ops(
                id + at,
                id,
                "div",
                json!({"id": format!("{name}-{row}"), "tabIndex": 0,
                    "metadata": {"hoverOnly": hover}, "style": {"width": 40, "height": 24}}),
                &["click"],
            ));
        }
    }
    let (_view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    vcx.simulate_mouse_move(point(px(190.), px(190.)), None, Modifiers::none());
    vcx.run_until_parked();
    let shown = |vcx: &mut VisualTestContext| {
        ["mark-0", "mark-1"].map(|id| vcx.debug_bounds(id).is_some())
    };
    assert_eq!(shown(&mut vcx), [false, false]);
    for expected in [[true, false], [true, false], [false, true], [false, true]] {
        vcx.simulate_keystrokes("tab");
        vcx.update(|window, cx| window.focus_next(cx));
        vcx.run_until_parked();
        assert_eq!(shown(&mut vcx), expected);
    }
}
/// A section heading pressed closes its group in the next frame, before the
/// panel's script has answered; the publication that agrees takes over, and
/// expanding shows the open chevron at once while the content follows.
#[gpui::test]
fn a_disclosure_press_shows_in_the_next_frame(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let tree = |open: bool| {
        let mut ops = node_ops(
            1,
            0,
            "div",
            json!({"style":{"width":200,"height":200}}),
            &[],
        );
        ops.extend(node_ops(
            2,
            1,
            "div",
            json!({"data-pm-component":"disclosure-group","role":"group"}),
            &[],
        ));
        ops.extend(node_ops(
            3,
            2,
            "button",
            json!({"id":"heading","data-pm-component":"disclosure-button","aria-expanded":open,
                "label":"Transform","style":{"width":120,"height":20}}),
            &["click"],
        ));
        if open {
            ops.extend(node_ops(
                4,
                2,
                "div",
                json!({"id":"content","style":{"width":120,"height":60}}),
                &[],
            ));
        }
        ops
    };
    let (view, mut vcx) = window(cx, &rig, synthetic(&rig, tree(true)), Default::default());
    vcx.run_until_parked();
    let at = bounds(&mut vcx, "heading").center();
    assert!(vcx.debug_bounds("content").is_some());
    vcx.simulate_click(at, Modifiers::none());
    // The next frame: closed, with no publication in between.
    vcx.update(|window, _| window.refresh());
    vcx.run_until_parked();
    assert!(!view.read_with(&vcx, |v, _| v.disclosure_open(3)));
    assert!(
        vcx.debug_bounds("content").is_none(),
        "the group closed at once"
    );
    assert!(
        events(&view, &mut vcx).contains(&(3, "click".to_owned())),
        "the script still hears it"
    );
    // The script's own publication agrees: it shows, and the stand-in goes.
    view.update(&mut vcx, |v, cx| {
        v.publish(synthetic(&rig, tree(false)), cx)
    });
    settle(cx, |_| true);
    vcx.run_until_parked();
    assert!(view.read_with(&vcx, |v, _| v.disclosures.is_empty()));
    assert!(!view.read_with(&vcx, |v, _| v.disclosure_open(3)));
    // Opening: the chevron turns now; the content comes with the publication.
    vcx.simulate_click(at, Modifiers::none());
    vcx.run_until_parked();
    assert!(view.read_with(&vcx, |v, _| v.disclosure_open(3)));
    view.update(&mut vcx, |v, cx| v.publish(synthetic(&rig, tree(true)), cx));
    settle(cx, |_| true);
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("content").is_some());
    assert!(view.read_with(&vcx, |v, _| v.disclosures.is_empty()));
}

/// A press on a panel's item gives the keyboard to the nearest focusable
/// node holding it, as a click does on the web and in AppKit: the Project
/// panel's cards (pressed, so the press stopped there) left its list without
/// focus, and Space and the arrow keys went to the app instead of the grid.
#[gpui::test]
fn a_press_focuses_the_item_it_lands_in(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(
        1,
        0,
        "div",
        json!({"id":"list","role":"listbox","tabIndex":0,"style":{"width":200,"height":80}}),
        &["keydown"],
    );
    ops.extend(node_ops(
        2,
        1,
        "div",
        json!({"id":"card","role":"cell","tabIndex":-1,"style":{"width":60,"height":40}}),
        &["pointerdown"],
    ));
    ops.extend(node_ops(
        3,
        2,
        "div",
        json!({"id":"name","style":{"width":40,"height":10}}),
        &["pointerdown"],
    ));
    let (view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    let at = bounds(&mut vcx, "name").center();
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    let focused = view.update_in(&mut vcx, |v, window, _| v.focused_node(window));
    // The card (tabIndex -1, no control) is not a focus target here; its
    // list is, and the panel's model knows which card was pressed.
    assert_eq!(focused, Some(1), "the list holding the pressed card");
}

/// A mod can paint the current thread separately from the live panel. Its
/// retained chrome must follow a switch even when the menu was the last input.
#[gpui::test]
fn agent_thread_selection_refreshes_cached_chrome(cx: &mut TestAppContext) {
    struct Chrome {
        panel: Entity<SurfaceView>,
        shown: u64,
    }
    impl Render for Chrome {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.shown = self.panel.read(cx).shown();
            div().size_full()
        }
    }
    struct Editor(Entity<SurfaceView>, Entity<Chrome>);
    impl Render for Editor {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().flex().flex_col()
                .child(self.1.clone().cached(StyleRefinement::default().w_full().h(px(24.))))
                .child(self.0.clone())
        }
    }
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let thread = |id| {
        let mut p = synthetic(&rig, node_ops(id, 0, "div", json!({
            "id": "agent-composer-text", "metadata": {"attachmentThread": id.to_string()}
        }), &[]));
        p.panel = "agent".into();
        p
    };
    cx.executor().allow_parking();
    let (editor, vcx) = cx.add_window_view(|window, cx| {
        let panel = cx.new(|cx| SurfaceView::new(
            rig.runtime.clone(), thread(1), tokens(), Default::default(), window, cx,
        ));
        let chrome = cx.new(|_| Chrome { panel: panel.clone(), shown: 0 });
        Editor(panel, chrome)
    });
    let mut vcx = vcx.clone();
    vcx.run_until_parked();
    let (panel, chrome) = editor.read_with(&vcx, |v, _| (v.0.clone(), v.1.clone()));
    let initial = chrome.read_with(&vcx, |v, _| v.shown);
    for id in [1, 2] {
        panel.update(&mut vcx, |v, cx| v.publish(thread(id), cx));
        settle(&mut vcx, |cx| !panel.read_with(cx, |v, _| v.compiling()));
        let shown = chrome.read_with(&vcx, |v, _| v.shown);
        if id == 1 {
            assert_eq!(shown, initial, "ordinary updates should reuse the chrome");
        } else {
            assert_eq!(shown, panel.read_with(&vcx, |v, _| v.shown()));
        }
    }
}

/// The viewer's native picture changes independently of its panel tree. A shell
/// reveal must repaint its overlay instead of retaining the loading-era paint.
#[gpui::test]
fn viewer_repaints_through_reveal_without_a_new_panel_publication(cx: &mut TestAppContext) {
    struct RevealingPanel {
        child: Entity<SurfaceView>,
        panel: &'static str,
        opacity: f32,
    }
    impl Render for RevealingPanel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().opacity(self.opacity)
                .child(crate::builtins::fixed_body_view(self.panel, &self.child, false))
        }
    }
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    for panel in ["viewer", "agent", "timeline"] {
        let surface = synthetic(&rig, node_ops(
            1, 0, "div", json!({"style":{"width":60,"height":60}}), &[],
        ));
        let runtime = rig.runtime.clone();
        let (root, vcx) = cx.add_window_view(|window, cx| RevealingPanel {
            child: cx.new(|cx| SurfaceView::new(
                runtime, surface, tokens(), Default::default(), window, cx,
            )),
            panel,
            opacity: 0.25,
        });
        let mut vcx = vcx.clone();
        vcx.run_until_parked();
        let child = root.read_with(&vcx, |v, _| v.child.clone());
        let first = child.read_with(&vcx, |v, _| v.renders);
        for opacity in [0.5, 1.0] {
            root.update(&mut vcx, |v, cx| { v.opacity = opacity; cx.notify(); });
            vcx.run_until_parked();
        }
        let after = child.read_with(&vcx, |v, _| v.renders);
        if matches!(panel, "viewer" | "agent") {
            assert!(after > first, "{panel} retained stale cached paint");
        } else {
            assert_eq!(after, first, "timeline paint should remain reusable");
        }
    }
}


/// A watcher's video being drawn leaves the sheet free, and its Queue page opens
/// and follows it.
#[gpui::test]
fn the_queue_opens_while_a_sent_video_is_drawn(_: &mut TestAppContext) {
    let rig = rig("export", 1);
    let settle = |ticket: pm_runtime_v8::Ticket<pm_runtime_v8::Evaluation>| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(done) = ticket.try_take() { return done.unwrap(); }
            assert!(Instant::now() < deadline, "export realm did not settle");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let row = |id: u64, status: &str, progress: f64| json!({"id":id,"name":"Garden Film","status":status,"finishedAt":(status == "Done").then_some(1798724194),
        "format":"link","link":"Garden Film · V2","path":"","error":null,"progress":progress});
    settle(rig.runtime.observe_render_queue(json!([row(3, "Done", 1.), row(4, "Rendering", 0.02)])).unwrap());
    settle(rig.runtime.show("export").unwrap());
    settle(rig.runtime.show_section("export", "queue").unwrap());
    settle(rig.runtime.observe_render_queue(json!([row(3, "Done", 1.), row(4, "Sending", 0.5)])).unwrap());
    let shown = publication(&rig);
    let has = |id: &str| shown.surface.nodes().values().any(|n| n.props.get("id").and_then(Value::as_str) == Some(id));
    assert!(has("queue.job.4") && has("queue.cancel.4") && has("queue.job.3"));
}

#[gpui::test]
/// A deep panel tree renders on a test thread's 2 MB stack: each level of
/// the recursive render keeps a small frame (what a node is before and after
/// its children is built in frames of its own). One frame per level was
/// 180 KB in a debug build, and ten levels with a symbol drawn under them
/// overflowed.
#[gpui::test]
fn a_deep_panel_tree_renders_within_a_small_stack(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    const DEPTH: u64 = 40;
    let mut ops = vec![];
    for level in 1..=DEPTH {
        let props = if level == DEPTH {
            json!({"id":"deepest","style":{"width":20,"height":20}})
        } else {
            json!({"style":{"display":"flex","padding":1}})
        };
        ops.extend(node_ops(level, level - 1, "div", props, &["click"]));
    }
    let (_view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    assert!(bounds(&mut vcx, "deepest").size.width > px(0.));
}

/// A rail that names its labels (`metadata.fitsLabels`) is at least as wide
/// as the widest of them with its padding and its rows' indent, and keeps
/// that width in a container too narrow for it and the list beside it: the
/// Effects rail never cuts a category's name (PM-455).
#[gpui::test]
fn a_rail_is_as_wide_as_its_widest_name_in_a_narrow_dock(cx: &mut TestAppContext) {
    let rail_width = |cx: &mut TestAppContext, labels: Value| {
        let rig = rig("viewer", 1);
        let _ = publication(&rig);
        let mut ops = node_ops(
            1,
            0,
            "div",
            json!({"style":{"display":"flex","flexDirection":"row","width":160,"height":120}}),
            &[],
        );
        ops.extend(node_ops(
            2,
            1,
            "div",
            json!({"id":"rail","data-pm-component":"list","label":"Categories",
                "metadata":{"fitsLabels":labels,"fitsInsetToken":"metrics.gap"},
                "style":{"flexGrow":0,"flexShrink":0,"minWidth":20,
                    "paddingLeft":8,"paddingRight":8,"fontSize":{"token":"typography.body"}}}),
            &[],
        ));
        ops.extend(node_ops(
            3,
            1,
            "div",
            json!({"id":"list","style":{"flexGrow":1,"minWidth":0}}),
            &[],
        ));
        let (_view, mut vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
        vcx.run_until_parked();
        bounds(&mut vcx, "rail").size.width
    };
    let short = rail_width(cx, json!(["All"]));
    let long = rail_width(cx, json!(["All", "JB Air Backgrounds"]));
    let none = rail_width(cx, json!([]));
    assert_eq!(short, none, "a short name leaves the list its own width");
    assert!(
        long > none && long > px(130.),
        "the widest name sets the rail's width in a 160 pt row: {long:?}"
    );
}

/// The shell shows a panel's header through a cached view, which lays its
/// element out as a root of its own. Alone in its row the header still takes
/// the row's width, so groups meant to share it (the viewer bar's) do: the
/// trailing group's pop-up stands at the row's end, and nothing in the
/// leading group is drawn over it (PM-463).
#[gpui::test]
fn a_header_alone_in_its_row_takes_the_rows_width(cx: &mut TestAppContext) {
    struct Row(Entity<crate::v4_view::HeaderView>, #[allow(dead_code)] Entity<SurfaceView>);
    impl Render for Row {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(600.))
                .h(px(40.))
                .flex()
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .child(self.0.clone().cached(StyleRefinement::default().w_full())),
                )
        }
    }
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(1, 0, "div", json!({"style":{"display":"flex","flexDirection":"column"}}), &[]);
    let group = |id: &str, end: bool| {
        json!({"id": id, "style": {"display":"flex","flexDirection":"row","flexGrow":1,
            "flexBasis":{"token":"metrics.value_column"},
            "justifyContent": if end { "end" } else { "start" }}})
    };
    ops.extend(node_ops(
        2,
        1,
        "div",
        json!({"id":"bar","data-pm-slot":"header","style":{"display":"flex","flexDirection":"row","height":28}}),
        &[],
    ));
    ops.extend(node_ops(3, 2, "div", group("lead", false), &[]));
    ops.extend(node_ops(4, 2, "div", group("trail", true), &[]));
    ops.extend(node_ops(5, 4, "div", json!({"id":"pop","style":{"width":40,"height":16}}), &[]));
    let first = synthetic(&rig, ops);
    cx.executor().allow_parking();
    let runtime = rig.runtime.clone();
    let (_row, mut vcx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| SurfaceView::new(runtime, first, tokens(), Default::default(), window, cx));
        let header = cx.new(|cx| crate::v4_view::HeaderView::new(view.clone(), cx));
        Row(header, view)
    });
    vcx.simulate_resize(size(px(800.), px(200.)));
    vcx.run_until_parked();
    let pop = bounds(&mut vcx, "pop");
    assert!(pop.right() > px(590.), "the trailing pop-up stands at the row's end: {pop:?}");
}
/// Beside a stack's tabs a header is as wide as its tools: the shell reads
/// that width to know whether they fit there.
#[gpui::test]
fn a_header_beside_tabs_is_as_wide_as_its_tools(cx: &mut TestAppContext) {
    struct Row(
        Entity<crate::v4_view::HeaderView>,
        #[allow(dead_code)] Entity<SurfaceView>,
        std::rc::Rc<std::cell::Cell<f32>>,
    );
    impl Render for Row {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let width = self.2.clone();
            let header = div().flex().flex_none().h_full().child(self.0.clone());
            let tools = div().flex_none().child(div().flex_none().h(px(38.)).flex().child(header));
            div().w(px(600.)).h(px(40.)).flex().child(div().flex_1()).child(
                tools.on_children_prepainted(move |tools, _, _| {
                    width.set(f32::from(tools[0].size.width));
                }),
            )
        }
    }
    let rig = rig("easing", 1);
    let first = publication(&rig);
    cx.executor().allow_parking();
    let runtime = rig.runtime.clone();
    let width = std::rc::Rc::new(std::cell::Cell::new(0.));
    let measured = width.clone();
    let (_row, mut vcx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| SurfaceView::new(runtime, first, tokens(), Default::default(), window, cx));
        let header = cx.new(|cx| {
            let mut header = crate::v4_view::HeaderView::new(view.clone(), cx);
            header.set_tabbed(true, cx);
            header
        });
        Row(header, view, measured)
    });
    vcx.simulate_resize(size(px(800.), px(200.)));
    vcx.run_until_parked();
    // The tools stand flush with both ends of the width the dock measures.
    let first = bounds(&mut vcx, "easing:details");
    assert_eq!(first.origin.x, px(600. - width.get()));
    assert!(width.get() >= f32::from(first.size.width), "{}", width.get());
}

/// A side panel whose content grows or shrinks after it is shown (a grade
/// block added in the Colour panel, a section expanded or collapsed): what a
/// wheel reaches follows the content. The panel had been taller once (its
/// content outside a scroller, as an empty state shows it); its page then
/// scrolls inside a scroll node that fills the panel, which must not keep
/// the old height (the body would scroll part of the page, the page the
/// rest, and neither follow the content).
#[gpui::test]
fn a_side_panels_reach_follows_its_content_as_it_grows_and_shrinks(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let column = json!({"display":"flex","flexDirection":"column","flexGrow":1});
    let block = |id: u64, parent: u64, height: f64| {
        node_ops(id, parent, "div", json!({"style":{"height":height,"flexShrink":0}}), &[])
    };
    // Its content as a plain column (the empty state's layout) ...
    let plain = |height: f64| {
        let mut ops = node_ops(1, 0, "div", json!({ "style": column }), &[]);
        ops.extend(node_ops(2, 1, "div", json!({}), &[]));
        ops.extend(block(3, 2, height));
        ops
    };
    // ... and in a scroll node, as the Colour panel builds its page.
    let paged = |height: f64| {
        let mut ops = node_ops(1, 0, "div", json!({ "style": column }), &[]);
        ops.extend(node_ops(
            2,
            1,
            "scroll",
            json!({"style":{"display":"flex","flexDirection":"column"}}),
            &[],
        ));
        ops.extend(block(3, 2, height));
        ops
    };
    cx.executor().allow_parking();
    let runtime = rig.runtime.clone();
    let first = synthetic(&rig, plain(400.));
    let scroll = gpui::ScrollHandle::new();
    let handle = scroll.clone();
    let (body, mut vcx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| {
            let mut v = SurfaceView::new(runtime, first, tokens(), Default::default(), window, cx);
            v.grows = true;
            v
        });
        ScrollingBody {
            view,
            scroll: handle,
        }
    });
    vcx.simulate_resize(size(px(400.), px(300.)));
    let settle = |vcx: &mut VisualTestContext| {
        for _ in 0..4 {
            vcx.run_until_parked();
            vcx.update(|window, _| window.refresh());
        }
        vcx.run_until_parked();
    };
    settle(&mut vcx);
    // What a person reaches: wheeled to the end, the last block's bottom
    // sits at the body's bottom (60); content shorter than the body stays
    // at its top.
    let wheel = |dy: f32, vcx: &mut VisualTestContext| {
        for _ in 0..4 {
            vcx.simulate_event(ScrollWheelEvent {
                position: point(px(100.), px(30.)),
                delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                ..Default::default()
            });
            settle(vcx);
        }
    };
    let edges = |vcx: &mut VisualTestContext| {
        let b = bounds(vcx, "n3");
        (f32::from(b.top()), f32::from(b.bottom()))
    };
    wheel(-1000., &mut vcx);
    assert_eq!(edges(&mut vcx).1, 60.);
    let mut generation = 1;
    let mut publish = |ops: Vec<Op>, vcx: &mut VisualTestContext| {
        generation += 1;
        let mut next = synthetic(&rig, ops);
        next.generation = generation;
        let view = body.read_with(vcx, |b, _| b.view.clone());
        view.update(vcx, |v, cx| v.publish(next, cx));
        settle(vcx);
    };
    // What the panel asks of its dock (`natural_panel_height`): its
    // content's height, grown or shrunk, never what it was given.
    let asks = |vcx: &mut VisualTestContext| {
        let view = body.read_with(vcx, |b, _| b.view.clone());
        view.read_with(vcx, |v, _| v.natural_body_height())
    };
    // The page in its scroll node: its end is where it ends, no blank past it.
    publish(paged(100.), &mut vcx);
    assert_eq!(asks(&mut vcx), 100.);
    wheel(-1000., &mut vcx);
    assert_eq!(edges(&mut vcx).1, 60., "no blank space past the page's end");
    // A block added while scrolled to the end (the Add row): within reach.
    publish(paged(400.), &mut vcx);
    assert_eq!(asks(&mut vcx), 400., "the dock is asked for the grown page");
    wheel(-1000., &mut vcx);
    assert_eq!(edges(&mut vcx).1, 60., "the grown page's end is reachable");
    // Folded while scrolled to the end: the page is back at the top.
    publish(paged(30.), &mut vcx);
    assert_eq!(asks(&mut vcx), 30., "the dock is asked for the shrunk page only");
    assert_eq!(edges(&mut vcx), (0., 30.), "the shrunk page shows from its top");
    wheel(-1000., &mut vcx);
    assert_eq!(edges(&mut vcx), (0., 30.), "the shrunk page does not scroll");
    let _ = scroll;
}

/// Easing contributes one stable content height to its scrolling dock body.
/// This uses the real V8 panel and GPUI layout, with no desktop window.
#[gpui::test]
fn easing_selection_and_preset_preserve_height_and_body_offset(cx: &mut TestAppContext) {
    let mut project: Value = serde_json::from_str(&project_json(1)).unwrap();
    project["layers"][0]["p"]["x"]["kf"] = json!([
        {"i":"k0","t":0,"v":0,"eo":[0,0],"ei":[1,1]},
        {"i":"k1","t":1,"v":100,"eo":[0,0],"ei":[1,1]},
        {"i":"k2","t":2,"v":200,"eo":[0,0],"ei":[1,1]}
    ]);
    let rig = rig_project("easing", &project.to_string());
    let mut current = publication(&rig);
    let first = current.clone();
    let runtime = rig.runtime.clone();
    let scroll = gpui::ScrollHandle::new();
    let handle = scroll.clone();
    cx.executor().allow_parking();
    let (body, mut vcx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| {
            let mut view =
                SurfaceView::new(runtime, first, tokens(), Default::default(), window, cx);
            view.grows = true;
            view
        });
        ScrollingBody {
            view,
            scroll: handle,
        }
    });
    let view = body.read_with(vcx, |b, _| b.view.clone());
    vcx.simulate_resize(size(px(400.), px(300.)));
    fn repaint(vcx: &mut VisualTestContext) {
        vcx.run_until_parked();
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
    }
    fn receive(
        rig: &Rig,
        view: &Entity<SurfaceView>,
        current: &mut Publication,
        vcx: &mut VisualTestContext,
    ) {
        for (_, ticket) in rig.runtime.publish() {
            let ticket = ticket.unwrap();
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                if let Some(result) = ticket.try_take() {
                    result.unwrap();
                    break;
                }
                assert!(Instant::now() < deadline, "easing publication timed out");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        for next in rig.runtime.take_publications() {
            *current = next.clone();
            view.update(vcx, |view, cx| view.publish(next, cx));
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            vcx.run_until_parked();
            if !view.read_with(vcx, |view, _| view.compiling()) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "easing host compilation timed out"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        repaint(vcx);
    }
    repaint(&mut vcx);
    // The presets and the taller curve stand behind the header's button.
    view.update(vcx, |v, cx| v.click_semantic("easing:details", cx));
    let deadline = Instant::now() + Duration::from_secs(20);
    while !current.surface.nodes().values().any(|n| {
        n.props.get("id").and_then(Value::as_str) == Some("easing:more")
    }) {
        assert!(Instant::now() < deadline, "the curve controls did not open");
        std::thread::sleep(Duration::from_millis(1));
        receive(&rig, &view, &mut current, vcx);
    }
    let height = bounds(&mut vcx, "easing").size.height;
    assert!(scroll.max_offset().y > px(100.));
    scroll.set_offset(point(px(0.), px(-80.)));
    repaint(&mut vcx);
    let offset = scroll.offset();
    for ids in [vec!["k0"], vec!["k0", "k1", "k2"]] {
        rig.kernel
            .call(
                PROJECT,
                pm_kernel::Request::new(
                    pm_kernel::Caller::native(),
                    pm_kernel::SelectionCall::Keys(ids.into_iter().map(str::to_owned).collect()),
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        receive(&rig, &view, &mut current, &mut vcx);
        let editor = current.surface.nodes().values().find(|n|
            n.props.get("id").and_then(Value::as_str) == Some("easing:curve")
        ).unwrap();
        assert_ne!(editor.props.get("disabled"), Some(&json!(true)), "key-only selection enables Easing");
        assert_eq!(bounds(&mut vcx, "easing").size.height, height);
        assert_eq!(scroll.offset(), offset);
    }
    let target = current
        .surface
        .nodes()
        .values()
        .find(|n| n.props.get("id").and_then(Value::as_str) == Some("easing:preset:easeOut"))
        .unwrap()
        .id;
    let ticket = rig
        .runtime
        .event(
            "easing",
            current.generation,
            current.surface.revision(),
            target,
            "click",
            Default::default(),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(result) = ticket.try_take() {
            result.unwrap();
            break;
        }
        assert!(Instant::now() < deadline, "easing preset timed out");
        std::thread::sleep(Duration::from_millis(1));
    }
    receive(&rig, &view, &mut current, &mut vcx);
    assert_eq!(bounds(&mut vcx, "easing").size.height, height);
    assert_eq!(scroll.offset(), offset);
}

#[gpui::test]
fn easing_local_scrub_commits_or_reverts_on_right_click(cx: &mut TestAppContext) {
    for (curve, commit) in [(false, true), (false, false), (true, true), (true, false)] {
        let r = rig("viewer", 1);
        let _ = publication(&r);
        let value = if curve {
            json!([0., 0., 1., 1.])
        } else {
            json!(10.)
        };
        let mut ops = node_ops(
            1,
            0,
            "div",
            json!({"style":{"width":240,"height":240}}),
            &[],
        );
        let mut props = json!({
            "id":"local-scrub","label":"Local scrub","data-pm-component":if curve {"ease-curve"} else {"number-field"},
            "control":if curve {"ease-curve"} else {"number"},"binding":"local","value":value,
            "metadata":{"commitOnRelease":true},
            "style":{"width":200,"height":if curve {200} else {30}}
        });
        if !curve {
            props["min"] = json!(0);
            props["max"] = json!(100);
            props["step"] = json!(1);
        }
        ops.extend(node_ops(
            2,
            1,
            if curve { "div" } else { "input" },
            props,
            &["input", "change"],
        ));
        ops.extend(node_ops(
            3,
            1,
            "div",
            json!({"id":"drag-menu","style":{"width":200,"height":24}}),
            &["contextmenu"],
        ));
        let (view, mut vcx) = window(cx, &r, synthetic(&r, ops), Default::default());
        vcx.run_until_parked();
        let b = bounds(&mut vcx, "local-scrub");
        let menu = bounds(&mut vcx, "drag-menu").center();
        let at = if curve {
            let t = tokens();
            let inset = px(t.metrics.keyframe / 2. + t.metrics.border);
            let area = Bounds::new(
                b.origin + point(inset, inset),
                size(b.size.width - inset * 2., b.size.height - inset * 2.),
            );
            pm_shell::ease::Graph::new(area, pm_shell::ease::range(&[0., 0., 1., 1.]))
                .to_point((0., 0.))
        } else {
            b.center()
        };
        vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        for step in [1., 2.] {
            vcx.simulate_mouse_move(
                at + point(px(20. * step), px(-10. * step)),
                MouseButton::Left,
                Modifiers::none(),
            );
        }
        let before = events(&view, &mut vcx);
        assert!(
            before.iter().filter(|(_, event)| event == "input").count() >= 2,
            "{before:?}"
        );
        assert!(
            !before.iter().any(|(_, event)| event == "change"),
            "preview must not commit"
        );
        if !commit {
            let outside = menu;
            assert!(!b.contains(&outside));
            vcx.simulate_mouse_down(outside, MouseButton::Right, Modifiers::none());
            vcx.simulate_mouse_up(outside, MouseButton::Right, Modifiers::none());
            vcx.simulate_mouse_move(outside, MouseButton::Left, Modifiers::none());
            assert!(!view.read_with(&vcx, |view, _| view.scrubbing()));
        }
        vcx.simulate_mouse_up(
            at + point(px(40.), px(-20.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        let after = view.update(&mut vcx, |view, _| std::mem::take(&mut view.log));
        assert_eq!(
            after
                .iter()
                .filter(|(_, event, _)| event == "change")
                .count(),
            if commit { 1 } else { 0 }
        );
        if !commit {
            assert!(!after.iter().any(|(_, event, _)| event == "contextmenu"));
            let restored = after
                .iter()
                .find(|(_, event, _)| event == "input")
                .unwrap()
                .2
                .value
                .as_ref()
                .unwrap();
            assert_eq!(
                restored,
                &if curve {
                    json!([0., 0., 1., 1.])
                } else {
                    json!("10")
                }
            );
            vcx.simulate_mouse_down(menu, MouseButton::Right, Modifiers::none());
            assert!(events(&view, &mut vcx).iter().any(|(_, event)| event == "contextmenu"));
        }
    }
}

#[gpui::test]
fn easing_handle_release_is_one_real_undo_step(cx: &mut TestAppContext) {
    let mut project: Value = serde_json::from_str(&project_json(1)).unwrap();
    project["layers"][0]["p"]["x"]["kf"] = json!([
        {"i":"k0","t":0,"v":0,"eo":[0,0],"ei":[1,1]},
        {"i":"k1","t":1,"v":100,"eo":[0,0],"ei":[1,1]}
    ]);
    let r = rig_project("easing", &project.to_string());
    r.kernel
        .call(
            PROJECT,
            pm_kernel::Request::new(
                pm_kernel::Caller::native(),
                pm_kernel::SelectionCall::Keys(vec!["k0".into()]),
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    for (_, ticket) in r.runtime.publish() {
        let ticket = ticket.unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(result) = ticket.try_take() {
                result.unwrap();
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let mut first = publication(&r);
    let deadline = Instant::now() + Duration::from_secs(20);
    let initial: [f64; 4] = loop {
        let node = first
            .surface
            .nodes()
            .values()
            .find(|n| n.props.get("id").and_then(Value::as_str) == Some("easing:curve"))
            .unwrap();
        if node.props.get("disabled") != Some(&json!(true)) {
            break serde_json::from_value(node.props["value"].clone()).unwrap();
        }
        if let Some(next) = r.runtime.take_publications().pop() {
            first = next;
        }
        assert!(
            Instant::now() < deadline,
            "selected easing editor was not enabled"
        );
        std::thread::sleep(Duration::from_millis(1));
    };
    let before = r
        .kernel
        .published(PROJECT)
        .unwrap()
        .snapshot
        .root()
        .unwrap()
        .to_value();
    let (view, mut vcx) = window(cx, &r, first, Default::default());
    vcx.run_until_parked();
    let b = bounds(&mut vcx, "easing:curve");
    let t = tokens();
    let inset = px(t.metrics.keyframe / 2. + t.metrics.border);
    let area = Bounds::new(
        b.origin + point(inset, inset),
        size(b.size.width - inset * 2., b.size.height - inset * 2.),
    );
    let range = pm_shell::ease::range(&initial);
    let graph = pm_shell::ease::Graph::new(area, range);
    let at = graph.to_point((initial[0], initial[1]));
    let end = at + point(px(40.), px(-20.));
    let here = graph.to_value(end);
    let pressed = graph.to_value(at);
    let expected = pm_shell::ease::place(
        (
            initial[0] + here.0 - pressed.0,
            initial[1] + here.1 - pressed.1,
        ),
        range,
        false,
    )
    .0 * 100.;
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    for step in [1., 2.] {
        vcx.simulate_mouse_move(
            at + point(px(20. * step), px(-10. * step)),
            MouseButton::Left,
            Modifiers::none(),
        );
    }
    let preview = view.read_with(&vcx, |v, _| v.log.clone());
    assert!(
        preview.iter().any(|(_, event, _)| event == "input"),
        "handle must receive a drag: {preview:?}"
    );
    assert!(!preview.iter().any(|(_, event, _)| event == "change"));
    assert!(!r.kernel.published(PROJECT).unwrap().history.can_undo);
    vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        let (error, log) = view.read_with(&vcx, |v, _| (v.error.clone(), v.log.clone()));
        assert!(
            error.is_none(),
            "gesture delivery failed: {error:?}; events: {log:?}"
        );
        let p = r.kernel.published(PROJECT).unwrap();
        let index = pm_panel_timeline::TimelineIndex::from_snapshot(&p.snapshot);
        let key = index.key("k0").unwrap().2.stored.to_value();
        let influence = key
            .get("outEase")
            .and_then(|e| e.get("influence"))
            .and_then(|n| n.as_f64());
        if influence.is_some_and(|n| (n - expected).abs() < 1e-8) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expected outgoing influence {expected}, key {key:?}; events {log:?}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(r.kernel.published(PROJECT).unwrap().history.can_undo);
    r.kernel
        .call(
            PROJECT,
            pm_kernel::Request::new(
                pm_kernel::Caller::native(),
                pm_kernel::Call::History(pm_kernel::HistoryCall::Undo),
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    let p = r.kernel.published(PROJECT).unwrap();
    assert_eq!(p.snapshot.root().unwrap().to_value(), before);
    assert!(
        !p.history.can_undo,
        "handle preview must not create intermediate undo entries"
    );
}

pub(crate) fn assert_project_grid_contiguous(model: &[String], first: usize, end: usize, painted: &[String]) {
    assert!(first <= end && end <= model.len(), "painted range outside model");
    assert_eq!(painted, &model[first..end], "painted cards must be the contiguous model slice at this scroll offset");
}

#[test]
#[should_panic(expected = "painted cards must be the contiguous model slice")]
fn project_grid_contiguity_rejects_a_skipped_card() {
    assert_project_grid_contiguous(&["a".into(), "b".into(), "c".into()], 0, 3, &["a".into(), "c".into()]);
}

#[test]
#[should_panic(expected = "painted cards must be the contiguous model slice")]
fn project_grid_contiguity_rejects_a_card_at_the_wrong_position() {
    assert_project_grid_contiguous(&["a".into(), "b".into(), "c".into()], 1, 3, &["c".into(), "b".into()]);
}

/// A second culler must not measure a virtual page from zero: its leading
/// spacer is not a surface node. Republishing must keep the offset and rows.
#[gpui::test]
fn project_virtual_page_keeps_rows_and_offset_after_refresh(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let page = || {
        let mut ops = node_ops(1, 0, "virtual-list", json!({"id":"virtual-viewport","count":30,"range":[10,20],"itemSize":160,"metadata":{"fixedItems":true},"style":{"width":240,"height":400,"lineHeight":20}}), &[]);
        let mut next = 2;
        for i in 10..20 {
            let row = next;
            next += 1;
            ops.extend(node_ops(row, 1, "div", json!({"id":format!("card-row-{i}"),"style":{"height":160,"flexShrink":0,"display":"flex","flexDirection":"row"}}), &[]));
            for column in 0..2 {
                let item = i * 2 + column;
                let card = next;
                next += 1;
                ops.extend(node_ops(card, row, "div", json!({"id":format!("card-item-{item}"),"style":{"width":120,"height":160,"flexShrink":0}}), &[]));
                let text = next;
                next += 1;
                ops.extend(node_ops(text, card, "text", json!({}), &[]));
                ops.push(Op::SetText { id: text, text: format!("Item {item}") });
            }
        }
        let mut p = synthetic(&rig, ops);
        p.panel = pm_builtins::PROJECT_PANEL.into();
        p
    };
    let surface = page();
    let runtime = rig.runtime.clone();
    cx.executor().allow_parking();
    let (root, vcx) = cx.add_window_view(|window, cx| Slot {
        child: cx.new(|cx| SurfaceView::new(runtime, surface, tokens(), Default::default(), window, cx)),
    });
    let mut vcx = vcx.clone();
    vcx.run_until_parked();
    let view = root.read_with(&vcx, |r, _| r.child.clone());
    view.update(&mut vcx, |v, cx| {
        v.review_scroll_to(1600., cx);
    });
    vcx.run_until_parked();
    view.update(&mut vcx, |v, cx| v.publish(page(), cx));
    settle(cx, |cx| !view.read_with(cx, |v, _| v.compiling()));
    vcx.run_until_parked();
    let viewport = bounds(&mut vcx, "virtual-viewport");
    let assert_sequence = |vcx: &mut VisualTestContext| {
        let offset = -view.read_with(vcx, |v, _| f32::from(v.test_scroll_offset(1).unwrap().y));
        let mut painted = Vec::new();
        for item in 0..60 {
            let name = format!("card-item-{item}");
            if let Some(b) = vcx.debug_bounds(Box::leak(name.clone().into_boxed_str())) {
                if b.bottom() > viewport.top() && b.top() < viewport.bottom() {
                    painted.push((b.origin.y, b.origin.x, name));
                }
            }
        }
        painted.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.partial_cmp(&b.1).unwrap()));
        let painted: Vec<_> = painted.into_iter().map(|(_, _, id)| id).collect();
        let first = (offset / 160.).floor() as usize * 2;
        let last = ((offset + f32::from(viewport.size.height)) / 160.).ceil() as usize * 2;
        let model: Vec<_> = (0..60).map(|i| format!("card-item-{i}")).collect();
        assert_project_grid_contiguous(&model, first, last, &painted);
    };
    assert_sequence(&mut vcx);
    let visible = (f32::from(viewport.size.height) / 160.).ceil() as usize;
    for index in 0..visible {
        let row = bounds(&mut vcx, &format!("card-row-{}", 10 + index));
        assert_eq!(row.origin.y, viewport.origin.y + px(index as f32 * 160.));
        assert_eq!(row.size.height, px(160.));
    }
    assert!(bounds(&mut vcx, &format!("card-row-{}", 9 + visible)).bottom() >= viewport.bottom());
    // Fractional wheel steps and a decaying trackpad/momentum burst use the
    // same offset, without rounding, multiplying or restarting the page.
    vcx.simulate_mouse_move(point(px(50.), px(50.)), None, Modifiers::none());
    vcx.run_until_parked();
    let mut expected = 0_f32;
    for (delta, phase) in [(-1.25, gpui::TouchPhase::Started), (-32., gpui::TouchPhase::Moved),
        (-18.5, gpui::TouchPhase::Moved), (-7.25, gpui::TouchPhase::Moved), (-0.5, gpui::TouchPhase::Moved), (0., gpui::TouchPhase::Ended)] {
        vcx.simulate_event(ScrollWheelEvent {
            position: point(px(50.), px(50.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
            touch_phase: phase,
            ..Default::default()
        });
        // Scroll layers replay without laying out; refresh before reading
        // layout debug bounds, keeping the offset set by GPUI's wheel handler.
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
        expected += delta;
        assert_sequence(&mut vcx);
        let actual = f32::from(bounds(&mut vcx, "card-row-10").origin.y - viewport.origin.y);
        let offset = view.read_with(&vcx, |v, _| f32::from(v.test_scroll_offset(1).unwrap().y));
        assert!((offset + 1600. - expected).abs() < 0.01, "delta={delta}, phase={phase:?}: offset={offset}, expected {}", expected - 1600.);
        // Layout aligns painted rows to pixels, while the handle retains
        // every fractional delta for the next event.
        assert!((actual - expected).abs() <= 1., "painted row={actual}, expected {expected} within one pixel");
    }
    let line = 20.; // The scroller's authored line height.
    vcx.simulate_event(ScrollWheelEvent {
        position: point(px(50.), px(50.)),
        delta: ScrollDelta::Lines(point(0., -1.)),
        ..Default::default()
    });
    vcx.update(|window, _| window.refresh());
    vcx.run_until_parked();
    assert_sequence(&mut vcx);
    let actual = f32::from(bounds(&mut vcx, "card-row-10").origin.y - viewport.origin.y);
    let offset = view.read_with(&vcx, |v, _| f32::from(v.test_scroll_offset(1).unwrap().y));
    assert!((offset + 1600. - (expected - line)).abs() < 0.01, "line delta: offset={offset}, expected {}", expected - line - 1600.);
    assert!((actual - (expected - line)).abs() <= 1., "painted row={actual}, expected {} within one pixel", expected - line);
}

#[gpui::test]
fn project_text_tooltip_follows_measured_truncation_after_resize(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let title = "Composition with a long name";
    let tree = |width| {
        let mut ops = node_ops(1, 0, "text", json!({"title":title,"metadata":{"tooltipWhenTruncated":true},"style":{"width":width,"height":24,"fontSize":13,"whiteSpace":"nowrap","overflow":"hidden","textOverflow":"ellipsis"}}), &[]);
        ops.push(Op::SetText { id: 1, text: title.into() });
        synthetic(&rig, ops)
    };
    let (view, mut vcx) = window(cx, &rig, tree(40), Default::default());
    vcx.run_until_parked();
    assert_eq!(view.read_with(&vcx, |v, _| v.tooltip_title(1).map(|t| t.to_string())), Some(title.into()));
    view.update(&mut vcx, |v, cx| v.publish(tree(500), cx));
    settle(cx, |cx| !view.read_with(cx, |v, _| v.compiling()));
    vcx.run_until_parked();
    assert_eq!(view.read_with(&vcx, |v, _| v.tooltip_title(1)), None);
}

#[gpui::test]
fn project_inline_rename_uses_text_geometry(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(1, 0, "div", json!({}), &[]);
    ops.extend(node_ops(2, 1, "input", json!({"data-pm-component":"text-field","control":"text","value":"Main 2","metadata":{"inlineRename":true}}), &[]));
    let (view, vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    vcx.run_until_parked();
    view.read_with(&vcx, |v, _| {
        let field = &v.prepared.nodes[&2];
        assert!(field.bare);
        assert!(field.style.background.is_none());
        assert!(field.style.size.height.is_none());
        assert!(field.style.padding.left.is_none());
        assert!(field.style.padding.right.is_none());
    });
}

fn overlap_point_project() -> String {
    let mut project: Value = serde_json::from_str(&project_json(1)).unwrap();
    project["layers"][0]["fx"] = json!([{
        "id": "ramp", "type": "gradient", "version": 2, "on": true,
        "p": {
            "startX": {"v": 320, "kf": []}, "startY": {"v": 0, "kf": []},
            "endX": {"v": 320, "kf": []}, "endY": {"v": 360, "kf": []}
        }
    }]);
    project.to_string()
}

fn select_overlap_layer(rig: &Rig) -> Publication {
    rig.kernel
        .call(
            PROJECT,
            pm_kernel::Request::new(
                pm_kernel::Caller::native(),
                pm_kernel::SelectionCall::Layers {
                    ids: vec!["l0".into()],
                    add: false,
                },
            ),
        )
        .wait()
        .unwrap()
        .unwrap();
    for (_, ticket) in rig.runtime.publish() {
        let ticket = ticket.unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while ticket.try_take().is_none() {
            assert!(Instant::now() < deadline, "Properties did not publish");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    publication(rig)
}

#[::core::prelude::v1::test]
fn overlap_native_inspector_follows_selection() {
    let rig = rig("inspector", 1);
    let empty_prompt = |p: &Publication| {
        p.surface
            .nodes()
            .values()
            .any(|n| n.text == "Select a layer to edit its properties.")
    };
    assert!(empty_prompt(&publication(&rig)));
    let selected = select_overlap_layer(&rig);
    assert!(!empty_prompt(&selected));
    assert!(
        selected
            .surface
            .nodes()
            .values()
            .any(|n| n.props.get("id").and_then(Value::as_str) == Some("section:transform"))
    );
    assert!(rig.runtime.take_errors().is_empty());
}

#[gpui::test]
fn overlap_inspector_point_children_fit_between_adjacent_rows(cx: &mut TestAppContext) {
    let rig = rig_project("inspector", &overlap_point_project());
    let selected = select_overlap_layer(&rig);
    let find = |component, label: &str| {
        let node = selected
            .surface
            .nodes()
            .values()
            .find(|n| {
                Component::of(n) == Some(component)
                    && n.props
                        .get("label")
                        .and_then(Value::as_str)
                        .is_some_and(|text| text.split(',').next() == Some(label))
            })
            .unwrap_or_else(|| panic!("Missing {label}"));
        node.props
            .get("id")
            .and_then(Value::as_str)
            .map_or_else(|| format!("n{}", node.id), str::to_owned)
    };
    let start = find(Component::InspectorRow, "Start Of Ramp");
    let end = find(Component::InspectorRow, "End Of Ramp");
    let header = find(Component::ListItem, "Gradient Ramp effect");
    let pad = find(Component::PointPad, "Start Of Ramp");
    let x = find(Component::NumberField, "Start Of Ramp X");
    let y = find(Component::NumberField, "Start Of Ramp Y");
    cx.executor().allow_parking();
    let runtime = rig.runtime.clone();
    let (frame, vcx) = cx.add_window_view(|window, cx| {
        let panel = cx.new(|cx| {
            SurfaceView::new(runtime, selected, tokens(), Default::default(), window, cx)
        });
        InspectorLayoutFrame(panel)
    });
    let mut vcx = vcx.clone();
    vcx.simulate_resize(size(px(320.), px(600.)));
    vcx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    vcx.run_until_parked();
    // The earlier Properties sections can put Effects below the fold.
    // Scroll the real panel before inspecting the narrow viewport's paint.
    let panel = frame.read_with(&vcx, |frame, _| frame.0.clone());
    panel.update(&mut vcx, |panel, cx| {
        panel.review_scroll_to(f32::MAX, cx);
    });
    vcx.run_until_parked();
    let header = bounds(&mut vcx, &header);
    let start = bounds(&mut vcx, &start);
    let end = bounds(&mut vcx, &end);
    let pad = bounds(&mut vcx, &pad);
    let x = bounds(&mut vcx, &x);
    let y = bounds(&mut vcx, &y);
    for rect in [header, start, end, pad, x, y] {
        assert!(rect.size.height > px(0.), "{rect:?} has no height");
    }
    assert!(
        header.bottom() <= start.top(),
        "{header:?} overlaps {start:?}"
    );
    for control in [pad, x, y] {
        assert!(
            start.top() <= control.top() && control.bottom() <= start.bottom(),
            "{control:?} falls outside {start:?}"
        );
    }
    assert!(x.bottom() <= y.top(), "{x:?} overlaps {y:?}");
    // Both wells are as wide.
    assert_eq!(x.left(), y.left(), "coordinate wells: {x:?}, {y:?}");
    assert_eq!(x.size.width, y.size.width, "coordinate wells: {x:?}, {y:?}");
    assert!(start.bottom() <= end.top(), "{start:?} overlaps {end:?}");
}

struct InspectorLayoutFrame(Entity<SurfaceView>);

impl Render for InspectorLayoutFrame {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

#[gpui::test]
fn user_transcript_ring_requires_keyboard_focus(cx: &mut TestAppContext) {
    let rig = rig("agent", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(
        1,
        0,
        "div",
        json!({
            "id": "quote-source-prompt",
            "tabIndex": 0,
            "metadata": {"quoteSource": "thread:prompt", "userMessage": true},
            "style": {"width": 160, "height": 32}
        }),
        &["keydown", "select"],
    );
    ops.extend(node_ops(2, 1, "text", json!({}), &[]));
    ops.extend(node_ops(3, 2, "text", json!({}), &[]));
    ops.push(Op::SetText {
        id: 3,
        text: "Investigate my properties panel".into(),
    });
    let mut first = synthetic(&rig, ops);
    first.panel = "agent".into();
    let (view, mut vcx) = window(cx, &rig, first, Default::default());
    vcx.update(|window, _| window.activate());
    let has_ring = |vcx: &mut VisualTestContext| {
        vcx.run_until_parked();
        vcx.update(|window, _| {
            window.painted_quads().iter().any(|quad| {
                quad.border_widths.top > Default::default()
                    && quad.border_widths.bottom > Default::default()
                    && quad.border_widths.left > Default::default()
                    && quad.border_widths.right > Default::default()
            })
        })
    };
    assert!(!has_ring(&mut vcx), "unfocused transcript");
    vcx.simulate_keystrokes("tab");
    vcx.update(|window, cx| window.focus_next(cx));
    assert_eq!(
        view.update_in(&mut vcx, |v, window, _| v.focused_node(window)),
        Some(1)
    );
    assert!(has_ring(&mut vcx), "keyboard focused transcript");
    let text = bounds(&mut vcx, "quote-source-prompt");
    let inside_text = text.origin + point(px(10.), px(8.));
    vcx.simulate_click(inside_text, Modifiers::default());
    assert_eq!(
        view.update_in(&mut vcx, |v, window, _| v.focused_node(window)),
        Some(1)
    );
    assert!(!has_ring(&mut vcx), "pointer focused transcript");
    vcx.simulate_keystrokes("a");
    assert!(!has_ring(&mut vcx), "typing after a click leaves the ring hidden");
    vcx.update(|window, cx| window.blur(cx));
    vcx.run_until_parked();
    vcx.simulate_click(inside_text, Modifiers::default());
    assert_eq!(
        view.update_in(&mut vcx, |v, window, _| v.focused_node(window)),
        Some(1)
    );
    assert!(!has_ring(&mut vcx), "clicking into the transcript leaves the ring hidden");
}

/// A running conversation republishes with the same surface generation.
fn conversation_page(rig: &Rig, rows: usize, tick: usize) -> Publication {
    let mut ops = node_ops(
        1,
        0,
        "div",
        json!({"id":"agent-panel","style":{"display":"flex","flexDirection":"column","flexGrow":1,"minHeight":0}}),
        &[],
    );
    ops.extend(node_ops(
        2, 1, "div",
        json!({"id":"agent-conversation","metadata":{"count":rows,"scrollAnchor":"end","scrollToken":"thread"},"style":{"display":"flex","flexDirection":"column","overflow":"scroll","paddingLeft":12,"paddingRight":12,"background":"#181818"}}),
        &[],
    ));
    ops.extend(node_ops(
        3, 2, "div",
        json!({"id":"agent-conversation-content","style":{"display":"flex","flexDirection":"column","flexShrink":0,"gap":16,"paddingTop":8,"paddingBottom":12}}),
        &[],
    ));
    for (id, parent, name, label) in [
        (4, 3, "working", format!("Working for {tick}s")),
        (6, 1, "agent-composer", "Add direction…".into()),
    ] {
        ops.extend(node_ops(
            id,
            parent,
            "div",
            json!({"id":name,"style":{"height":32,"flexShrink":0,"paddingLeft":12,"background":"#181818"}}),
            &[],
        ));
        ops.extend(node_ops(id + 1, id, "text", json!({}), &[]));
        ops.push(Op::SetText {
            id: id + 1,
            text: label,
        });
    }
    for i in 0..rows {
        let row = 8 + 2 * i as u64;
        ops.extend(node_ops(
            row, 3, "div",
            json!({"id":format!("msg-{i}"),"style":{"height":24 + (i * 37) % 48,"flexShrink":0,"background":"#36506a","paddingLeft":12,"paddingTop":4}}),
            &[],
        ));
        ops.extend(node_ops(row + 1, row, "text", json!({}), &[]));
        ops.push(Op::SetText {
            id: row + 1,
            text: format!("Agent message {}", i + 1),
        });
    }
    let mut publication = synthetic(rig, ops);
    publication.panel = "agent".into();
    publication
}

/// Use the first frame drawn by each publication, before another layout can
/// restore a row that was left out. The optional captures are those same frames.
#[cfg(target_os = "macos")]
#[test]
fn streaming_conversation_never_paints_empty() {
    use gpui::HeadlessAppContext;

    let capture = std::env::var_os("PM_AGENT_TRANSCRIPT_CAPTURE").map(std::path::PathBuf::from);
    if let Some(dir) = &capture {
        std::fs::create_dir_all(dir).unwrap();
    }
    let screenshots = capture.is_some();
    let rig = rig("viewer", 1);
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(
            gpui_parley::ParleyTextSystem::new(gpui_parley::SystemFonts::Load)
                .with_automatic_optical_sizing(),
        ),
        Arc::new(()),
        move || {
            screenshots.then(|| {
                Box::new(gpui_apple::metal_renderer::MetalHeadlessRenderer::new())
                    as Box<dyn gpui::PlatformHeadlessRenderer>
            })
        },
    );
    cx.allow_parking();
    let mut rows = 40;
    let window = cx
        .open_window(size(px(360.), px(340.)), |window, cx| {
            cx.new(|cx| {
                SurfaceView::new(
                    rig.runtime.clone(),
                    conversation_page(&rig, rows, 0),
                    tokens(),
                    Default::default(),
                    window,
                    cx,
                )
            })
        })
        .unwrap();
    let view = window.update(&mut cx, |view, _, cx| cx.entity()).unwrap();
    let window = gpui::AnyWindowHandle::from(window);
    let scroll = |cx: &mut HeadlessAppContext| {
        view.read_with(cx, |view, _| view.test_scroll_state(2).unwrap())
    };
    let mut failures = Vec::new();
    let mut history = None;
    for tick in 1..=48 {
        if tick == 25 {
            view.update(&mut cx, |view, cx| view.review_scroll_to(1500., cx));
            let (offset, viewport, _) = scroll(&mut cx);
            if offset.y != px(-1500.) {
                failures.push(format!("could not scroll to history: {offset:?}"));
            }
            history = (0..rows).find_map(|i| {
                let name = format!("msg-{i}");
                let bounds = cx.debug_bounds(window, &name).unwrap()?;
                (bounds.bottom() > viewport.top() && bounds.top() < viewport.bottom())
                    .then_some((name, bounds.top()))
            });
            if history.is_none() {
                failures.push("no visible history after scrolling up".into());
            }
        }
        if tick % 2 == 0 {
            rows += 1;
        }
        view.update(&mut cx, |view, cx| {
            view.publish(conversation_page(&rig, rows, tick), cx);
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if !view.read_with(&cx, |view, _| view.compiling()) {
                break;
            }
            assert!(Instant::now() < deadline, "update {tick} did not install");
            std::thread::sleep(Duration::from_millis(1));
        }

        let (offset, viewport, max) = scroll(&mut cx);
        let visible: Vec<_> = (0..rows)
            .filter(|i| {
                cx.debug_bounds(window, &format!("msg-{i}"))
                    .unwrap()
                    .is_some_and(|b| b.bottom() > viewport.top() && b.top() < viewport.bottom())
            })
            .collect();
        println!(
            "update {tick:02}: model={rows}, visible={visible:?}, offset={}, max={}",
            f32::from(offset.y),
            f32::from(max.y),
        );
        if let Some(dir) = &capture {
            cx.capture_screenshot(window)
                .unwrap()
                .save(dir.join(format!("update-{tick:02}.png")))
                .unwrap();
        }
        if visible.is_empty() {
            failures.push(format!(
                "update {tick}: transcript of {rows} rows painted empty"
            ));
        }
        if tick >= 25 {
            if offset.y != px(-1500.) {
                failures.push(format!("update {tick}: history scrolled to {offset:?}"));
            }
            if let Some((name, top)) = &history {
                let position = cx.debug_bounds(window, name).unwrap().map(|b| b.top());
                if position != Some(*top) {
                    failures.push(format!(
                        "update {tick}: history row at {position:?}, expected {top:?}"
                    ));
                }
            }
        } else {
            if offset.y != -max.y {
                failures.push(format!(
                    "update {tick}: wrong scroll offset {offset:?}, max {max:?}"
                ));
            }
            if visible.last() != Some(&(rows - 1)) {
                failures.push(format!(
                    "update {tick}: the newest message was outside the viewport"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// PM-696: a panel whose height changes (rows measured as a scroll brings
/// them near, content published) draws itself and the shell again, not every
/// other panel: a window refresh drew them all, cached or not, on every wheel
/// step that measured a row.
struct Pair {
    a: Entity<SurfaceView>,
    b: Entity<SurfaceView>,
}
impl Render for Pair {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let column = |v: &Entity<SurfaceView>| {
            div()
                .w(px(100.))
                .h(px(400.))
                .child(v.clone().cached(StyleRefinement::default().w(px(100.)).h(px(400.))))
        };
        div().flex().child(column(&self.a)).child(column(&self.b))
    }
}
#[gpui::test]
fn a_panel_whose_height_changes_draws_no_other_panel_again(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    // A column with a block of `height`, as a side panel's content.
    let page = |height: f64, generation: u64| {
        let mut ops = node_ops(1, 0, "div", json!({"style":{"display":"flex","flexDirection":"column","flexGrow":1}}), &[]);
        ops.extend(node_ops(2, 1, "div", json!({}), &[]));
        ops.extend(node_ops(3, 2, "div", json!({"style":{"height":height,"flexShrink":0}}), &[]));
        let mut p = synthetic(&rig, ops);
        p.generation = generation;
        p
    };
    cx.executor().allow_parking();
    let runtime = rig.runtime.clone();
    let (root, vcx) = cx.add_window_view(|window, cx| {
        let mut panel = |p| {
            cx.new(|cx| {
                let mut v = SurfaceView::new(runtime.clone(), p, tokens(), Default::default(), window, cx);
                v.grows = true;
                v
            })
        };
        let (a, b) = (panel(page(100., 1)), panel(page(100., 1)));
        Pair { a, b }
    });
    let mut vcx = vcx.clone();
    for _ in 0..4 {
        vcx.run_until_parked();
        vcx.simulate_frame();
    }
    let (a, b) = root.read_with(&vcx, |p, _| (p.a.clone(), p.b.clone()));
    let before = b.read_with(&vcx, |v, _| v.renders);
    a.update(&mut vcx, |v, cx| v.publish(page(300., 2), cx));
    // Frames as the display link asks for them (next-frame callbacks run).
    for _ in 0..4 {
        vcx.run_until_parked();
        vcx.simulate_frame();
    }
    assert!(a.read_with(&vcx, |v, _| v.natural_body_height()) >= 300., "the panel measured its new height");
    assert_eq!(b.read_with(&vcx, |v, _| v.renders), before, "the other panel kept its drawing");
}

/// PM-698: a selection change re-renders the Effects browser and the
/// viewer's chrome to the same trees; those commits are acknowledged, not
/// published, so the views draw nothing again. Properties, which shows the
/// selected layer, still publishes.
#[::core::prelude::v1::test]
fn a_selection_change_publishes_only_the_panels_it_changes() {
    for (panel, publishes) in [("fxbrowser", false), ("viewer", false), ("inspector", true)] {
        let rig = rig(panel, 3);
        let _ = publication(&rig);
        // From one selected layer to another (the first selection changes
        // the viewer's chrome for real).
        for (layer, measured) in [("l0", false), ("l1", true), ("l2", true)] {
            rig.kernel
                .call(
                    PROJECT,
                    pm_kernel::Request::new(
                        pm_kernel::Caller::native(),
                        pm_kernel::SelectionCall::Layers {
                            ids: vec![layer.into()],
                            add: false,
                        },
                    ),
                )
                .wait()
                .unwrap()
                .unwrap();
            for (_, ticket) in rig.runtime.publish() {
                let ticket = ticket.unwrap();
                let deadline = Instant::now() + Duration::from_secs(20);
                while ticket.try_take().is_none() {
                    assert!(Instant::now() < deadline, "{panel} did not settle");
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            let published = rig
                .runtime
                .take_publications()
                .iter()
                .any(|p| p.panel == panel);
            if measured {
                assert_eq!(published, publishes, "{panel} on selecting {layer}");
            }
        }
    }
}

/// PM-698 review: a retheme while a newer tree is still compiling compiles
/// that tree, not the one shown; a later identical commit is not published
/// again, so nothing else would bring it.
#[gpui::test]
fn a_retheme_while_a_tree_compiles_shows_that_tree(cx: &mut TestAppContext) {
    let rig = rig("inspector", 2);
    let select = |layer: &str| {
        rig.kernel
            .call(
                PROJECT,
                pm_kernel::Request::new(
                    pm_kernel::Caller::native(),
                    pm_kernel::SelectionCall::Layers {
                        ids: vec![layer.into()],
                        add: false,
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        for (_, ticket) in rig.runtime.publish() {
            let ticket = ticket.unwrap();
            while ticket.try_take().is_none() {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        rig.runtime
            .take_publications()
            .into_iter()
            .rfind(|p| p.panel == "inspector")
            .unwrap()
    };
    let a = select("l0");
    let (view, mut vcx) = window(cx, &rig, a, Default::default());
    vcx.run_until_parked();
    let b = select("l1");
    let shown = b.surface.revision();
    let before = view.read_with(&vcx, |v, _| v.shown());
    view.update(&mut vcx, |v, cx| {
        v.publish(b, cx);
        let tokens = pm_design::Tokens::new(pm_design::Scheme::Light, Default::default());
        // The shell may render repeatedly before the preparation worker
        // installs this table. Repeating the same retheme must not keep
        // invalidating its in-flight compilation.
        for _ in 0..64 {
            v.retheme(tokens.clone(), cx);
        }
    });
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until && view.read_with(&vcx, |v, _| v.compiling()) {
        vcx.run_until_parked();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(view.read_with(&vcx, |v, _| v.shown()), before + 2);
    assert_eq!(
        view.read_with(&vcx, |v, _| v.publication.surface.revision()),
        shown,
        "the newer tree, in the new theme"
    );
}
/// A panel in a body that scrolls around it, a scroll layer, as a dock gives
/// a side panel (`builtins::PanelBody`).
struct Body {
    child: Entity<SurfaceView>,
    handle: gpui::ScrollHandle,
    /// The panel's height: 400 scrolls the body (100 high), 100 fits it.
    height: f32,
}
impl Render for Body {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = self.handle.clone();
        self.child.update(cx, |v, _| v.scrolls_in(&handle));
        div().size_full().child(
            div()
                .id("body")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.handle)
                .scroll_layer()
                .child(
                    self.child
                        .clone()
                        .cached(StyleRefinement::default().w(px(100.)).h(px(self.height))),
                ),
        )
    }
}
/// The window's root, which draws every frame: the body is a view of its
/// own under it, as the dock's are.
struct BodyHolder {
    body: Entity<Body>,
}
impl Render for BodyHolder {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size(px(100.)).child(
            self.body
                .clone()
                .cached(StyleRefinement::default().size(px(100.))),
        )
    }
}
/// PM-696: a panel in a scrolling body keeps rows a viewport past each edge
/// (what the body's layer records) only while the body is being scrolled. At
/// rest it keeps its rows near the view, so a hover or a resize draws no
/// more than they; the first wheel step draws it once with the rows past
/// each edge, the steps after replay, and it is back to rest once they stop.
#[gpui::test]
fn a_panel_in_a_scrolling_body_draws_rows_past_its_view_only_while_scrolled(
    cx: &mut TestAppContext,
) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(1, 0, "div", json!({"style":{"width":100}}), &[]);
    for i in 0..20u64 {
        ops.extend(node_ops(
            2 + i,
            1,
            "div",
            json!({"id": format!("row-{i}"), "style":{"width":100,"height":20,"flexShrink":0}}),
            &[],
        ));
    }
    let mut surface = synthetic(&rig, ops);
    surface.panel = "inspector".into();
    let runtime = rig.runtime.clone();
    cx.executor().allow_parking();
    let (root, vcx) = cx.add_window_view(|window, cx| {
        let child = cx
            .new(|cx| SurfaceView::new(runtime, surface, tokens(), Default::default(), window, cx));
        let body = cx.new(|_| Body {
            child,
            handle: Default::default(),
            height: 400.,
        });
        BodyHolder { body }
    });
    let mut vcx = vcx.clone();
    vcx.run_until_parked();
    let body = root.read_with(&vcx, |r, _| r.body.clone());
    let view = body.read_with(&vcx, |b, _| b.child.clone());
    let layered = |vcx: &VisualTestContext| view.read_with(vcx, |v, _| v.layered());
    let renders = |vcx: &VisualTestContext| view.read_with(vcx, |v, _| v.renders);
    assert!(!layered(&vcx), "at rest, rows are kept near the view only");
    let at = point(px(50.), px(50.));
    let wheel = |vcx: &mut VisualTestContext, dy: f32| {
        vcx.simulate_event(ScrollWheelEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            ..Default::default()
        });
        vcx.run_until_parked();
    };
    let rendered = renders(&vcx);
    // PM-710: only a panel that left rows out has more to build.
    let left_out = view.read_with(&vcx, |v, _| v.culls());
    wheel(&mut vcx, -20.);
    assert!(layered(&vcx));
    assert_eq!(
        renders(&vcx),
        rendered + usize::from(left_out),
        "the first step draws past each edge, when rows were left out"
    );
    // The rows it brought in are measured over the next frames.
    for _ in 0..4 {
        vcx.simulate_frame();
    }
    let rendered = renders(&vcx);
    wheel(&mut vcx, -20.);
    vcx.simulate_frame();
    assert_eq!(renders(&vcx), rendered, "the steps after replay");
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(600));
    vcx.run_until_parked();
    assert!(!layered(&vcx), "back to rest once the steps stop");
    assert_eq!(
        renders(&vcx),
        rendered + 1,
        "the layer's settle draws it once, at rest"
    );
    // A hover draws only the rows near the view.
    view.update(&mut vcx, |_, cx| cx.notify());
    vcx.run_until_parked();
    assert!(!layered(&vcx));
    // Scrolling again, then the pointer moves on: at rest at once (the
    // listener comes with the draw past each edge), else at the rest.
    wheel(&mut vcx, 20.);
    assert!(layered(&vcx));
    vcx.simulate_mouse_move(point(px(60.), px(40.)), None, Modifiers::none());
    vcx.run_until_parked();
    if !left_out {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(200));
        vcx.run_until_parked();
    }
    assert!(!layered(&vcx), "a pointer move ends the scroll");
}

/// PM-710 review: a panel that left rows out draws them on its body's first
/// wheel step (for the body's layer to record them), then replays.
#[gpui::test]
fn a_panel_that_left_rows_out_builds_them_on_the_first_wheel_step(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    // A header over the panel's own scroller: a wheel over the header moves
    // only the body around the panel.
    let column = json!({"display":"flex","flexDirection":"column","width":100});
    let mut ops = node_ops(1, 0, "div", json!({ "style": column }), &[]);
    ops.extend(node_ops(
        2,
        1,
        "div",
        json!({"id": "header", "style":{"width":100,"height":50,"flexShrink":0}}),
        &[],
    ));
    let list =
        json!({"display":"flex","flexDirection":"column","width":100,"height":350,"flexShrink":0});
    ops.extend(node_ops(3, 1, "scroll", json!({ "style": list }), &[]));
    for i in 0..40u64 {
        ops.extend(node_ops(
            4 + i,
            3,
            "div",
            json!({"id": format!("row-{i}"), "style":{"width":100,"height":20,"flexShrink":0}}),
            &[],
        ));
    }
    let mut surface = synthetic(&rig, ops);
    surface.panel = "inspector".into();
    let runtime = rig.runtime.clone();
    cx.executor().allow_parking();
    let (root, vcx) = cx.add_window_view(|window, cx| {
        let child = cx
            .new(|cx| SurfaceView::new(runtime, surface, tokens(), Default::default(), window, cx));
        let body = cx.new(|_| Body {
            child,
            handle: Default::default(),
            height: 400.,
        });
        BodyHolder { body }
    });
    let mut vcx = vcx.clone();
    vcx.run_until_parked();
    let body = root.read_with(&vcx, |r, _| r.body.clone());
    let view = body.read_with(&vcx, |b, _| b.child.clone());
    // Laid out once, the panel culls on its next draw. Not more draws: a
    // layer recorded three times in a row with no step rests (draws plainly).
    for _ in 0..2 {
        view.update(&mut vcx, |_, cx| cx.notify());
        vcx.run_until_parked();
    }
    let left_out = view.read_with(&vcx, |v, _| v.rows_left_out());
    assert!(left_out > 0, "rows far below are left out");
    let renders = |vcx: &VisualTestContext| view.read_with(vcx, |v, _| v.renders);
    let rendered = renders(&vcx);
    let list = view.read_with(&vcx, |v, _| v.scroll_offsets());
    vcx.simulate_event(ScrollWheelEvent {
        position: point(px(50.), px(20.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(-10.))),
        ..Default::default()
    });
    vcx.run_until_parked();
    assert_eq!(
        view.read_with(&vcx, |v, _| v.scroll_offsets()),
        list,
        "the body scrolled, not the panel's list"
    );
    assert!(
        renders(&vcx) > rendered,
        "the first step builds the rows past each edge"
    );
    assert!(
        view.read_with(&vcx, |v, _| v.rows_left_out()) < left_out,
        "rows it had left out are built again"
    );
}

/// Rows that stand apart (by margins of their own, as list and tree rows do,
/// and by their list's gap) keep their places whichever of them are left out:
/// one left out stood in without its margins, so a draw at rest moved the
/// rows after it up by them (8 points in Effects after a flick).
#[gpui::test]
fn rows_left_out_keep_the_space_around_them(cx: &mut TestAppContext) {
    const ROWS: u64 = 60;
    // Margins above and below, a row, and the list's gap.
    const PITCH: f32 = 1. + 20. + 2. + 3.;
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let page = || {
        let list = json!({"display":"flex","flexDirection":"column","width":100,"height":90,"gap":3});
        let mut ops = node_ops(1, 0, "scroll", json!({"id": "list", "style": list}), &[]);
        for i in 0..ROWS {
            let row = json!({"id": format!("spaced-{i}"), "style":
                {"height":20,"flexShrink":0,"marginTop":1,"marginBottom":2}});
            ops.extend(node_ops(2 + i, 1, "div", row, &[]));
        }
        synthetic(&rig, ops)
    };
    let (surface, runtime) = (page(), rig.runtime.clone());
    cx.executor().allow_parking();
    let (root, vcx) = cx.add_window_view(|window, cx| Slot {
        child: cx
            .new(|cx| SurfaceView::new(runtime, surface, tokens(), Default::default(), window, cx)),
    });
    let mut vcx = vcx.clone();
    let view = root.read_with(&vcx, |r, _| r.child.clone());
    let check = |vcx: &mut VisualTestContext, what: &str| {
        // Frames measure a few more rows each, as long as one is not known.
        for _ in 0..ROWS {
            vcx.run_until_parked();
            vcx.simulate_frame();
        }
        let (offset, list, max) = view.read_with(vcx, |v, _| v.test_scroll_state(1).unwrap());
        let content = f32::from(max.y + list.size.height);
        // From the first row's top to the last one's bottom.
        let all = (ROWS - 1) as f32 * PITCH + 20.;
        assert_eq!(content, all, "{what}: the content's height");
        for i in 0..ROWS {
            let top = list.top() + offset.y + px(1. + i as f32 * PITCH);
            if top + px(20.) > list.top() && top < list.bottom() {
                let row = bounds(vcx, &format!("spaced-{i}"));
                assert_eq!(row.top(), top, "{what}: where row {i} stands");
            }
        }
    };
    check(&mut vcx, "at the top");
    for to in [130., 700., 60., f32::MAX] {
        view.update(&mut vcx, |v, cx| v.review_scroll_to(to, cx));
        check(&mut vcx, &format!("scrolled to {to}"));
        assert!(view.read_with(&vcx, |v, _| v.rows_left_out()) > 0);
    }
    // A new tree forgets where the rows were, and places them by the rows
    // before them: the ones that show are still the ones built.
    view.update(&mut vcx, |v, cx| v.publish(page(), cx));
    settle(cx, |cx| !view.read_with(cx, |v, _| v.compiling()));
    check(&mut vcx, "published at the end");
}

/// PM-732: a panel whose own list takes the wheel (Properties) knows it is
/// being scrolled, so the list replays its steps as a layer; a hover the
/// rows move under the still pointer draws the panel once, on the step that
/// crosses a row, with no wash animating after it. The list stopped the
/// wheel before the panel saw it, and each step drew Properties three times.
#[gpui::test]
fn a_panel_scrolled_by_its_own_list_replays_the_steps(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let column = json!({"display":"flex","flexDirection":"column","width":100});
    let mut ops = node_ops(1, 0, "div", json!({ "style": column }), &[]);
    let list =
        json!({"display":"flex","flexDirection":"column","width":100,"height":90,"flexShrink":0});
    ops.extend(node_ops(2, 1, "scroll", json!({ "style": list }), &[]));
    // Rows that wash under the pointer (buttons) and hover groups.
    for i in 0..40u64 {
        let (kind, props, events): (_, _, &[&str]) = if i % 2 == 0 {
            (
                "button",
                json!({"id": format!("row-{i}"), "role": "button",
                "style":{"width":100,"height":20,"flexShrink":0}}),
                &["click"],
            )
        } else {
            (
                "div",
                json!({"id": format!("row-{i}"), "metadata": {"hoverGroup": true},
                "style":{"width":100,"height":20,"flexShrink":0}}),
                &[],
            )
        };
        ops.extend(node_ops(3 + i, 2, kind, props, events));
    }
    let mut surface = synthetic(&rig, ops);
    surface.panel = "inspector".into();
    let runtime = rig.runtime.clone();
    cx.executor().allow_parking();
    let (root, vcx) = cx.add_window_view(|window, cx| {
        let child = cx
            .new(|cx| SurfaceView::new(runtime, surface, tokens(), Default::default(), window, cx));
        // As Properties: the panel fits its body and scrolls in its list.
        let body = cx.new(|_| Body {
            child,
            handle: Default::default(),
            height: 100.,
        });
        BodyHolder { body }
    });
    let mut vcx = vcx.clone();
    vcx.run_until_parked();
    let body = root.read_with(&vcx, |r, _| r.body.clone());
    let view = body.read_with(&vcx, |b, _| b.child.clone());
    for _ in 0..2 {
        view.update(&mut vcx, |_, cx| cx.notify());
        vcx.run_until_parked();
    }
    let at = point(px(50.), px(50.));
    vcx.simulate_mouse_move(at, None, Modifiers::none());
    vcx.run_until_parked();
    // The wash under the pointer springs in (on the wall clock) and the rows
    // are measured, a few a frame: frames until both rest.
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(16));
        vcx.simulate_frame();
    }
    let renders = |vcx: &VisualTestContext| view.read_with(vcx, |v, _| v.renders);
    let list = |vcx: &VisualTestContext| view.read_with(vcx, |v, _| v.scroll_offsets());
    let wheel = |vcx: &mut VisualTestContext| {
        vcx.simulate_event(ScrollWheelEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), px(-5.))),
            ..Default::default()
        });
        vcx.run_until_parked();
        for _ in 0..3 {
            vcx.simulate_frame();
        }
    };
    wheel(&mut vcx);
    assert!(list(&vcx) > 0., "the panel's list took the step");
    assert!(
        view.read_with(&vcx, |v, _| v.scrolling()),
        "the panel knows it is scrolled"
    );
    let hovered = |vcx: &VisualTestContext| view.read_with(vcx, |v, _| v.hovered_row_for_test());
    let mut crossings = 0;
    for step in 1..9 {
        let (before, row, rendered) = (list(&vcx), hovered(&vcx), renders(&vcx));
        wheel(&mut vcx);
        assert!(list(&vcx) > before, "step {step} moved the list");
        let crossed = hovered(&vcx) != row;
        crossings += usize::from(crossed);
        assert_eq!(
            renders(&vcx),
            rendered + usize::from(crossed),
            "step {step}: replayed, or one draw where the hover crossed a row"
        );
    }
    assert!(crossings >= 1, "the steps crossed a row");
}

/// PM-732 review, PM-710 on screen: a scroll moves the hover with the rows
/// at once: one notch puts the next row under the still
/// pointer, and once the steps rest (no input) the panel draws again with
/// that row hovered. It kept the row the notch left until something else
/// drew the panel.
#[gpui::test]
fn a_scroll_moves_the_hover_with_the_rows_at_once(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let column = json!({"display":"flex","flexDirection":"column","width":100});
    let mut ops = node_ops(1, 0, "div", json!({ "style": column }), &[]);
    let list =
        json!({"display":"flex","flexDirection":"column","width":100,"height":90,"flexShrink":0});
    ops.extend(node_ops(2, 1, "scroll", json!({ "style": list }), &[]));
    for i in 0..40u64 {
        ops.extend(node_ops(
            3 + i,
            2,
            "div",
            json!({"id": format!("row-{i}"), "metadata": {"hoverGroup": true},
                "style":{"width":100,"height":20,"flexShrink":0}}),
            &[],
        ));
    }
    let mut surface = synthetic(&rig, ops);
    surface.panel = "inspector".into();
    let runtime = rig.runtime.clone();
    cx.executor().allow_parking();
    let (root, vcx) = cx.add_window_view(|window, cx| {
        let child = cx
            .new(|cx| SurfaceView::new(runtime, surface, tokens(), Default::default(), window, cx));
        let body = cx.new(|_| Body {
            child,
            handle: Default::default(),
            height: 100.,
        });
        BodyHolder { body }
    });
    let mut vcx = vcx.clone();
    vcx.run_until_parked();
    let body = root.read_with(&vcx, |r, _| r.body.clone());
    let view = body.read_with(&vcx, |b, _| b.child.clone());
    for _ in 0..2 {
        view.update(&mut vcx, |_, cx| cx.notify());
        vcx.run_until_parked();
    }
    let at = point(px(50.), px(50.));
    vcx.simulate_mouse_move(at, None, Modifiers::none());
    vcx.run_until_parked();
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(16));
        vcx.simulate_frame();
    }
    let hovered = |vcx: &VisualTestContext| view.read_with(vcx, |v, _| v.hovered_row_for_test());
    assert_eq!(
        hovered(&vcx).as_deref(),
        Some("row-2"),
        "the row under the pointer"
    );
    // One notch: the next row comes under the still pointer.
    vcx.simulate_event(ScrollWheelEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.), px(-20.))),
        ..Default::default()
    });
    vcx.run_until_parked();
    vcx.simulate_frame();
    assert!(view.read_with(&vcx, |v, _| v.scrolling()));
    assert_eq!(
        hovered(&vcx).as_deref(),
        Some("row-3"),
        "the row the notch moved under the pointer is hovered at once"
    );
    // No input: the steps rest, the hover where it is.
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    vcx.run_until_parked();
    assert!(
        !view.read_with(&vcx, |v, _| v.scrolling()),
        "the scroll ended"
    );
    assert_eq!(hovered(&vcx).as_deref(), Some("row-3"));
}

/// PM-732: a list in a scroller of its own panel (`scrollOwner: "parent"`,
/// Properties' Effects) is no scroller; one that owns its scroll is.
#[gpui::test]
fn a_list_whose_parent_scrolls_is_no_scroller(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(
        1,
        0,
        "scroll",
        json!({"style":{"width":100,"height":100}}),
        &[],
    );
    ops.extend(node_ops(
        2,
        1,
        "scroll",
        json!({"metadata":{"scrollOwner":"parent"}}),
        &[],
    ));
    ops.extend(node_ops(
        3,
        1,
        "scroll",
        json!({"metadata":{"scrollOwner":"self"}}),
        &[],
    ));
    let (view, vcx) = window(cx, &rig, synthetic(&rig, ops), Default::default());
    let scrolls = |id: u64| view.read_with(&vcx, |v, _| v.prepared.nodes[&id].scroll_y);
    assert!(scrolls(1), "the panel's scroller");
    assert!(!scrolls(2), "a list in it whose parent scrolls");
    assert!(scrolls(3), "a list that owns its scroll");
}

/// PM-702: evaluating a transition at rest (the workspace's corner fades)
/// does not tell its state it changed. A mutable borrow of the state did, on
/// every render of every fade, and the workspace that evaluated them drew
/// again on each scroll step.
#[gpui::test]
fn a_transition_at_rest_evaluates_without_notifying(cx: &mut TestAppContext) {
    let (_, vcx) = cx.add_window_view(|_, _| EmptyView);
    let mut vcx = vcx.clone();
    let motion = || gpui::Motion::new(Duration::from_millis(100));
    let state = vcx.update(|_, cx| cx.new(|_| gpui::TransitionState::new(1.0_f32, motion())));
    let told = std::rc::Rc::new(std::cell::Cell::new(0));
    let _observing = vcx.update(|_, cx| {
        let told = told.clone();
        cx.observe(&state, move |_, _| told.set(told.get() + 1))
    });
    for _ in 0..3 {
        vcx.update(|window, cx| {
            let fade = gpui::Transition::new(state.clone(), motion());
            assert_eq!(*fade.evaluate(window, cx), 1.0);
        });
        vcx.run_until_parked();
    }
    assert_eq!(told.get(), 0, "a resting transition is only read");
}
struct EmptyView;
impl Render for EmptyView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[gpui::test]
fn reply_folder_follows_the_bottom_but_keeps_a_reader_in_history(cx: &mut TestAppContext) {
    let rig = rig("agent", 1);
    let _ = publication(&rig);
    let page = |open: bool| {
        let mut ops = node_ops(
            1,
            0,
            "div",
            json!({
                "id":"agent-conversation", "metadata":{"scrollAnchor":"end","scrollToken":"same"},
                "style":{"display":"flex","flexDirection":"column","overflow":"scroll"}
            }),
            &[],
        );
        ops.extend(node_ops(
            2,
            1,
            "div",
            json!({
                "id":"earlier","style":{"height":900,"flexShrink":0}
            }),
            &[],
        ));
        ops.extend(node_ops(
            3,
            1,
            "div",
            json!({
                "id":"reply","style":{"height":56,"flexShrink":0}
            }),
            &[],
        ));
        ops.extend(node_ops(4, 1, "div", json!({
            "id":"folder","metadata":{"pmKit":{"agentFolder":open,"rows":3}},
            "style":{"display":"flex","flexDirection":"column","flexShrink":0,"overflow":"hidden"}
        }), &[]));
        let mut page = synthetic(&rig, ops);
        page.panel = "agent".into();
        page
    };
    let (view, mut vcx) = window(cx, &rig, page(false), Default::default());
    vcx.run_until_parked();
    let before = bounds(&mut vcx, "reply").top();
    let max_scroll = |vcx: &VisualTestContext| {
        view.read_with(vcx, |v, _| f32::from(v.test_scroll_state(1).unwrap().2.y))
    };
    let collapsed = max_scroll(&vcx);
    let height = 3. * tokens().metrics.agent_attachment;
    let change = |vcx: &mut VisualTestContext, open| {
        view.update(vcx, |v, cx| v.publish(page(open), cx));
        let deadline = Instant::now() + Duration::from_secs(10);
        let target = if open { height } else { 0. };
        loop {
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
            let delta = max_scroll(vcx) - collapsed;
            if !view.read_with(vcx, |v, _| v.compiling()) && (delta - target).abs() < 0.5 {
                return;
            }
            assert!(Instant::now() < deadline, "folder grew by {delta}, expected {target}");
            std::thread::sleep(Duration::from_millis(8));
        }
    };
    change(&mut vcx, true);
    let rise = f32::from(before - bounds(&mut vcx, "reply").top());
    assert!((rise - height).abs() < 1., "rise: {rise}");
    view.update(&mut vcx, |v, cx| v.review_scroll_to(240., cx));
    vcx.run_until_parked();
    for open in [false, true] {
        change(&mut vcx, open);
        assert_eq!(
            view.read_with(&vcx, |v, _| v.test_scroll_offset(1).unwrap().y),
            px(-240.)
        );
    }
}

#[test]
fn panel_layout_inputs_follow_the_published_tree() {
    let mut ops = node_ops(1, 0, "div", json!({"metadata":{"menuAnchor":true}}), &[]);
    ops.extend(node_ops(2, 1, "canvas", json!({"surface":"viewer"}), &[]));
    ops.extend(node_ops(
        3,
        1,
        "div",
        json!({"metadata":{"pmKit":{"presence":true,"closing":true}}}),
        &[],
    ));
    let mut surface = Surface::default();
    surface
        .apply(Commit {
            base_revision: 0,
            ops,
        })
        .unwrap();
    let table = crate::v4_compile::TokenTable::with_controls(tokens(), Default::default());
    let prepare =
        |tree| crate::v4_compile::Prepared::new_for_panel(Arc::new(tree), "viewer", &table);
    let before = prepare(surface.clone());
    assert!(before.anchors.contains(&1));
    assert_eq!(before.presences, vec![(3, false)]);
    assert_eq!(
        before.native_subtrees,
        std::collections::HashSet::from([0, 1, 2])
    );

    surface
        .apply(Commit {
            base_revision: surface.revision(),
            ops: vec![Op::Remove { id: 1 }],
        })
        .unwrap();
    let after = prepare(surface);
    assert!(after.anchors.is_empty());
    assert!(after.presences.is_empty());
    assert!(after.native_subtrees.is_empty());
}

/// Hand run 2: `<text>Marked {count} clips</text>` arrives as one text node
/// per piece. They draw as one run (not a line each), 0 included; a text
/// holding anything but words keeps its children.
#[test]
fn words_around_a_value_are_one_run() {
    let piece = |id: u64, parent: u64, words: &str| {
        let mut ops = node_ops(id, parent, "text", json!({}), &[]);
        ops.push(Op::SetText {
            id,
            text: words.into(),
        });
        ops
    };
    let mut ops = node_ops(1, 0, "div", json!({}), &[]);
    ops.extend(node_ops(2, 1, "text", json!({"id":"marked"}), &[]));
    ops.extend(piece(3, 2, "Marked "));
    ops.extend(piece(4, 2, "0"));
    ops.extend(piece(5, 2, " clips"));
    ops.extend(node_ops(6, 1, "text", json!({"id":"mixed"}), &[]));
    ops.extend(piece(7, 6, "Deleted "));
    ops.extend(node_ops(8, 6, "div", json!({}), &[]));
    let mut surface = Surface::default();
    surface
        .apply(Commit {
            base_revision: 0,
            ops,
        })
        .unwrap();
    let table = crate::v4_compile::TokenTable::with_controls(tokens(), Default::default());
    let prepared =
        crate::v4_compile::Prepared::new_for_panel(Arc::new(surface), "inspector", &table);
    let marked = prepared.node(2).unwrap();
    assert_eq!(marked.text.as_deref(), Some("Marked 0 clips"));
    assert!(marked.children.is_empty());
    let mixed = prepared.node(6).unwrap();
    assert_eq!(mixed.text, None);
    assert_eq!(mixed.children, vec![7, 8]);
}

/// Where each text block of a transcript starts in its message's quoted text:
/// controls hold no quotable words, `quoteText` stands for the drawn words,
/// and a message inside a message is part of both.
#[test]
fn quoted_blocks_are_placed_once_for_the_whole_tree() {
    let mut ops = node_ops(1, 0, "div", json!({"metadata":{"quoteSource":"a"}}), &[]);
    let text = |id: u64, parent: u64, words: &str| {
        let mut ops = node_ops(id, parent, "text", json!({}), &[]);
        ops.push(Op::SetText {
            id,
            text: words.into(),
        });
        ops
    };
    ops.extend(text(2, 1, "alpha"));
    ops.extend(node_ops(3, 1, "div", json!({}), &["click"]));
    ops.extend(text(4, 3, "control"));
    ops.extend(node_ops(
        5,
        1,
        "div",
        json!({"metadata":{"quoteText":"beta"}}),
        &[],
    ));
    ops.extend(text(6, 5, "be\u{200b}ta"));
    ops.extend(node_ops(
        7,
        1,
        "div",
        json!({"metadata":{"quoteSource":"b"}}),
        &[],
    ));
    ops.extend(text(8, 7, "gamma"));
    ops.extend(text(9, 1, "delta"));
    ops.extend(node_ops(
        10,
        3,
        "div",
        json!({"metadata":{"quoteSource":"c", "runs":[{"t":"inside", "b":true}]}}),
        &[],
    ));
    let mut surface = Surface::default();
    surface
        .apply(Commit {
            base_revision: 0,
            ops,
        })
        .unwrap();
    let surface = Arc::new(surface);
    let table = crate::v4_compile::TokenTable::with_controls(tokens(), Default::default());
    let prepared = crate::v4_compile::Prepared::new_for_panel(surface.clone(), "agent", &table);
    let quotes = &prepared.quotes;
    let placed = |id| {
        let block = quotes.block(id)?;
        Some((block.owner, block.offset, block.text.to_string()))
    };
    assert_eq!(placed(2), Some((1, 0, "alpha".into())));
    assert_eq!(placed(4), None, "a control's words are not quoted");
    assert_eq!(placed(6), Some((1, 6, "beta".into())));
    assert_eq!(placed(8), Some((7, 0, "gamma".into())));
    assert_eq!(placed(9), Some((1, 17, "delta".into())));
    assert_eq!(placed(10), Some((10, 0, "inside".into())));
    assert!(quotes.is_message(1));
    assert_eq!(quotes.block(6).unwrap().indices.display(2), 5);
    assert_eq!(quotes.text(1), "alpha\nbeta\ngamma\ndelta");
    assert_eq!(quotes.text(7), "gamma");
    let mut changed = (*surface).clone();
    changed
        .apply(Commit {
            base_revision: surface.revision(),
            ops: vec![Op::SetText {
                id: 2,
                text: "😀".into(),
            }],
        })
        .unwrap();
    let next = crate::v4_compile::Prepared::new_for_panel(Arc::new(changed), "agent", &table);
    assert_eq!(next.quotes.block(6).unwrap().offset, 5);
    assert_eq!(quotes.block(6).unwrap().offset, 6);
    let other = crate::v4_compile::Prepared::new_for_panel(surface, "inspector", &table);
    assert!(other.quotes.block(2).is_none());
}

/// A time in a reply is pressed as a link is: the playhead is sent there,
/// and words around it stay words to select.
#[gpui::test]
fn a_time_in_a_reply_sends_the_playhead_there(cx: &mut TestAppContext) {
    let rig = rig("agent", 1);
    let mut publication = publication(&rig);
    let mut ops = node_ops(
        1,
        0,
        "div",
        json!({"id":"quote-source-reply","metadata":{"quoteSource":"thread:reply"}}),
        &["select"],
    );
    ops.extend(node_ops(
        2,
        1,
        "div",
        json!({"id":"said","style":{"width":400},"metadata":{"quoteText":"0:12 is the cut",
            "runs":[{"t":"0:12","at":true,"href":"timeline:0:12"},{"t":" is the cut"}]}}),
        &[],
    ));
    // Another message beside it: a press belongs to the one it began on.
    ops.extend(node_ops(
        3,
        0,
        "div",
        json!({"id":"quote-source-asked","metadata":{"quoteSource":"thread:asked"}}),
        &["select"],
    ));
    ops.extend(node_ops(
        4,
        3,
        "div",
        json!({"metadata":{"quoteText":"Which cut?","runs":[{"t":"Which cut?","b":true}]}}),
        &[],
    ));
    let mut surface = Surface::default();
    surface.apply(Commit { base_revision: 0, ops }).unwrap();
    publication.surface = Arc::new(surface);
    cx.executor().allow_parking();
    let runtime = rig.runtime.clone();
    let (view, cx) = cx.add_window_view(|window, cx| {
        SurfaceView::new(runtime, publication, tokens(), Default::default(), window, cx)
    });
    let sent = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let seen = sent.clone();
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, go: &crate::v4_view::GoTo, _| {
            seen.borrow_mut().push(go.0.clone());
        })
    });
    cx.simulate_resize(size(px(500.), px(300.)));
    cx.run_until_parked();
    let said = bounds(cx, "said");
    let y = said.origin.y + said.size.height / 2.;
    cx.simulate_click(point(said.origin.x + px(60.), y), Default::default());
    cx.run_until_parked();
    assert!(sent.borrow().is_empty(), "the words beside it");
    cx.simulate_click(point(said.origin.x + px(8.), y), Default::default());
    cx.run_until_parked();
    assert_eq!(*sent.borrow(), ["0:12"]);
}

/// Each block used to walk the whole message on every redraw. Exercise
/// real frames and leave a wide margin for slower debug builds.
#[gpui::test]
fn a_long_reply_is_not_walked_again_for_every_block(cx: &mut TestAppContext) {
    let rig = rig("agent", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(
        1,
        0,
        "div",
        json!({"id":"quote-source-reply","metadata":{"quoteSource":"thread:reply"},
            "style":{"display":"flex","flexDirection":"column"}}),
        &["select"],
    );
    const BLOCKS: u64 = 1500;
    for i in 0..BLOCKS {
        let id = 2 + i;
        ops.extend(node_ops(id, 1, "text", json!({}), &[]));
        ops.push(Op::SetText {
            id,
            text: format!("Paragraph {i} of a long reply."),
        });
    }
    let mut first = synthetic(&rig, ops);
    first.panel = "agent".into();
    let (view, mut vcx) = window(cx, &rig, first, Default::default());
    vcx.run_until_parked();
    let (before, prepared) = view.read_with(&vcx, |v, _| (v.renders, v.prepared.clone()));
    assert_eq!(prepared.quotes.block(BLOCKS + 1).unwrap().owner, 1);
    let frame = (0..3)
        .map(|_| {
            let started = Instant::now();
            view.update(&mut vcx, |_, cx| cx.notify());
            vcx.run_until_parked();
            started.elapsed()
        })
        .min()
        .unwrap();
    view.read_with(&vcx, |v, _| {
        assert!(v.renders >= before + 3);
        assert!(std::rc::Rc::ptr_eq(&v.prepared, &prepared));
    });
    println!("a {BLOCKS}-block reply draws in {frame:?}");
    assert!(frame < Duration::from_secs(1), "a frame took {frame:?}");
}

#[gpui::test]
fn in_place_publication_requests_no_extra_settle_frames(cx: &mut TestAppContext) {
    let rig = rig("inspector", 1);
    let make = |text: &str, generation: u64| {
        let mut ops = node_ops(
            1,
            0,
            "div",
            json!({"style":{"display":"flex","flexDirection":"column"}}),
            &[],
        );
        ops.extend(node_ops(2, 1, "text", json!({}), &[]));
        ops.push(Op::SetText {
            id: 2,
            text: text.into(),
        });
        let mut pub_ = synthetic(&rig, ops);
        pub_.generation = generation;
        pub_
    };
    let (view, mut vcx) = window(cx, &rig, make("initial", 1), Default::default());
    vcx.run_until_parked();
    for _ in 0..8 {
        if vcx.update(|w, cx| w.simulate_next_frame(cx)) == 0 {
            break;
        }
        vcx.run_until_parked();
    }
    // In-place update with identical generation and no control/field changes
    // must draw once and schedule zero extra settle animation frames.
    let before_renders = view.read_with(&vcx, |v, _| v.renders);
    view.update(&mut vcx, |v, cx| v.publish(make("updated", 1), cx));
    settle(&mut vcx, |vcx| {
        view.read_with(vcx, |v, _| !v.compiling())
    });
    vcx.run_until_parked();
    assert!(view.read_with(&vcx, |v, _| v.renders) > before_renders);
    assert_eq!(
        vcx.update(|w, cx| w.simulate_next_frame(cx)),
        0,
        "in-place value publication must not request redundant settle frames"
    );

    // A realm generation restart still schedules settle frames.
    view.update(&mut vcx, |v, cx| v.publish(make("restarted", 2), cx));
    settle(&mut vcx, |vcx| {
        view.read_with(vcx, |v, _| !v.compiling())
    });
    vcx.run_until_parked();
    assert!(
        vcx.update(|w, cx| w.simulate_next_frame(cx)) > 0,
        "generation change must schedule a settle frame"
    );
}

/// An extension's panel taller than the dock gives it scrolls inside its
/// inset, so its last rows (a button under a long status line) are reached,
/// never cut off.
#[gpui::test]
fn an_extension_panel_taller_than_its_dock_scrolls(cx: &mut TestAppContext) {
    let rig = rig("viewer", 1);
    let _ = publication(&rig);
    let mut ops = node_ops(1, 0, "div", json!({"style":{"display":"flex","flexDirection":"column"}}), &[]);
    ops.extend(node_ops(2, 1, "div", json!({"style":{"height":500,"flexShrink":0}}), &[]));
    ops.extend(node_ops(3, 1, "div", json!({"style":{"height":20,"flexShrink":0}}), &[]));
    let first = synthetic(&rig, ops);
    cx.executor().allow_parking();
    let runtime = rig.runtime.clone();
    let (_view, mut vcx) = cx.add_window_view(|window, cx| {
        let mut v = SurfaceView::new(runtime, first, tokens(), Default::default(), window, cx);
        v.inset_body = true;
        v
    });
    vcx.simulate_resize(size(px(300.), px(200.)));
    vcx.run_until_parked();
    let body = bounds(&mut vcx, "v4-extension-body");
    assert!(body.bottom() <= px(200.), "the body stays in the panel: {body:?}");
    let last = bounds(&mut vcx, "n3");
    assert!(last.top() > body.bottom(), "the last row starts below the panel");
    for _ in 0..4 {
        vcx.simulate_event(ScrollWheelEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(-1000.))),
            ..Default::default()
        });
        vcx.run_until_parked();
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
    }
    let last = bounds(&mut vcx, "n3");
    assert!(last.bottom() <= body.bottom(), "wheeled to the end, it shows: {last:?} {body:?}");
}
