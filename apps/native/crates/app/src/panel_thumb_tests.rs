//! A side panel's scroll thumb, over a real panel body and real wheel events.
use crate::builtins::{PanelBody, PanelThumb};
use crate::v4_view::SurfaceView;
use crate::v4_view_tests::{node_ops, publication, rig, synthetic};
use gpui::{
    App, AppContext as _, Bounds, Context, Entity, HeadlessAppContext, IntoElement,
    ParentElement as _, Pixels, Render, ScrollDelta, ScrollHandle, ScrollWheelEvent, Styled as _,
    TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use pm_builtins::Publication;
use pm_design::{Scheme, Tokens};
use serde_json::json;
use std::{cell::Cell, collections::BTreeMap, rc::Rc, sync::Arc, time::Duration};

const WIDTH: f32 = 300.;
const HEIGHT: f32 = 200.;

/// A panel in its slot, put together as `Controller::builtin_panel` does.
struct Slot {
    view: Entity<SurfaceView>,
    tokens: Tokens,
    handle: ScrollHandle,
    thumbs: BTreeMap<String, Entity<PanelThumb>>,
    bodies: BTreeMap<String, Entity<PanelBody>>,
}
impl Slot {
    fn new(
        runtime: Arc<pm_builtins::Builtins>,
        first: Publication,
        tokens: Tokens,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let view = cx.new(|cx| {
            let mut view =
                SurfaceView::new(runtime, first, tokens.clone(), Default::default(), window, cx);
            view.grows = true;
            view
        });
        Self {
            view,
            tokens,
            handle: Default::default(),
            thumbs: Default::default(),
            bodies: Default::default(),
        }
    }
}
impl Render for Slot {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let thumb = PanelThumb::sync(
            &mut self.thumbs,
            "p",
            &self.handle,
            (WIDTH, HEIGHT),
            &self.tokens,
            cx,
        );
        self.view.update(cx, |v, _| {
            v.scrolls_in(&self.handle);
            v.placed_at(0.);
        });
        let body = PanelBody::around("p", &self.view, &self.handle, &thumb, HEIGHT, cx).sync(
            &mut self.bodies,
            "p",
            cx,
        );
        div()
            .relative()
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .overflow_hidden()
            .bg(gpui::rgb(self.tokens.colors.panel))
            .font_family(pm_design::TEXT_FONT)
            .child(PanelBody::shown(&body))
            .child(thumb)
    }
}

/// `rows` rows of 20 points.
fn rows(rig: &crate::v4_view_tests::Rig, rows: u64) -> Publication {
    let _ = publication(rig);
    let mut ops = node_ops(
        1,
        0,
        "div",
        json!({"style":{"display":"flex","flexDirection":"column"}}),
        &[],
    );
    for row in 0..rows {
        let id = 2 + row * 2;
        ops.extend(node_ops(
            id,
            1,
            "div",
            json!({"style":{"height":20,"flexShrink":0}}),
            &[],
        ));
        ops.extend(node_ops(id + 1, id, "text", json!({}), &[]));
        ops.push(pm_surface::Op::SetText {
            id: id + 1,
            text: format!("Row {}", row + 1),
        });
    }
    let mut first = synthetic(rig, ops);
    first.panel = "inspector".into();
    first
}

/// `rows` rows of 20 points in a list as tall as the panel's slot.
fn own_list(rig: &crate::v4_view_tests::Rig, rows: u64) -> Publication {
    let _ = publication(rig);
    let column = |height: f32| {
        json!({"style":{"display":"flex","flexDirection":"column","height":height,"flexShrink":0}})
    };
    let mut ops = node_ops(1, 0, "div", column(HEIGHT), &[]);
    ops.extend(node_ops(2, 1, "scroll", column(HEIGHT), &[]));
    for row in 0..rows {
        ops.extend(node_ops(
            3 + row,
            2,
            "div",
            json!({"style":{"height":20,"flexShrink":0}}),
            &[],
        ));
    }
    let mut first = synthetic(rig, ops);
    first.panel = "inspector".into();
    first
}

fn wheel(y: f32) -> ScrollWheelEvent {
    ScrollWheelEvent {
        position: point(px(WIDTH / 2.), px(HEIGHT / 2.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(y))),
        ..Default::default()
    }
}

