//! P-LIVE-FILL: a live quad shows what its fill answers in every frame drawn
//! after a change, whether the view holding it is replayed whole or its
//! scroll layer is replayed shifted, and neither draws the view again.
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, PaintQuad, ParentElement, Render,
    ScrollDelta, ScrollHandle, ScrollWheelEvent, StatefulInteractiveElement, StyleRefinement,
    Styled, TestAppContext, VisualTestContext, Window, canvas, div, point, px, rgb, rgba,
};
use pm_design::Tokens;
use pm_shell::motion::Washes;
use std::{cell::Cell, rc::Rc};

/// The live quad is found by its width in the drawn scene.
const LIVE: f32 = 37.;

struct Panel {
    washes: Washes<u8>,
    handle: ScrollHandle,
    layer: bool,
    renders: Rc<Cell<usize>>,
}
impl Render for Panel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let washes = self.washes.clone();
        div()
            .id("panel")
            .w(px(100.))
            .h(px(200.))
            .overflow_y_scroll()
            .track_scroll(&self.handle)
            .when(self.layer, |d| d.scroll_layer())
            .child(
                div().flex_none().h(px(40.)).w(px(LIVE)).bg(rgb(0x101010)).child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            window.paint_live_quad(PaintQuad::new(bounds), move || {
                                let wash = washes.amount(1);
                                (wash > 0.).then(|| {
                                    rgba(0xffffff00 | (wash * 255.).round() as u32).into()
                                })
                            });
                        },
                    )
                    .size_full(),
                ),
            )
            .child(div().flex_none().h(px(900.)).w_full())
    }
}
struct Root(Entity<Panel>);
impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(self.0.clone().cached(StyleRefinement::default().w(px(100.)).h(px(200.))))
    }
}

/// The quads as wide as the live one, as drawn: the ground under it, and the
/// live quad itself where it fills.
fn drawn(vcx: &mut VisualTestContext) -> Vec<f32> {
    vcx.update(|window, _| {
        let scale = window.scale_factor();
        window
            .painted_quads()
            .into_iter()
            .filter(|q| (q.bounds.size.width.0 / scale - LIVE).abs() < 0.01)
            .map(|q| q.bounds.origin.y.0 / scale)
            .collect()
    })
}

fn check(cx: &mut TestAppContext, layer: bool) {
    let (washes, handle, renders) = (Washes::default(), ScrollHandle::new(), Rc::new(Cell::new(0)));
    let (_, vcx) = cx.add_window_view(|_, cx| {
        Root(cx.new(|_| Panel {
            washes: washes.clone(),
            handle: handle.clone(),
            layer,
            renders: renders.clone(),
        }))
    });
    let mut vcx = vcx.clone();
    vcx.run_until_parked();
    let once = renders.get();
    assert_eq!(drawn(&mut vcx), [0.], "unwashed: only the ground");
    vcx.update(|window, _| washes.set(1, true, window));
    vcx.run_until_parked();
    assert_eq!(drawn(&mut vcx), [0., 0.], "the wash over it");
    vcx.update(|window, _| washes.set(1, false, window));
    vcx.run_until_parked();
    assert_eq!(drawn(&mut vcx), [0.], "and gone");
    assert_eq!(renders.get(), once, "the panel was not drawn again");
    if !layer {
        return;
    }
    vcx.simulate_event(ScrollWheelEvent {
        position: point(px(50.), px(60.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(-10.))),
        ..Default::default()
    });
    vcx.update(|window, _| washes.set(1, true, window));
    vcx.run_until_parked();
    assert_eq!(drawn(&mut vcx), [-10., -10.], "it scrolls with its row");
    assert_eq!(renders.get(), once, "replayed, not drawn again");
}

#[gpui::test]
fn a_replayed_view_fills_its_live_quads_anew(cx: &mut TestAppContext) {
    check(cx, false);
}

#[gpui::test]
fn a_replayed_scroll_layer_fills_its_live_quads_anew(cx: &mut TestAppContext) {
    check(cx, true);
}

/// A wash runs to its end in frames that draw no view, then asks for no more.
#[gpui::test]
fn a_wash_animates_without_drawing_its_view(cx: &mut TestAppContext) {
    let (washes, renders) = (Washes::default(), Rc::new(Cell::new(0)));
    let (_, vcx) = cx.add_window_view(|_, cx| {
        Root(cx.new(|_| Panel {
            washes: washes.clone(),
            handle: ScrollHandle::new(),
            layer: false,
            renders: renders.clone(),
        }))
    });
    let mut vcx = vcx.clone();
    vcx.run_until_parked();
    let once = renders.get();
    let tokens = Tokens::new(pm_design::Scheme::Dark, Default::default());
    vcx.update(|window, _| washes.hover(1, true, &tokens, window));
    let mut frames = 0;
    while vcx.update(|window, cx| window.simulate_next_frame(cx)) > 0 {
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(8));
        frames += 1;
        assert!(frames < 1000, "the wash never rests");
    }
    assert!(frames > 1, "it animates");
    assert_eq!(washes.amount(1), 1.);
    assert_eq!(drawn(&mut vcx).len(), 2);
    assert_eq!(renders.get(), once, "the panel was not drawn again");
}
