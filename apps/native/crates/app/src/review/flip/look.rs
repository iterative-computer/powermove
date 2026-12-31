//! What lies over the client's video in the viewer, where the edit has its
//! handles, guides and comments: it moves the picture and takes nothing else.
use super::{Controller, commands::told};
use crate::{gizmo::{Navigate, ZoomInput}, v4_view::PanelDrag};
use gpui::{
    AnyView, AppContext as _, Context, Empty, ExternalPaths, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, PinchEvent,
    Pixels, Point, Render, ScrollWheelEvent, Styled as _, WeakEntity, Window, div,
};

/// The edit's own surfaces over the viewer.
const OWN: [&str; 3] = ["viewer.gizmos", "viewer.overlays", "viewer.comments"];

struct Look {
    controller: WeakEntity<Controller>,
    zoom: ZoomInput,
    /// Where the pointer was last while it drags the picture.
    drags: Option<Point<Pixels>>,
}
impl Look {
    /// The middle button drags the picture, and the first one with the Hand.
    fn press(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let hand = || self.controller.upgrade().is_some_and(|v| v.read(cx).tool == "toolHand");
        if event.button == MouseButton::Middle || event.button == MouseButton::Left && hand() {
            self.drags = Some(event.position);
        }
    }
    fn drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(was) = self.drags.take() else { return };
        // Let go outside of the viewer.
        if event.pressed_button.is_none() {
            return;
        }
        self.drags = Some(event.position);
        self.navigate(Some(Navigate::Pan(event.position - was)), cx);
    }
    fn navigate(&mut self, change: Option<Navigate>, cx: &mut Context<Self>) {
        if let Some(change) = change {
            let _ = self.controller.update(cx, |v, cx| v.navigate(change, cx));
        }
    }
}
impl Render for Look {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("review-look")
            .size_full()
            .on_mouse_down(MouseButton::Left, cx.listener(|s, event, _, cx| s.press(event, cx)))
            .on_mouse_down(MouseButton::Middle, cx.listener(|s, event, _, cx| s.press(event, cx)))
            .on_mouse_move(cx.listener(|s, event, _, cx| s.drag(event, cx)))
            .on_scroll_wheel(cx.listener(|s, event: &ScrollWheelEvent, window, cx| {
                s.navigate(s.zoom.navigates(event, window.line_height()), cx);
            }))
            .on_pinch(cx.listener(|s, event: &PinchEvent, _, cx| {
                let change = s.zoom.pinch(event);
                s.navigate(change, cx);
            }))
            .on_drop(cx.listener(|s, _: &ExternalPaths, _, cx| s.refuse(cx)))
            .on_drop(cx.listener(|s, _: &PanelDrag, _, cx| s.refuse(cx)))
    }
}
impl Look {
    fn refuse(&mut self, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let _ = self.controller.update(cx, told);
    }
}
pub(crate) fn put(v: &mut Controller, cx: &mut Context<Controller>) {
    let controller = cx.entity().downgrade();
    let look: AnyView = cx.new(|_| Look { controller, zoom: ZoomInput::default(), drags: None }).into();
    let nothing: AnyView = cx.new(|_| Empty).into();
    {
        let mut views = v.builtins.natives.views.borrow_mut();
        for own in OWN {
            views.insert(own.into(), if own == OWN[0] { look.clone() } else { nothing.clone() });
        }
    }
    drawn_again(v, cx);
}
pub(super) fn take_away(v: &Controller, cx: &mut Context<Controller>) {
    let own = [
        v.builtins.gizmos.clone().map(AnyView::from),
        v.builtins.overlays.clone().map(AnyView::from),
        v.builtins.comments.clone().map(AnyView::from),
    ];
    {
        let mut views = v.builtins.natives.views.borrow_mut();
        for (id, own) in OWN.into_iter().zip(own) {
            match own {
                Some(own) => views.insert(id.into(), own),
                None => views.remove(id),
            };
        }
    }
    drawn_again(v, cx);
}
fn drawn_again(v: &Controller, cx: &mut Context<Controller>) {
    // Its lines are drawn over the picture, whether it is there or not.
    if let Some(gizmos) = &v.builtins.gizmos {
        gizmos.update(cx, |g, cx| g.redraw(cx));
    }
    if let Some(viewer) = v.builtins.views.get("viewer") {
        viewer.update(cx, |_, cx| cx.notify());
    }
}
