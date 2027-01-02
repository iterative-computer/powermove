//! Exact Opus copy for model states. No views or visual-token substitutes.
use pm_environment::here;
use super::authorization::Authorization;

pub const PERFORMANCE_LABELS: &[(&str, &str)] = &[
    ("frame_rate", "Frame Rate"),
    ("frame_time", "Frame Time"),
    ("draw_calls", "Draw Calls"),
    ("effect_passes", "Effect Passes"),
    ("gpu_programs", "GPU Programs"),
    ("raster_cache", "Raster Cache"),
    ("layers", "Layers"),
    ("keyframes", "Keyframes"),
];

pub fn notification_detail(status: Authorization) -> &'static str {
    if status == Authorization::Denied {
        here!("Notifications are off for Powermove in System Settings.", "Notifications are off for Powermove in your system’s settings.")
    } else {
        "Powermove tells you when your agent finishes or has a question."
    }
}
