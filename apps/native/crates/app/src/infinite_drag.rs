//! Pointer-locked infinite horizontal scrubbing for numeric controls on macOS.
//!
//! While engaged, the cursor is disassociated and hidden so the user can scrub
//! continuously past display edges using raw hardware `NSEvent.deltaX` motion.
//! Dropping the guard always warps the pointer back to its anchor, re-associates
//! mouse motion, and unhides the cursor. Under `#[cfg(test)]` or non-macOS
//! targets, this is a safe no-op so synthetic tests never touch the OS cursor.

use std::cell::Cell;

/// Identifies a specific AppKit `NSEvent` instance so synthetic GPUI mouse-move
/// repaints while `NSApp.currentEvent` still points to the last hardware drag
/// event never re-consume its `deltaX`/`deltaY` in a runaway loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EventStamp {
    timestamp_bits: u64,
    event_number: isize,
    ptr: usize,
}

#[derive(Debug, Default)]
pub struct InfiniteDrag {
    anchor: Option<(f64, f64)>,
    last_event: Cell<Option<EventStamp>>,
}

fn dedup_delta<T: Copy>(
    last: &Cell<Option<EventStamp>>,
    sample: Option<(EventStamp, T)>,
    zero: T,
) -> T {
    let Some((stamp, delta)) = sample else {
        return zero;
    };
    if last.get() == Some(stamp) {
        return zero;
    }
    last.set(Some(stamp));
    delta
}

#[cfg(all(target_os = "macos", not(test)))]
mod macos {
    use super::EventStamp;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSApplication, NSCursor, NSEvent, NSEventMask, NSEventType};
    use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize};
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreate(source: *const c_void) -> *const c_void;
        fn CGEventGetLocation(event: *const c_void) -> CGPoint;
        fn CGAssociateMouseAndMouseCursorPosition(connected: i32) -> i32;
        fn CGWarpMouseCursorPosition(new_cursor_position: CGPoint) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    fn event_stamp(event: &NSEvent) -> EventStamp {
        EventStamp {
            timestamp_bits: event.timestamp().to_bits(),
            event_number: event.eventNumber(),
            ptr: event as *const NSEvent as usize,
        }
    }

    fn current_drag_event() -> Option<Retained<NSEvent>> {
        let mtm = MainThreadMarker::new()?;
        let app = NSApplication::sharedApplication(mtm);
        let event = app.currentEvent()?;
        (event.r#type() == NSEventType::LeftMouseDragged).then_some(event)
    }

    pub fn engage() -> Option<((f64, f64), EventStamp)> {
        // Only lock the hardware cursor during a genuine interactive drag.
        let trigger = current_drag_event()?;
        let stamp = event_stamp(&trigger);
        unsafe {
            let ev = CGEventCreate(std::ptr::null());
            if ev.is_null() {
                return None;
            }
            let loc = CGEventGetLocation(ev);
            CFRelease(ev);
            if !loc.x.is_finite() || !loc.y.is_finite() {
                return None;
            }
            if CGAssociateMouseAndMouseCursorPosition(0) != 0 {
                return None;
            }
            NSCursor::hide();
            Some(((loc.x, loc.y), stamp))
        }
    }

    pub struct FlyLock(Retained<objc2::runtime::AnyObject>);

    impl FlyLock {
        pub fn engage(motion: std::rc::Rc<super::FlyMotion>) -> Option<Self> {
            let app = NSApplication::sharedApplication(MainThreadMarker::new()?);
            if !app.isActive() {
                return None;
            }
            let window = app.keyWindow()?.windowNumber();
            // Lock in place. Warping to the viewer center contaminates the first
            // relative movement with the distance from the original cursor.
            // Listen before hit testing so starting over a native control works too.
            let handler = block2::RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| {
                let e = unsafe { event.as_ref() };
                if e.windowNumber() == window {
                    motion.push(e.deltaX(), e.deltaY());
                }
                event.as_ptr()
            });
            let mask = NSEventMask::MouseMoved
                | NSEventMask::LeftMouseDragged
                | NSEventMask::RightMouseDragged
                | NSEventMask::OtherMouseDragged;
            unsafe {
                let monitor = NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &handler)?;
                if CGAssociateMouseAndMouseCursorPosition(0) != 0 {
                    NSEvent::removeMonitor(&monitor);
                    return None;
                }
                NSCursor::hide();
                Some(Self(monitor))
            }
        }
    }

    impl Drop for FlyLock {
        fn drop(&mut self) {
            unsafe {
                NSEvent::removeMonitor(&self.0);
                let _ = CGAssociateMouseAndMouseCursorPosition(1);
                NSCursor::unhide();
            }
        }
    }

    pub struct HandleLock(Retained<objc2::runtime::AnyObject>);

    impl HandleLock {
        pub fn engage(motion: std::rc::Rc<super::HandleDelta>) -> Option<Self> {
            let app = NSApplication::sharedApplication(MainThreadMarker::new()?);
            if !app.isActive() {
                return None;
            }
            let window = app.keyWindow()?.windowNumber();
            // Only a real handle press in this window may capture the cursor.
            let event = app.currentEvent()?;
            if event.r#type() != NSEventType::LeftMouseDown || event.windowNumber() != window {
                return None;
            }
            let mask = NSEventMask::LeftMouseDragged;
            // Lock in place. Warping to the viewer center contaminates the first
            // relative movement with the distance from the original cursor.
            // Listen before hit testing so starting over a native control works too.
            let handler = block2::RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| {
                let e = unsafe { event.as_ref() };
                if e.windowNumber() == window {
                    motion.push(e.deltaX(), e.deltaY());
                }
                event.as_ptr()
            });
            unsafe {
                let monitor = NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &handler)?;
                if CGAssociateMouseAndMouseCursorPosition(0) != 0 {
                    NSEvent::removeMonitor(&monitor);
                    return None;
                }
                NSCursor::hide();
                Some(Self(monitor))
            }
        }
    }

    impl Drop for HandleLock {
        fn drop(&mut self) {
            unsafe {
                NSEvent::removeMonitor(&self.0);
                let _ = CGAssociateMouseAndMouseCursorPosition(1);
                NSCursor::unhide();
            }
        }
    }

    pub fn delta_x() -> Option<(EventStamp, f64)> {
        let ev = current_drag_event()?;
        let dx = ev.deltaX();
        dx.is_finite().then_some((event_stamp(&ev), dx))
    }

    pub fn release(anchor: (f64, f64)) {
        unsafe {
            let _ = CGWarpMouseCursorPosition(CGPoint {
                x: anchor.0,
                y: anchor.1,
            });
            let _ = CGAssociateMouseAndMouseCursorPosition(1);
            NSCursor::unhide();
        }
    }
}

