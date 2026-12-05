//! Powermove P-NO-HIERARCHY-IN-DISPLAY: no view joins or leaves a window
//! while AppKit's layer display pass runs.
//!
//! A frame AppKit asks for itself (`displayLayer:`, inside
//! `CA::Transaction::commit`: a window's first paint, a live resize) paints
//! and presents GPUI's slots there. On macOS 27.2 a text field added to the
//! window then resolves its display properties inside the pass and AppKit
//! asserts (`NSDP_getComputedPropertyValue`, GitHub #272: the sign-in modal).
//! Every hosted view joins, moves between or leaves a window's views through
//! [`add`] and [`remove`]: outside a display pass they act at once; inside
//! one they wait for the main queue's next turn, right after the commit, and
//! their frames, hidden state and alpha (plain properties, set as before)
//! are already where the present put them. A view that waits shows one commit
//! later than the GPUI picture around it, in AppKit-driven frames only.
use objc2::rc::{Retained, Weak};
use objc2_app_kit::{NSView, NSWindowOrderingMode};
use std::cell::{Cell, RefCell};

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    static DEFERRED: RefCell<Vec<Op>> = const { RefCell::new(Vec::new()) };
    static SCHEDULED: Cell<bool> = const { Cell::new(false) };
}

enum Op {
    Add { parent: Weak<NSView>, view: Weak<NSView>, above: Option<Weak<NSView>> },
    Remove { view: Weak<NSView> },
}

/// Marks AppKit's layer display pass for as long as it lives.
pub struct DisplayPass(());
impl DisplayPass {
    pub fn enter() -> Self {
        DEPTH.with(|d| d.set(d.get() + 1));
        Self(())
    }
}
impl Drop for DisplayPass {
    fn drop(&mut self) {
        DEPTH.with(|d| d.set(d.get() - 1));
    }
}

/// Whether AppKit's layer display pass is running on this thread.
pub fn in_display_pass() -> bool {
    DEPTH.with(|d| d.get() > 0)
}

/// Adds `view` to `parent`, above `above` when given (one of `parent`'s
/// subviews), else on top. A parent outside every window takes it at once:
/// only a window's views resolve display properties. Returns whether it was
/// added now (`false`: it waits for the display pass to end).
pub fn add(parent: &NSView, view: &NSView, above: Option<&NSView>) -> bool {
    if in_display_pass() && parent.window().is_some() {
        defer(Op::Add {
            parent: Weak::new(parent),
            view: Weak::new(view),
            above: above.map(Weak::new),
        });
        return false;
    }
    forget(view);
    add_now(parent, view, above);
    true
}

/// Takes `view` out of its parent. Inside a display pass it hides at once
/// and leaves after the pass.
pub fn remove(view: &NSView) {
    if in_display_pass() && view.window().is_some() {
        view.setHidden(true);
        defer(Op::Remove { view: Weak::new(view) });
        return;
    }
    forget(view);
    remove_now(view);
}

/// Drops what waited for `view`: acting on it now supersedes that.
fn forget(view: &NSView) {
    DEFERRED.with(|d| {
        d.borrow_mut().retain(|op| {
            let waiting = match op {
                Op::Add { view, .. } | Op::Remove { view } => view.load(),
            };
            waiting.is_some_and(|w| !std::ptr::eq(&*w, view))
        })
    });
}

fn add_now(parent: &NSView, view: &NSView, above: Option<&NSView>) {
    debug_assert!(!in_display_pass() || parent.window().is_none(), "a view joined a window inside a display pass");
    let above = above.filter(|a| unsafe { a.superview() }.is_some_and(|s| std::ptr::eq(&*s, parent)));
    match above {
        Some(above) => parent.addSubview_positioned_relativeTo(view, NSWindowOrderingMode::Above, Some(above)),
        None => parent.addSubview(view),
    }
}

fn remove_now(view: &NSView) {
    debug_assert!(!in_display_pass() || view.window().is_none(), "a view left a window inside a display pass");
    view.removeFromSuperview();
}

fn defer(op: Op) {
    DEFERRED.with(|d| d.borrow_mut().push(op));
    if !SCHEDULED.with(|s| s.replace(true)) {
        dispatch2::DispatchQueue::main().exec_async(flush);
    }
}

/// Applies what waited for a display pass, in order. A view moved since
/// (a later present placed it elsewhere) keeps its newer place, and one
/// released since is skipped.
pub fn flush() {
    SCHEDULED.with(|s| s.set(false));
    if in_display_pass() {
        return defer_flush();
    }
    let ops = DEFERRED.with(|d| std::mem::take(&mut *d.borrow_mut()));
    for op in ops {
        match op {
            Op::Add { parent, view, above } => {
                let (Some(parent), Some(view)) = (parent.load(), view.load()) else { continue };
                let above: Option<Retained<NSView>> = above.and_then(|a| a.load());
                // Only while it is still out of the window, or in the parent
                // the deferred present chose to leave: a later present that
                // already placed it wins.
                let current = unsafe { view.superview() };
                if current.as_deref().is_some_and(|c| std::ptr::eq(c, &*parent)) {
                    continue;
                }
                add_now(&parent, &view, above.as_deref());
            }
            Op::Remove { view } => {
                if let Some(view) = view.load() {
                    remove_now(&view);
                }
            }
        }
    }
}

fn defer_flush() {
    if !SCHEDULED.with(|s| s.replace(true)) {
        dispatch2::DispatchQueue::main().exec_async(flush);
    }
}

/// Whether views wait for the end of a display pass.
pub fn has_deferred() -> bool {
    DEFERRED.with(|d| !d.borrow().is_empty())
}
