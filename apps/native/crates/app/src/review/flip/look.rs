//! What lies over the client's video in the viewer, where the edit has its
//! handles, guides and comments: it moves the picture and takes nothing else.
use super::{Controller, commands::told};
use crate::{gizmo::{Navigate, ZoomInput}, v4_view::PanelDrag};
use gpui::{
    AnyView, AppContext as _, Context, Empty, ExternalPaths, InteractiveElement as _, IntoElement, PinchEvent, Render, ScrollWheelEvent, Styled as _,
    WeakEntity, Window, div,
};

/// The edit's own surfaces over the viewer.
const OWN: [&str; 3] = ["viewer.gizmos", "viewer.overlays", "viewer.comments"];

struct Look {
    controller: WeakEntity<Controller>,
    zoom: ZoomInput,
}
impl Look {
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
    let look: AnyView = cx.new(|_| Look { controller, zoom: ZoomInput::default() }).into();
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
