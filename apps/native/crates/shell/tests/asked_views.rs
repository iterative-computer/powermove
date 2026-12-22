//! P-ASKED: a press, a focus move, a shortcut and a drag's moves draw again
//! only the cached views they can change, not every view in the window.
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    Keystroke, Modifiers, MouseButton, ParentElement, Pixels, Point, Render,
    StatefulInteractiveElement, StyleRefinement, Styled, TestAppContext, VisualTestContext, Window,
    div, point, px, rgb,
};
use std::{cell::Cell, rc::Rc};

#[derive(Clone)]
struct Payload;
struct Ghost;
impl Render for Ghost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size(px(8.)).bg(rgb(0x00ff00))
    }
}

/// A button with a hover, a press and a focus look, 100 points square.
struct Panel {
    focus: FocusHandle,
    /// Another panel's focus, whose state this one shows.
    watches: Option<FocusHandle>,
    takes_drops: bool,
    drags: bool,
    clicks: Rc<Cell<usize>>,
    renders: Rc<Cell<usize>>,
}
impl Render for Panel {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let clicks = self.clicks.clone();
        let watched = self.watches.as_ref().is_some_and(|f| f.is_focused(window));
        div()
            .id("button")
            .size_full()
            .track_focus(&self.focus)
            .bg(rgb(if watched { 0x0000ff } else { 0x202020 }))
            .hover(|s| s.bg(rgb(0x303030)))
            .active(|s| s.bg(rgb(0x404040)))
            .focus(|s| s.border_1().border_color(rgb(0xffffff)))
            .on_click(move |_, _, _| clicks.set(clicks.get() + 1))
            .when(self.drags, |d| d.on_drag(Payload, |_, _, _, cx| cx.new(|_| Ghost)))
            .when(self.takes_drops, |d| {
                d.drag_over::<Payload>(|s, _, _, _| s.bg(rgb(0xff0000)))
                    .on_drop(|_: &Payload, _, _| {})
            })
    }
}

struct Row(Vec<Entity<Panel>>);
impl Render for Row {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().flex().children(self.0.iter().map(|p| {
            div()
                .size(px(100.))
                .child(p.clone().cached(StyleRefinement::default().size_full()))
        }))
    }
}

struct Stage {
    panels: Vec<Entity<Panel>>,
    vcx: VisualTestContext,
}
impl Stage {
    fn new(cx: &mut TestAppContext, with: impl Fn(usize, &mut Panel, &[FocusHandle]) + 'static) -> Self {
        let mut stage = Self::raw(cx, with);
        stage.moved(point(px(350.), px(400.)), None);
        stage.drawn();
        stage
    }
    fn raw(cx: &mut TestAppContext, with: impl Fn(usize, &mut Panel, &[FocusHandle]) + 'static) -> Self {
        let (row, vcx) = cx.add_window_view(move |_, cx| {
            let focuses: Vec<_> = (0..4).map(|_| cx.focus_handle()).collect();
            Row((0..4)
                .map(|i| {
                    cx.new(|_| {
                        let mut panel = Panel {
                            focus: focuses[i].clone(),
                            watches: None,
                            takes_drops: false,
                            drags: false,
                            clicks: Default::default(),
                            renders: Default::default(),
                        };
                        with(i, &mut panel, &focuses);
                        panel
                    })
                })
                .collect())
        });
        let mut vcx = vcx.clone();
        vcx.run_until_parked();
        let panels = row.read_with(&vcx, |r, _| r.0.clone());
        Self { panels, vcx }
    }
    /// Which panels rendered since the last call; the frame must look as one
    /// that draws every view does.
    fn drawn(&mut self) -> Vec<usize> {
        self.vcx.run_until_parked();
        let take = |s: &mut Self| -> Vec<usize> {
            (0..4)
                .filter(|i| {
                    s.panels[*i].read_with(&s.vcx, |p, _| p.renders.replace(0) > 0)
                })
                .collect()
        };
        let drawn = take(self);
        let shown = self.vcx.update(|w, _| w.painted_primitives());
        self.vcx.update(|w, _| w.refresh());
        self.vcx.run_until_parked();
        assert_eq!(shown, self.vcx.update(|w, _| w.painted_primitives()));
        assert_eq!(take(self), [0, 1, 2, 3], "a refresh draws every view");
        drawn
    }
    fn focus(&mut self, i: usize) {
        let focus = self.panels[i].read_with(&self.vcx, |p, _| p.focus.clone());
        self.vcx.update(|w, cx| w.focus(&focus, cx));
    }
    fn moved(&mut self, at: Point<Pixels>, held: Option<MouseButton>) {
        self.vcx.simulate_mouse_move(at, held, Modifiers::none());
    }
}
fn over(i: usize) -> Point<Pixels> {
    point(px(100. * i as f32 + 50.), px(50.))
}