impl InfiniteDrag {
    pub fn new() -> Self {
        Self {
            anchor: None,
            last_event: Cell::new(None),
        }
    }

    pub fn engage(&mut self) {
        if self.anchor.is_some() {
            return;
        }
        #[cfg(all(target_os = "macos", not(test)))]
        {
            if let Some((anchor, stamp)) = macos::engage() {
                self.anchor = Some(anchor);
                // The drag event that crossed the threshold was already sampled
                // in screen coordinates before engaging; never double-apply it.
                self.last_event.set(Some(stamp));
            }
        }
    }

    pub fn take_delta_x(&self) -> Option<f64> {
        self.anchor?;
        #[cfg(all(target_os = "macos", not(test)))]
        {
            Some(dedup_delta(&self.last_event, macos::delta_x(), 0.0))
        }
        #[cfg(not(all(target_os = "macos", not(test))))]
        {
            None
        }
    }

    pub fn release(&mut self) {
        self.last_event.set(None);
        if let Some(anchor) = self.anchor.take() {
            #[cfg(all(target_os = "macos", not(test)))]
            macos::release(anchor);
            #[cfg(not(all(target_os = "macos", not(test))))]
            let _ = anchor;
        }
    }
}

impl Drop for InfiniteDrag {
    fn drop(&mut self) {
        self.release();
    }
}

/// Only native motion events add input. A repaint, a timer tick and the
/// viewer's mouse callback can all drain it, but each delta is applied once.
#[derive(Default)]
struct FlyMotion(Cell<(f64, f64)>);

impl FlyMotion {
    fn push(&self, dx: f64, dy: f64) {
        if dx.is_finite() && dy.is_finite() {
            let (x, y) = self.0.get();
            self.0.set((x + dx, y + dy));
        }
    }

    fn take(&self) -> Option<(f64, f64)> {
        let delta = self.0.take();
        (delta != (0., 0.)).then_some(delta)
    }
}

/// Own the native lock for one flight. Tests and platforms without pointer
/// lock use successive positions, seeded by the first event of this flight.
#[derive(Default)]
pub struct PointerLock {
    #[cfg(all(target_os = "macos", not(test)))]
    lock: Option<macos::FlyLock>,
    motion: std::rc::Rc<FlyMotion>,
    last_pointer: Option<(f64, f64)>,
}

impl PointerLock {
    pub fn engage() -> Self {
        let motion = std::rc::Rc::new(FlyMotion::default());
        Self {
            #[cfg(all(target_os = "macos", not(test)))]
            lock: macos::FlyLock::engage(motion.clone()),
            motion,
            last_pointer: None,
        }
    }

    pub fn pointer(&mut self, x: f64, y: f64) -> Option<(f64, f64)> {
        #[cfg(all(target_os = "macos", not(test)))]
        if self.lock.is_some() {
            return self.take_delta();
        }
        if let Some((px, py)) = self.last_pointer.replace((x, y)) {
            self.motion.push(x - px, y - py);
        }
        self.take_delta()
    }

