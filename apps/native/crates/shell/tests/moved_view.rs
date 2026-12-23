//! P-MOVED-VIEW: a cached view its parent moves (a panel in a dock's
//! scrolling column) replays its last drawing at the new place, exactly as a
//! view drawn there draws: its content, its clips and the region its hosted
//! controls sit in, under a clip that changes with the place (a sticky header
//! over it, fades at the column's edges).
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, MouseMoveEvent, ParentElement,
    Pixels, Render, ScrollDelta, ScrollHandle, ScrollWheelEvent, SlotRegionGeometry,
    StatefulInteractiveElement, StyleRefinement, Styled, TestAppContext, VisualTestContext, Window,
    div, point, px, rgb,
};
use std::{cell::Cell, rc::Rc};

const ROWS: usize = 30;
const COLUMN: f32 = 300.;
const HEADER: f32 = 24.;

/// Thirty rows of 40 points, each a rounded clip over a wider fill.
struct Panel {
    handle: ScrollHandle,
    renders: Rc<Cell<usize>>,
    entered: Rc<Cell<Option<usize>>>,
    /// The body is shorter than the rows: it scrolls them itself.
    short: bool,
}
impl Render for Panel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let entered = self.entered.clone();
        div()
            .id("body")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.handle)
            .scroll_layer()
            .children((0..ROWS).map(move |i| {
                let entered = entered.clone();
                div()
                    .id(i)
                    .flex_none()
                    .h(px(40.))
                    .w_full()
                    .p(px(4.))
                    .on_mouse_move(move |_, _, _| entered.set(Some(i)))
                    .child(
                        div()
                            .size_full()
                            .overflow_hidden()
                            .rounded(px(6.))
                            .bg(rgb(0x202020 + i as u32))
                            .child(div().w(px(500.)).h(px(20.)).bg(rgb(0x402020 + i as u32))),
                    )
            }))
    }
}

struct Column {
    panel: Entity<Panel>,
    top: f32,
    /// Off: the panel is drawn at every place (what the replay must match).
    moves: bool,
    reach: f32,
}
impl Render for Column {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let height = if self.panel.read(cx).short {
            400.
        } else {
            ROWS as f32 * 40.
        };
        // The header stays at the column's top while the panel passes it.
        let header = self.top.max(0.);
        let body = header + HEADER;
        let reach = self.reach;
        let panel = self.panel.clone();
        div().size_full().child(
            div()
                .id("column")
                .relative()
                .w(px(200.))
                .h(px(COLUMN))
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(body))
                        .w_full()
                        .h(px((self.top + HEADER + height - body).max(0.)))
                        .overflow_hidden()
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(self.top + HEADER - body))
                                .w_full()
                                .h(px(height))
                                .map(|d| {
                                    if self.moves {
                                        d.child(
                                            panel
                                                .cached(StyleRefinement::default().size_full())
                                                .moves(move |_| Some(px(reach))),
                                        )
                                    } else {
                                        d.child(panel)
                                    }
                                }),
                        ),
                ),
        )
    }
}

struct Stage {
    column: Entity<Column>,
    renders: Rc<Cell<usize>>,
    entered: Rc<Cell<Option<usize>>>,
    vcx: VisualTestContext,
}
impl Stage {
    fn new(cx: &mut TestAppContext, moves: bool, reach: f32, short: bool) -> Self {
        let (renders, entered) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(None)));
        let (r, e) = (renders.clone(), entered.clone());
        let (column, vcx) = cx.add_window_view(move |_, cx| Column {
            panel: cx.new(|_| Panel {
                handle: ScrollHandle::new(),
                renders: r,
                entered: e,
                short,
            }),
            top: 0.,
            moves,
            reach,
        });
        let mut vcx = vcx.clone();
        vcx.run_until_parked();
        Self {
            column,
            renders,
            entered,
            vcx,
        }
    }
    fn place(&mut self, top: f32) {
        self.column.update(&mut self.vcx, |c, cx| {
            c.top = top;
            cx.notify();
        });
        self.vcx.run_until_parked();
    }
    fn settle(&mut self) {
        self.vcx
            .executor()
            .advance_clock(std::time::Duration::from_millis(400));
        self.vcx.run_until_parked();
    }
    /// What shows: every quad drawn, its clip and its colour.
    fn drawn(&mut self) -> Vec<String> {
        self.vcx.update(|window, _| {
            let mut quads: Vec<String> = window
                .painted_quads()
                .into_iter()
                .filter(|q| !q.bounds.intersect(&q.content_mask.bounds).is_empty())
                .map(|q| {
                    // A clip's shape matters only where it rounds corners.
                    let m = &q.content_mask;
                    let shape = (m.corner_radii.top_left.0 > 0.)
                        .then(|| format!("{:?} {:?}", m.shape, m.corner_radii));
                    format!(
                        "{:?} clip {:?} fade {:?} {shape:?} {:?}",
                        q.bounds, m.bounds, m.fade_out, q.background
                    )
                })
                .collect();
            quads.sort();
            quads
        })
    }
    fn region(&mut self) -> Vec<(gpui::Bounds<Pixels>, gpui::Point<Pixels>, [Pixels; 2])> {
        let regions: Vec<SlotRegionGeometry> =
            self.vcx.update(|window, _| window.slot_region_geometry());
        regions
            .into_iter()
            .map(|r| (r.frame, r.origin, r.fade))
            .collect()
    }
    /// The row a pointer at `y` moves over.
    fn row_at(&mut self, y: f32) -> Option<usize> {
        self.entered.set(None);
        self.vcx.simulate_event(MouseMoveEvent {
            position: point(px(100.), px(y)),
            ..Default::default()
        });
        self.entered.get()
    }
}