/// The panel comes up under the pointer (at the window's corner), hovered
/// before the pointer ever moved over it.
#[gpui::test]
fn a_hover_drawn_without_a_move_goes_when_the_pointer_leaves(cx: &mut TestAppContext) {
    let mut s = Stage::raw(cx, |_, _, _| ());
    s.drawn();
    s.moved(point(px(350.), px(400.)), None);
    assert_eq!(s.drawn(), [0]);
}

#[gpui::test]
fn a_press_draws_the_view_it_lands_in(cx: &mut TestAppContext) {
    let mut s = Stage::new(cx, |_, _, _| ());
    s.moved(over(1), None);
    assert_eq!(s.drawn(), [1], "hovered");
    // The press also takes the focus.
    s.vcx.simulate_mouse_down(over(1), MouseButton::Left, Modifiers::none());
    assert_eq!(s.drawn(), [1], "pressed");
    s.vcx.simulate_mouse_up(over(1), MouseButton::Left, Modifiers::none());
    assert_eq!(s.drawn(), [1], "let go");
    assert_eq!(s.panels[1].read_with(&s.vcx, |p, _| p.clicks.get()), 1);
}

#[gpui::test]
fn a_focus_move_draws_the_views_it_leaves_and_reaches(cx: &mut TestAppContext) {
    // Panel 3 shows whether panel 0 has the focus.
    let mut s = Stage::new(cx, |i, p, f| {
        if i == 3 {
            p.watches = Some(f[0].clone());
        }
    });
    s.focus(1);
    assert_eq!(s.drawn(), [1]);
    s.focus(2);
    assert_eq!(s.drawn(), [1, 2]);
    s.focus(0);
    assert_eq!(s.drawn(), [0, 2, 3], "the watcher asked about panel 0");
    s.vcx.update(|w, cx| w.blur(cx));
    assert_eq!(s.drawn(), [0, 3]);
}

#[gpui::test]
fn a_key_draws_the_hovered_view(cx: &mut TestAppContext) {
    let mut s = Stage::new(cx, |_, _, _| ());
    s.moved(over(2), None);
    s.drawn();
    s.vcx.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse("f13").unwrap(),
        is_held: false,
        prefer_character_input: false,
    });
    assert_eq!(s.drawn(), [2], "keys take the hover off");
    s.moved(over(2) + point(px(1.), px(0.)), None);
    assert_eq!(s.drawn(), [2], "the pointer brings it back");
}

#[gpui::test]
fn a_drag_draws_the_views_it_passes_over(cx: &mut TestAppContext) {
    let mut s = Stage::new(cx, |i, p, _| {
        p.drags = i == 0;
        p.takes_drops = i == 2;
    });
    s.vcx.simulate_mouse_down(over(0), MouseButton::Left, Modifiers::none());
    s.moved(over(0) + point(px(10.), px(0.)), Some(MouseButton::Left));
    s.drawn();
    s.moved(over(1), Some(MouseButton::Left));
    s.drawn();
    s.moved(over(1) + point(px(5.), px(0.)), Some(MouseButton::Left));
    assert!(!s.drawn().contains(&3), "a view the drag is not over keeps its drawing");
    s.moved(over(2), Some(MouseButton::Left));
    assert!(s.drawn().contains(&2), "the target shows the drag over it");
    s.moved(point(px(350.), px(300.)), Some(MouseButton::Left));
    assert!(s.drawn().contains(&2), "and lets it go");
    s.vcx.simulate_mouse_up(point(px(350.), px(300.)), MouseButton::Left, Modifiers::none());
    s.drawn();
}
