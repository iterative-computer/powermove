//! A click on the window's native chrome (`computer_use_panel` on
//! `"toolbar"`: an agent's or a tester's). Where GPUI draws the bar the click
//! is one of the window's own (`Host::click_toolbar`); what only the person
//! presses is the same there. On the Mac the toolbar's buttons are AppKit
//! controls, outside the panels' input, so the click finds the control under
//! the point in AppKit's own view tree and fires it as a click does: a
//! segment is chosen and its action sent; a button performs its click.
//! Nothing goes through the system's input.
use crate::Command;
use std::cell::Cell;
#[cfg(target_os = "macos")]
use {
    objc2::{ClassType, Message, msg_send, runtime::AnyObject},
    objc2_app_kit::{
        NSAccessibility, NSButton, NSControl, NSImageView, NSPopUpButton, NSTextField,
        NSSegmentedControl, NSUserInterfaceItemIdentification, NSView, NSWindow,
    },
    objc2_foundation::{NSObjectProtocol, NSPoint},
};

/// What a native click found and did.
#[derive(Debug, PartialEq)]
pub enum Clicked {
    /// A control fired: its kind, its tooltip or title, and the segment.
    Control { kind: &'static str, name: String, segment: Option<isize> },
    /// No control under the point (the bar's empty space).
    Nothing,
    /// A control that opens a menu: refused, since a menu waits for a person.
    Menu(String),
    /// A control only the person presses, which didn't fire.
    Persons(String),
}
thread_local! {
    /// While a click made here fires; true once it was refused.
    static FIRING: Cell<Option<bool>> = const { Cell::new(None) };
}
/// Commands that are the person's alone: they send their work to others, or
/// hold it back.
const PERSONS: [&str; 6] = ["share", "reviewLink", "sync", "sync.pause", "sync.resume", "sync.stop"];
/// Whether `command` is one of them. Looking at what would go or come isn't:
/// only the button in the panel that shows it.
fn persons(command: &Command) -> bool {
    let first = command.args.first().and_then(|arg| arg.as_str());
    match command.name.as_str() {
        "sync" if first == Some("look") => false,
        "sync.panel" => matches!(first, Some("go" | "merge")),
        name => PERSONS.contains(&name),
    }
}
/// Whether a click made here fires right now.
pub(crate) fn firing() -> bool {
    FIRING.get().is_some()
}
/// Whether `command` came from a click made here, and is the person's alone.
pub(crate) fn refuses(command: &Command) -> bool {
    let refused = persons(command) && firing();
    if refused {
        FIRING.set(Some(true));
    }
    refused
}
/// Whether what `fire` did was refused.
pub(crate) fn fired(fire: impl FnOnce()) -> bool {
    FIRING.set(Some(false));
    fire();
    FIRING.take() == Some(true)
}

/// A control's name as a person reads it: its tooltip, accessibility label,
/// title or identifier, on it or the item view holding it.
#[cfg(target_os = "macos")]
fn name_of(view: &NSView) -> String {
    let mut at = Some(view.retain());
    for _ in 0..4 {
        let Some(v) = at else { break };
        let names = [
            v.toolTip().map(|s| s.to_string()),
            v.accessibilityLabel().map(|s| s.to_string()),
            v.downcast_ref::<NSButton>().map(|b| b.title().to_string()),
            v.identifier().map(|s| s.to_string()),
        ];
        if let Some(name) = names.into_iter().flatten().find(|n| !n.trim().is_empty()) {
            return name;
        }
        at = unsafe { v.superview() };
    }
    String::new()
}

/// Clicks the native control at `x`, `y`: window points from its top-left
/// (as `capture_panel("toolbar")` reports them).
#[cfg(target_os = "macos")]
pub fn click(window: &NSWindow, x: f64, y: f64) -> Clicked {
    let Some(content) = window.contentView() else {
        return Clicked::Nothing;
    };
    // The frame view holds the titlebar and toolbar beside the content.
    let root = unsafe { content.superview() }.unwrap_or(content);
    let height = root.frame().size.height;
    let at = NSPoint::new(x, height - y);
    let Some(mut view) = root.hitTest(at) else {
        return Clicked::Nothing;
    };
    // A toolbar item can answer for the button it holds.
    let holds = |v: &NSView| {
        v.isKindOfClass(NSControl::class()) && v.mouse_inRect(v.convertPoint_fromView(at, Some(&root)), v.bounds())
    };
    if !view.isKindOfClass(NSControl::class())
        && let Some(held) = view.subviews().iter().find(|v| holds(v))
    {
        view = held;
    }
    loop {
        // An icon or a label inside a button is a control too in AppKit
        // (`NSImageView`, `NSTextField`); the button holding it is the target.
        let passive = view.isKindOfClass(NSImageView::class())
            || (view.isKindOfClass(NSTextField::class())
                && !view.downcast_ref::<NSTextField>().is_some_and(|f| f.isEditable()));
        if view.isKindOfClass(NSControl::class()) && !passive {
            let control: &NSControl = unsafe { &*(&*view as *const NSView as *const NSControl) };
            if !control.isEnabled() {
                return Clicked::Nothing;
            }
            if view.isKindOfClass(NSPopUpButton::class()) {
                return Clicked::Menu(name_of(&view));
            }
            if let Some(seg) = view.downcast_ref::<NSSegmentedControl>() {
                let local = view.convertPoint_fromView(at, Some(&root));
                let count = seg.segmentCount();
                if count <= 0 {
                    return Clicked::Nothing;
                }
                let even = view.frame().size.width / count as f64;
                let mut edge = 0.;
                let mut chosen = count - 1;
                for i in 0..count {
                    let w = seg.widthForSegment(i);
                    edge += if w > 0. { w } else { even };
                    if local.x < edge {
                        chosen = i;
                        break;
                    }
                }
                if seg.menuForSegment(chosen).is_some() {
                    return Clicked::Menu(name_of(&view));
                }
                // A toggle group flips the segment; an action group picks it.
                if seg.trackingMode() == objc2_app_kit::NSSegmentSwitchTracking::SelectAny {
                    seg.setSelected_forSegment(!seg.isSelectedForSegment(chosen), chosen);
                } else {
                    seg.setSelectedSegment(chosen);
                }
                let name = seg.toolTipForSegment(chosen).map(|s| s.to_string()).unwrap_or_else(|| name_of(&view));
                if fired(|| unsafe {
                    control.sendAction_to(control.action(), control.target().as_deref());
                }) {
                    return Clicked::Persons(name);
                }
                return Clicked::Control { kind: "segmented", name, segment: Some(chosen) };
            }
            if view.menu().is_some() && !view.isKindOfClass(NSButton::class()) {
                return Clicked::Menu(name_of(&view));
            }
            let target: &AnyObject = &view;
            if fired(|| unsafe { msg_send![target, performClick: Option::<&AnyObject>::None] }) {
                return Clicked::Persons(name_of(&view));
            }
            return Clicked::Control { kind: "button", name: name_of(&view), segment: None };
        }
        match unsafe { view.superview() } {
            Some(up) if !std::ptr::eq(&*up, &*root) => view = up,
            _ => return Clicked::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_made_here_never_pushes() {
        let command = |name: &str, how: &[&str]| {
            let args = how.iter().map(|how| (*how).into()).collect();
            Command { name: name.into(), args, token: None }
        };
        let (push, press) = (command("sync", &[]), command("sync.panel", &["go"]));
        assert!(!refuses(&push), "the person's own press");
        let free = [command("export", &[]), command("sync", &["look", "only"]), command("sync.panel", &["look"])];
        assert!(!fired(|| assert!(!free.iter().any(refuses))));
        assert!(fired(|| assert!(refuses(&push))));
        assert!(fired(|| assert!(refuses(&press))));
        assert!(!refuses(&push), "the person's next press");
    }
}
