// Powermove modified: see vendor/gpui-ce/POWERMOVE.md.
//! Powermove P-FEEL-OBSERVE for wgpu: the app's observers of each frame's
//! build time (ms, from its start until it is encoded, without the wait for
//! the surface) and of drags and scrolls (`1` drag, `2` scroll). Unset, one
//! atomic load a frame.
use gpui::PlatformInput;
use std::{
    cell::Cell,
    sync::OnceLock,
    time::{Duration, Instant},
};

struct Observers {
    frame: fn(f32),
    input: fn(u8),
}
static OBSERVERS: OnceLock<Observers> = OnceLock::new();
thread_local! {
    static START: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Sets the observers, once per process.
pub fn observe(frame: fn(f32), input: fn(u8)) {
    let _ = OBSERVERS.set(Observers { frame, input });
}

/// A window begins a frame.
pub fn set_frame_start() {
    if OBSERVERS.get().is_some() {
        START.set(Some(Instant::now()));
    }
}

/// The frame is encoded, and waited this long for the surface. Once per
/// started frame: a draw outside the frame callback has none.
pub(crate) fn observed_frame(waited: Duration) {
    if let Some(observers) = OBSERVERS.get()
        && let Some(start) = START.take()
    {
        (observers.frame)(start.elapsed().saturating_sub(waited).as_secs_f32() * 1000.);
    }
}

pub fn observed_input(event: &PlatformInput) {
    let Some(observers) = OBSERVERS.get() else {
        return;
    };
    match event {
        PlatformInput::MouseMove(m) if m.pressed_button.is_some() => (observers.input)(1),
        PlatformInput::ScrollWheel(_) | PlatformInput::Pinch(_) => (observers.input)(2),
        _ => {}
    }
}
