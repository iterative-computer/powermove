//! Powermove's own panels inside a custom interface.
//!
//! `<Panel id="timeline">` (powermove/components) marks where the extension
//! that has the whole window wants a panel: any panel of the editor, drawn by
//! the same code as in a dock, with its keyboard, menus and native layers.
//! The shell counts it as open and shown, so everything that follows a panel
//! (the playhead, the Agent's dock state, an extension's mount) follows it
//! here too.
use crate::session::{Bridge, Controller};
use gpui::{prelude::*, *};
use pm_design::Text;
use pm_shell::{integration::Integration, kit::Recipes, layout::Rect};
use serde_json::Value;
use std::{cell::Cell, rc::Rc};

/// The `<canvas surface>` that stands for a panel.
pub(crate) const SURFACE: &str = "panel.slot";

/// Which panel a slot shows, and how.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Slot {
    pub panel: SharedString,
    /// Its header (title, buttons, menus) above its body, as in a dock.
    pub header: bool,
}
impl Slot {
    /// `None` for what no slot may show: Settings stays Powermove's, and the
    /// picture is `<Viewer>`'s.
    pub fn read(metadata: Option<&Value>) -> Option<Self> {
        let panel = metadata?.get("panel")?.as_str().map(str::trim).filter(|id| !id.is_empty())?;
        if panel.eq_ignore_ascii_case("settings") || panel == "viewer" {
            return None;
        }
        Some(Self {
            panel: panel.to_owned().into(),
            header: metadata.and_then(|m| m.get("header")).and_then(Value::as_bool) != Some(false),
        })
    }
}

/// Where the panel is drawn from, given its slot. Its code is told a place
/// with a header above the body: without one drawn, that part lies above the
/// slot.
fn told(slot: Rect, header: bool, height: f32) -> Rect {
    if header { slot } else { Rect { y: slot.y - height, h: slot.h + height, ..slot } }
}