/// Every step is as a plain draw draws it, and none inside the recording
/// draws the panel.
#[gpui::test]
fn a_moved_panel_replays_as_drawn_there(cx: &mut TestAppContext) {
    let mut moved = Stage::new(cx, true, f32::MAX, false);
    let mut plain = Stage::new(cx, false, 0., false);
    assert_eq!(moved.drawn(), plain.drawn(), "at rest");
    let before = moved.renders.get();
    for top in [-10., -50.5, -120., -200.25, -90., 0., 30., 60.] {
        moved.place(top);
        plain.place(top);
        assert_eq!(moved.drawn(), plain.drawn(), "at {top}");
        assert_eq!(
            moved.region(),
            plain.region(),
            "the controls' region at {top}"
        );
        assert_eq!(
            moved.row_at(150.),
            plain.row_at(150.),
            "the row under the pointer at {top}"
        );
        assert!(moved.entered.get().is_some());
    }
    assert_eq!(moved.renders.get(), before, "no step draws the panel");
    moved.settle();
    assert_eq!(
        moved.renders.get(),
        before + 1,
        "drawn once when the steps stop"
    );
    assert_eq!(moved.drawn(), plain.drawn(), "settled");
}

/// A step past what was recorded, or past the rows that were built, draws.
#[gpui::test]
fn a_step_past_the_recording_draws_the_panel(cx: &mut TestAppContext) {
    for reach in [f32::MAX, 60.] {
        let mut moved = Stage::new(cx, true, reach, false);
        let mut plain = Stage::new(cx, false, 0., false);
        let before = moved.renders.get();
        for top in [-50., -100., -400., -450., -900., -20.] {
            moved.place(top);
            plain.place(top);
            assert_eq!(moved.drawn(), plain.drawn(), "reach {reach} at {top}");
        }
        let drawn = moved.renders.get() - before;
        assert!((2..6).contains(&drawn), "reach {reach}: drew {drawn} times");
    }
}

/// A panel that also scrolls itself: its own steps still replay, and moving
/// it draws what a plain draw draws.
#[gpui::test]
fn a_panel_that_scrolls_itself_keeps_its_own_layer(cx: &mut TestAppContext) {
    let mut moved = Stage::new(cx, true, f32::MAX, true);
    let mut plain = Stage::new(cx, false, 0., true);
    let wheel = |stage: &mut Stage, by: f32| {
        stage.vcx.simulate_event(ScrollWheelEvent {
            position: point(px(100.), px(150.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(by))),
            ..Default::default()
        });
        stage.vcx.run_until_parked();
    };
    // Its first full draw after the one that found the layer keeps it.
    for stage in [&mut moved, &mut plain] {
        stage.place(-20.);
        wheel(stage, -10.);
        stage.settle();
    }
    let before = moved.renders.get();
    for by in [-20., -30.5, 12.] {
        wheel(&mut moved, by);
        wheel(&mut plain, by);
        assert_eq!(moved.drawn(), plain.drawn());
    }
    assert_eq!(moved.renders.get(), before, "its own steps replay");
    for top in [-60., 10.] {
        moved.place(top);
        plain.place(top);
        assert_eq!(moved.drawn(), plain.drawn(), "at {top}");
        assert_eq!(moved.region(), plain.region(), "at {top}");
    }
}
