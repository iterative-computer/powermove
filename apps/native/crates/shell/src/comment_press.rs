//! The Comment tool over the interface: while it is in hand a press anywhere
//! in the editor window but on the picture (whose comments the viewer takes),
//! the tools and the window's own buttons marks a place for a comment instead
//! of reaching what is under it. With ⌘ held the interface works as ever.
use super::*;

/// A press that moved less than this (points) is a click.
const SLOP: f64 = 3.;

/// A control of AppKit's own: what it calls it, and where it is in window
/// points.
struct Control {
    label: String,
    area: [f64; 4],
}
/// The press under way, in window points from the top left.
pub(super) struct Press {
    at: [f64; 2],
    moved: bool,
    control: Option<Control>,
    down: Retained<NSEvent>,
}
#[derive(Default)]
pub(super) struct CommentPress {
    pub on: Cell<bool>,
    press: RefCell<Option<Press>>,
    /// The last click's events, in case it was for the control under it.
    click: RefCell<Option<[Retained<NSEvent>; 2]>>,
}
/// `[x, y, w, h]` between two points.
fn area(a: [f64; 2], b: [f64; 2]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), (a[0] - b[0]).abs(), (a[1] - b[1]).abs()]
}

impl Host {
    /// The Comment tool was picked up or put down.
    pub fn set_commenting(&self, on: bool) {
        self.comment_press.on.set(on);
        if !on {
            *self.comment_press.press.borrow_mut() = None;
        }
    }
    pub fn commenting(&self) -> bool {
        self.comment_press.on.get()
    }
    fn window_point(&self, e: &NSEvent) -> [f64; 2] {
        let p = self.gpui.convertPoint_fromView(e.locationInWindow(), None);
        [p.x, if self.gpui.isFlipped() { p.y } else { self.gpui.bounds().size.height - p.y }]
    }
    /// The control of AppKit's own under the pointer, or `Err` for the ones
    /// that keep their clicks: the tools and the window's buttons.
    fn appkit_control(&self, e: &NSEvent) -> Result<Option<Control>, ()> {
        let frame = self.window.contentView().and_then(|v| unsafe { v.superview() });
        let mut next = frame.and_then(|v| v.hitTest(e.locationInWindow()));
        let mut control = None;
        while let Some(view) = next {
            let own = [
                NSWindowButton::CloseButton,
                NSWindowButton::MiniaturizeButton,
                NSWindowButton::ZoomButton,
            ];
            let buttons = own.iter().filter_map(|b| self.window.standardWindowButton(*b));
            if buttons.into_iter().any(|b| std::ptr::addr_eq(&**b, &*view)) {
                return Err(());
            }
            let id = objc2_app_kit::NSAccessibility::accessibilityIdentifier(&*view);
            if id.is_some_and(|id| id.to_string() == "shell.toolbar.tools") {
                return Err(());
            }
            if control.is_none()
                && view.isKindOfClass(NSControl::class())
                && let Some(label) = objc2_app_kit::NSAccessibility::accessibilityLabel(&*view)
                && !label.to_string().trim().is_empty()
            {
                let at = view.convertRect_toView(view.bounds(), Some(&self.gpui));
                let y = if self.gpui.isFlipped() {
                    at.origin.y
                } else {
                    self.gpui.bounds().size.height - at.origin.y - at.size.height
                };
                let area = [at.origin.x, y, at.size.width, at.size.height];
                control = Some(Control { label: label.to_string(), area });
            }
            next = unsafe { view.superview() };
        }
        Ok(control)
    }
    /// Whether the event was the Comment tool's.
    pub(super) fn takes_comment(&self, event: std::ptr::NonNull<NSEvent>) -> bool {
        let own = &self.comment_press;
        // SAFETY: AppKit hands the monitor a live event.
        let (e, kept) = unsafe { (event.as_ref(), || Retained::retain(event.as_ptr()).unwrap()) };
        let send = |name: &str, area: [f64; 4], control: Option<&Control>| {
            let (label, bounds) = (control.map(|c| &c.label), control.map(|c| c.area));
            self.send_command(name, vec![serde_json::json!(area), serde_json::json!(label), serde_json::json!(bounds)]);
        };
        match e.r#type() {
            NSEventType::LeftMouseDown => {
                *own.press.borrow_mut() = None;
                if !own.on.get()
                    || e.windowNumber() != self.window.windowNumber()
                    || e.modifierFlags().contains(NSEventModifierFlags::Command)
                    || self.window.attachedSheet().is_some()
                    || [&self.palette, &self.fields].iter().any(|p| p.try_borrow().map_or(true, |p| p.model.open))
                    || self.chooser.as_ref().is_some_and(|c| c.is_open())
                    || self.flowchart_open()
                {
                    return false;
                }
                let at = self.window_point(e);
                let on = |r: &crate::layout::Rect| {
                    (r.x..r.x + r.w).contains(&(at[0] as f32)) && (r.y..r.y + r.h).contains(&(at[1] as f32))
                };
                if self.viewer_rect.get().is_some_and(|r| on(&r)) || self.viewer_tiles.borrow().iter().any(on) {
                    return false;
                }
                let Ok(control) = self.appkit_control(e) else { return false };
                *own.press.borrow_mut() = Some(Press { at, moved: false, control, down: kept() });
                true
            }
            NSEventType::LeftMouseDragged => {
                let mut press = own.press.borrow_mut();
                let Some(press) = press.as_mut() else { return false };
                let marked = area(press.at, self.window_point(e));
                press.moved |= marked[2].hypot(marked[3]) >= SLOP;
                if press.moved {
                    send("interfaceComment.drag", marked, None);
                }
                true
            }
            NSEventType::LeftMouseUp => {
                let Some(press) = own.press.borrow_mut().take() else { return false };
                let marked = if press.moved {
                    area(press.at, self.window_point(e))
                } else {
                    *own.click.borrow_mut() = Some([press.down, kept()]);
                    [press.at[0], press.at[1], 0., 0.]
                };
                send("interfaceComment.mark", marked, press.control.as_ref());
                true
            }
            _ => false,
        }
    }
    /// The last click's events, for [`click_through`]: it was for the control
    /// under it after all.
    pub fn take_comment_click(&self) -> Option<[Retained<NSEvent>; 2]> {
        self.comment_press.click.borrow_mut().take()
    }
}
/// Gives a click the Comment tool took to the window. Never inside a GPUI
/// update: the window's own handlers run in it.
pub fn click_through(window: &NSWindow, click: &[Retained<NSEvent>; 2]) {
    for event in click {
        window.sendEvent(event);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_drag_marks_the_same_area_from_any_corner() {
        assert_eq!(super::area([10., 40.], [30., 20.]), [10., 20., 20., 20.]);
        assert_eq!(super::area([30., 20.], [10., 40.]), [10., 20., 20., 20.]);
    }
}