struct Stage {
    slot: Entity<Slot>,
    thumb: Entity<PanelThumb>,
    /// Whether the thumb asked for a drawing since last looked at.
    asked: Rc<Cell<bool>>,
    _hears: gpui::Subscription,
    vcx: VisualTestContext,
    _rig: crate::v4_view_tests::Rig,
}
impl Stage {
    fn new(cx: &mut TestAppContext, count: u64) -> Self {
        Self::with(cx, |rig| rows(rig, count))
    }
    fn with(
        cx: &mut TestAppContext,
        panel: impl FnOnce(&crate::v4_view_tests::Rig) -> Publication,
    ) -> Self {
        cx.executor().allow_parking();
        let rig = rig("inspector", 1);
        let first = panel(&rig);
        let runtime = rig.runtime.clone();
        let (slot, vcx) = cx.add_window_view(|window, cx| {
            Slot::new(runtime, first, crate::v4_view_tests::tokens(), window, cx)
        });
        let mut vcx = vcx.clone();
        vcx.simulate_resize(size(px(WIDTH), px(HEIGHT)));
        // The body takes its content's height once that is measured.
        for _ in 0..8 {
            vcx.run_until_parked();
            vcx.update(|window, cx| window.simulate_next_frame(cx));
            slot.update(&mut vcx, |_, cx| cx.notify());
        }
        vcx.run_until_parked();
        let thumb = slot.read_with(&vcx, |s, _| s.thumbs["p"].clone());
        let asked = Rc::new(Cell::new(false));
        let heard = asked.clone();
        let _hears = vcx.update(|_, cx| cx.observe(&thumb, move |_, _| heard.set(true)));
        Self {
            slot,
            thumb,
            asked,
            _hears,
            vcx,
            _rig: rig,
        }
    }
    fn max(&self) -> f32 {
        self.slot
            .read_with(&self.vcx, |s, _| s.handle.max_offset().y.into())
    }
    fn offset(&self) -> f32 {
        self.slot
            .read_with(&self.vcx, |s, _| -f32::from(s.handle.offset().y))
    }
    fn renders(&self) -> usize {
        self.slot
            .read_with(&self.vcx, |s, cx| s.view.read(cx).renders)
    }
    fn held(&self) -> bool {
        self.thumb.read_with(&self.vcx, |t, cx| t.held(cx))
    }
    fn wheel(&mut self, y: f32) {
        self.vcx.simulate_event(wheel(y));
        self.vcx.run_until_parked();
    }
    fn drawn(&mut self) -> Option<Bounds<Pixels>> {
        self.vcx.debug_bounds("panel-thumb")
    }
    /// The panel is at `offset`, and the thumb is up and drawn there.
    fn shows_at(&mut self, offset: f32, step: &str) {
        assert_eq!(self.offset(), offset, "{step}: the panel's offset");
        assert!(self.held(), "{step}: the thumb is up");
        let max = self.max();
        let drawn = self.drawn().unwrap_or_else(|| panic!("{step}: no thumb"));
        // As long as the share of the content that shows, less its insets.
        let length = HEIGHT * HEIGHT / (HEIGHT + max);
        let top = (HEIGHT - length) * offset / max + 2.;
        assert!((f32::from(drawn.top()) - top).abs() < 0.6, "{step}: {drawn:?}, not at {top}");
        assert!((f32::from(drawn.size.height) - (length - 4.)).abs() < 0.6, "{step}: {drawn:?}");
    }
}

/// The thumb comes up on the first step, follows every one, stays at the
/// ends, follows a scroll back, and goes 900 ms after the last.
#[gpui::test]
fn a_panels_thumb_follows_its_scroll(cx: &mut TestAppContext) {
    let mut s = Stage::new(cx, 25);
    let max = s.max();
    assert_eq!(max, 300., "25 rows in a slot of 10");
    assert!(!s.held(), "nothing scrolled yet");

    s.wheel(-60.);
    s.shows_at(60., "the first step");
    assert!(s.asked.take());
    s.wheel(-60.);
    s.shows_at(120., "the middle");
    let renders = s.renders();
    s.wheel(-60.);
    s.shows_at(180., "the middle again");
    assert_eq!(s.renders(), renders, "a step draws the thumb, not the panel");

    // Back up within the hold.
    s.vcx.executor().advance_clock(Duration::from_millis(500));
    s.wheel(40.);
    s.shows_at(140., "back within the hold");

    // The hold runs from the last step.
    s.vcx.executor().advance_clock(Duration::from_millis(800));
    s.vcx.run_until_parked();
    assert!(s.held(), "800 ms after the last step");
    s.asked.take();
    s.vcx.executor().advance_clock(Duration::from_millis(150));
    s.vcx.run_until_parked();
    assert!(!s.held(), "950 ms after the last step");
    assert!(s.asked.take(), "it is drawn again to go");

    for (y, end, name) in [(1000., 0., "the top"), (-1000., max, "the bottom")] {
        s.wheel(y);
        s.shows_at(end, name);
        // A flick goes on there: the thumb stays, and is not drawn again.
        s.asked.take();
        for _ in 0..3 {
            s.wheel(y);
            assert!(!s.asked.take(), "{name}: drawn again");
        }
        s.shows_at(end, name);
    }
}

