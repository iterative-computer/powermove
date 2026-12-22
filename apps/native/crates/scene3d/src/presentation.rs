//! Model copy from Opus's 2026-11-04 3D Studio spec, §§1,3,7,9,10.
//! No colors, layout, timing-token values or panels are defined here.
use crate::light_tool::Kind;

pub fn light_name(k: Kind) -> &'static str {
    match k {
        Kind::Area => "Softbox",
        Kind::Spot => "Spotlight",
        Kind::Point => "Bulb",
        Kind::Sun => "Sun",
    }
}
pub const MISSING_MODEL: &str = "The model file is missing.";
pub const ANIMATED_BACKGROUND: &str =
    "Its background is animated. Move that to a separate layer, then try again.";
pub const LONG_ANIMATION: &str =
    "It’s animated for more than 2,398 frames. Split or trim it, then try again.";
pub fn upgrade_error(reason: &str) -> String {
    format!("This 3D layer couldn’t be upgraded. {reason}")
}
