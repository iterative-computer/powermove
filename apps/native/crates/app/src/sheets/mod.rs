//! Sheets for app surfaces. Controls only enqueue their stable ids;
//! the caller reads values and validates on its own turn, so no control callback
//! ever does work. One presenter serves every form on the sheet_layout recipe.
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub mod export;
#[cfg(not(target_os = "macos"))]
pub mod layer;
#[cfg(not(target_os = "macos"))]
mod view;
#[cfg(not(target_os = "macos"))]
pub use drawn::*;

/// The height a sheet over `window` may have.
pub fn room(window: &gpui::Window, t: &pm_design::Tokens) -> f32 {
    f32::from(window.viewport_size().height) - 2. * t.space.lg
}
/// `#RGB` or `#RRGGBB`. Anything else leaves a well unseeded.
pub fn hex_colour(hex: &str) -> Option<u32> {
    let digits = hex.strip_prefix('#')?;
    let value = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        6 => Some(value),
        3 => {
            let (r, g, b) = ((value >> 8) & 15, (value >> 4) & 15, value & 15);
            Some(r * 0x110000 + g * 0x1100 + b * 0x11)
        }
        _ => None,
    }
}
/// The lines an expression's editor shows before it scrolls.
const EXPRESSION_LINES: usize = 7;
/// The lines a prose field (an About) shows before it scrolls.
const PROSE_LINES: usize = 5;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hex_seeds_only_what_it_can_read() {
        assert_eq!(hex_colour("#1a1a2e"), Some(0x1a1a2e));
        assert_eq!(hex_colour("#fff"), Some(0xffffff));
        assert_eq!(hex_colour("#FFFFFF00"), None);
        assert_eq!(hex_colour("red"), None);
        assert_eq!(hex_colour(""), None);
    }
}