/// Properties fits its body and scrolls in a list of its own: each scroll
/// draws the panel once as it starts, and the steps after replay.
#[gpui::test]
fn a_scroll_of_a_panels_own_list_draws_it_once(cx: &mut TestAppContext) {
    let mut s = Stage::with(cx, |rig| own_list(rig, 60));
    let list = |s: &Stage| {
        s.slot
            .read_with(&s.vcx, |slot, cx| slot.view.read(cx).scroll_offsets())
    };
    for scroll in 1..4 {
        // The last scroll's settle, and the panel at rest again.
        s.vcx.executor().advance_clock(Duration::from_millis(900));
        s.vcx.run_until_parked();
        // Drawn a few times in a row, the body rests from recording for
        // sixty frames (`gpui::scroll_layer`): as on screen, those pass.
        for _ in 0..64 {
            s.slot.update(&mut s.vcx, |_, cx| cx.notify());
            s.vcx.run_until_parked();
        }
        let (from, renders) = (list(&s), s.renders());
        for step in 1..=6 {
            s.wheel(-4.);
            assert_eq!(list(&s), from + 4. * step as f32, "the list took the step");
            assert_eq!(s.renders(), renders + 1, "scroll {scroll}, step {step}");
        }
        assert_eq!(s.offset(), 0., "the body stays");
    }
}

/// A panel whose content fits has no thumb, however it is wheeled.
#[gpui::test]
fn a_panel_too_short_to_scroll_shows_no_thumb(cx: &mut TestAppContext) {
    let mut s = Stage::new(cx, 5);
    assert_eq!(s.max(), 0.);
    for y in [-60., 60., -1000.] {
        s.wheel(y);
        assert_eq!(s.offset(), 0.);
        assert!(!s.held() && !s.asked.take(), "wheeled by {y}");
        assert!(s.drawn().is_none(), "wheeled by {y}");
    }
}

/// The thumb after each kind of step, light and dark:
/// `PM_PANEL_CAPTURE=<dir> cargo test -p pm-native-app capture_panel_thumb -- --ignored`
#[test]
#[ignore = "writes PNGs; set PM_PANEL_CAPTURE"]
fn capture_panel_thumb() {
    let dir = std::env::var("PM_PANEL_CAPTURE").unwrap_or_else(|_| "/tmp/pm-shots/thumb".into());
    std::fs::create_dir_all(&dir).unwrap();
    for (name, scheme) in [("dark", Scheme::Dark), ("light", Scheme::Light)] {
        for (count, steps) in [
            (25, &[("rest", 0.), ("middle", -120.), ("back", 60.), ("bottom", -1000.), ("top", 1000.)][..]),
            (5, &[("short", -60.)][..]),
        ] {
            objc2::rc::autoreleasepool(|_| {
                let rig = rig("inspector", 1);
                let first = rows(&rig, count);
                let runtime = rig.runtime.clone();
                let mut cx = HeadlessAppContext::with_platform(
                    Arc::new(
                        gpui_parley::ParleyTextSystem::new(gpui_parley::SystemFonts::Load)
                            .with_automatic_optical_sizing(),
                    ),
                    Arc::new(()),
                    || {
                        Some(Box::new(
                            gpui_apple::metal_renderer::MetalHeadlessRenderer::new(),
                        ))
                    },
                );
                cx.allow_parking();
                let tokens = Tokens::new(scheme, Default::default());
                let window = cx
                    .open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
                        let slot = Slot::new(runtime, first, tokens, window, cx);
                        cx.new(|_| slot)
                    })
                    .unwrap();
                for _ in 0..8 {
                    cx.run_until_parked();
                    window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
                }
                cx.run_until_parked();
                for (step, y) in steps {
                    if *y != 0. {
                        cx.simulate_event(window.into(), wheel(*y));
                        cx.run_until_parked();
                    }
                    cx.capture_screenshot(window.into())
                        .unwrap()
                        .save(format!("{dir}/thumb-{step}-{name}.png"))
                        .unwrap();
                }
            });
        }
    }
}