/// One panel in its slot.
pub(crate) struct PanelSlot {
    controller: Entity<Controller>,
    slot: Slot,
    /// The extension whose window it is in.
    owner: String,
    bounds: Rc<Cell<Rect>>,
    focus: FocusHandle,
    _changes: Subscription,
}
impl PanelSlot {
    pub fn new(controller: Entity<Controller>, slot: Slot, owner: String, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true).tab_index(0);
        let bounds = Rc::<Cell<Rect>>::default();
        let place = pm_shell::PanelSlot {
            id: slot.panel.to_string(),
            owner: owner.clone(),
            focus: focus.clone(),
            bounds: bounds.clone(),
        };
        // The panel around it is often made inside a controller's update, so
        // the window hears of it, and of its end, after that.
        let (this, told) = (cx.entity().downgrade(), controller.clone());
        cx.defer(move |cx| {
            if this.upgrade().is_some() {
                told.read(cx).host.borrow().panel_slots.borrow_mut().push(place);
                Self::settle(&told, cx);
            }
        });
        cx.on_release(|slot: &mut Self, cx| {
            let (controller, focus) = (slot.controller.clone(), slot.focus.clone());
            cx.defer(move |cx| {
                controller.read(cx).host.borrow().panel_slots.borrow_mut().retain(|other| other.focus != focus);
                Self::settle(&controller, cx);
            });
        })
        .detach();
        Self {
            _changes: cx.observe(&controller, |_, _, cx| cx.notify()),
            controller,
            slot,
            owner,
            bounds,
            focus,
        }
    }
    pub fn panel(&self) -> &SharedString {
        &self.slot.panel
    }
    pub fn set(&mut self, slot: Slot, cx: &mut Context<Self>) {
        if self.slot != slot {
            self.slot = slot;
            cx.notify();
        }
    }
    /// The window counts its panels again.
    fn settle(controller: &Entity<Controller>, cx: &mut App) {
        if let Some(shell) = controller.read(cx).shell.clone() {
            let _ = shell.update(cx, |_, cx| cx.notify());
        }
    }
}
impl Render for PanelSlot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (cell, this) = (self.bounds.clone(), cx.entity().downgrade());
        // Laid out somewhere new: the panel, drawn for the old place, follows.
        let place = canvas(
            move |bounds, _, cx| {
                let rect = Rect {
                    x: bounds.origin.x.into(),
                    y: bounds.origin.y.into(),
                    w: bounds.size.width.into(),
                    h: bounds.size.height.into(),
                };
                if cell.replace(rect) != rect {
                    cx.defer(move |cx| {
                        let _ = this.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        let (tokens, here) = {
            let host = self.controller.read(cx).host.borrow();
            let here = host.window_panel.borrow().as_deref() == Some(self.owner.as_str());
            (host.tokens.clone(), here)
        };
        let id = self.slot.panel.clone();
        let root = div()
            .id(SharedString::from(format!("slot-{id}")))
            .role(Role::Group)
            .accessibility_id(format!("shell.panel.{id}"))
            .aria_label(id.clone())
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .font_family(pm_design::TEXT_FONT)
            .text_size(px(tokens.typography.body))
            .text_color(rgb(tokens.colors.text))
            .child(place);
        let said = |words: String| {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(tokens.space.md))
                .text_role(&tokens, Text::Caption)
                .text_color(rgb(tokens.colors.muted))
                .child(words)
        };
        // In a dock the panel would be on screen twice.
        if !here {
            return root.child(said("Shown when this interface has the window.".into()));
        }
        let slot = self.bounds.get();
        if slot.w < 1. || slot.h < 1. {
            return root;
        }
        let bridge = Bridge(self.controller.clone());
        let metrics = tokens.metrics;
        let bounds = told(slot, self.slot.header, metrics.header);
        let header = self.slot.header.then(|| {
            let bar = div()
                .flex()
                .flex_none()
                .items_center()
                .w_full()
                .h(px(metrics.header))
                .overflow_hidden()
                .bg(rgb(tokens.colors.panel));
            match bridge.header(&id, bounds, false, window, cx) {
                // It fills the row, and insets itself.
                Some(own) => bar.child(div().relative().flex_1().min_w(px(0.)).h_full().child(own)),
                None => {
                    let title = bridge
                        .contributed_panels(cx)
                        .into_iter()
                        .find(|(panel, _)| panel == id.as_ref())
                        .map_or_else(|| pm_shell::layout::builtin_title(&id).to_owned(), |(_, title)| title);
                    bar.px(px(metrics.inset)).child(
                        div()
                            .text_size(px(tokens.typography.title))
                            .font_weight(FontWeight(tokens.typography.medium_weight))
                            .child(title),
                    )
                }
            }
        });
        let body = bridge
            .panel(&id, bounds, window, cx)
            .unwrap_or_else(|| {
                let words = if bridge.panels_loading(cx) { String::new() } else { format!("No panel is called “{id}”.") };
                said(words).into_any_element()
            });
        root.child(
            div()
                .size_full()
                .flex()
                .flex_col()
                .children(header)
                .child(div().relative().flex_1().min_h_0().w_full().overflow_hidden().child(body)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Slot, told};
    use pm_shell::layout::Rect;
    use serde_json::json;

    #[test]
    fn a_slot_names_a_panel_and_never_settings() {
        let read = |v: serde_json::Value| Slot::read(Some(&v));
        assert_eq!(read(json!({"panel": "timeline"})), Some(Slot { panel: "timeline".into(), header: true }));
        assert!(!read(json!({"panel": "agent", "header": false})).unwrap().header);
        for refused in [json!({}), json!({"panel": " "}), json!({"panel": "Settings"}), json!({"panel": "viewer"})] {
            assert_eq!(read(refused.clone()), None, "{refused}");
        }
        assert_eq!(Slot::read(None), None);
    }

    #[test]
    fn a_panel_without_its_header_has_its_body_fill_the_slot() {
        let slot = Rect { x: 10., y: 100., w: 400., h: 300. };
        assert_eq!(told(slot, true, 36.), slot);
        assert_eq!(told(slot, false, 36.), Rect { x: 10., y: 64., w: 400., h: 336. });
    }
}