    pub fn take_delta(&self) -> Option<(f64, f64)> {
        self.motion.take()
    }
}

/// Only native motion events add input. A repaint, a timer tick and the
/// viewer's mouse callback can all drain it, but each delta is applied once.
#[derive(Default)]
struct HandleDelta(Cell<(f64, f64)>);

impl HandleDelta {
    fn push(&self, dx: f64, dy: f64) {
        if dx.is_finite() && dy.is_finite() {
            let (x, y) = self.0.get();
            self.0.set((x + dx, y + dy));
        }
    }

    fn take(&self) -> Option<(f64, f64)> {
        let delta = self.0.take();
        (delta != (0., 0.)).then_some(delta)
    }
}

/// A Bézier drag owns its cursor lock. Without native capture, use the
/// pointer position directly so normal drags work on every platform.
pub(crate) struct HandleMotion {
    #[cfg(all(target_os = "macos", not(test)))]
    lock: Option<macos::HandleLock>,
    delta: std::rc::Rc<HandleDelta>,
    position: gpui::Point<gpui::Pixels>,
    #[cfg(test)]
    simulated: Cell<bool>,
}

impl HandleMotion {
    pub(crate) fn begin(at: gpui::Point<gpui::Pixels>) -> Self {
        let delta = std::rc::Rc::new(HandleDelta::default());
        Self {
            #[cfg(all(target_os = "macos", not(test)))]
            lock: macos::HandleLock::engage(delta.clone()),
            delta,
            position: at,
            #[cfg(test)]
            simulated: Cell::new(false),
        }
    }

    pub(crate) fn sample(&mut self, at: gpui::Point<gpui::Pixels>) -> gpui::Point<gpui::Pixels> {
        #[cfg(all(target_os = "macos", not(test)))]
        let locked = self.lock.is_some();
        #[cfg(test)]
        let locked = self.simulated.get();
        #[cfg(all(not(target_os = "macos"), not(test)))]
        let locked = false;
        if !locked {
            return at;
        }
        if let Some((dx, dy)) = self.delta.take() {
            self.position += gpui::point(gpui::px(dx as f32), gpui::px(dy as f32));
        }
        self.position
    }

    #[cfg(test)]
    pub(crate) fn push_delta(&self, x: f64, y: f64) {
        self.simulated.set(true);
        self.delta.push(x, y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(ts: f64, num: isize, ptr: usize) -> EventStamp {
        EventStamp {
            timestamp_bits: ts.to_bits(),
            event_number: num,
            ptr,
        }
    }

    #[test]
    fn dedup_delta_ignores_repeated_current_event_when_mouse_stops() {
        let last = Cell::new(Some(stamp(1.0, 10, 0x1000)));
        // Triggering event already consumed when engaging.
        assert_eq!(dedup_delta(&last, Some((stamp(1.0, 10, 0x1000), 4.0)), 0.0), 0.0);
        // New hardware drag event applies once.
        assert_eq!(dedup_delta(&last, Some((stamp(1.016, 11, 0x2000), 3.0)), 0.0), 3.0);
        // Subsequent synthetic GPUI MouseMoveEvents see the same stale NSEvent -> 0.0.
        assert_eq!(dedup_delta(&last, Some((stamp(1.016, 11, 0x2000), 3.0)), 0.0), 0.0);
        assert_eq!(dedup_delta(&last, Some((stamp(1.016, 11, 0x2000), 3.0)), 0.0), 0.0);
        // Non-drag currentEvent while still locked -> 0.0 (stays locked, no screen jump).
        assert_eq!(dedup_delta(&last, None, 0.0), 0.0);
        // Next genuine motion applies cleanly.
        assert_eq!(dedup_delta(&last, Some((stamp(1.032, 12, 0x2000), -2.5)), 0.0), -2.5);
    }

    #[test]
    fn fly_drains_native_motion_once_without_replaying_on_redraw() {
        let motion = FlyMotion::default();
        assert_eq!(motion.take(), None);
        motion.push(2.5, -1.);
        motion.push(-1., 0.25);
        assert_eq!(motion.take(), Some((1.5, -0.75)));
        assert_eq!(motion.take(), None);
        motion.push(0., 1.);
        assert_eq!(motion.take(), Some((0., 1.)));
    }

    #[test]
    fn fly_fallback_is_independent_of_entry_position_and_previous_flight() {
        for (x, y) in [(10., 800.), (1490., 15.), (-500., 250.)] {
            let mut lock = PointerLock::engage();
            assert_eq!(lock.pointer(x, y), None);
            assert_eq!(lock.pointer(x, y), None);
            assert_eq!(lock.pointer(x + 1., y - 2.), Some((1., -2.)));
            assert_eq!(lock.take_delta(), None);
        }
    }
}
