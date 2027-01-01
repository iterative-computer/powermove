//! S035 native colour formatting and installed font family enumeration.
#[cfg(target_os = "macos")]
use objc2::MainThreadMarker;
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSColor, NSColorSpace};

#[cfg(target_os = "macos")]
pub fn hex(colour: &NSColor) -> Option<String> {
    let colour = colour.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())?;
    let channel = |v: f64| (v.clamp(0., 1.) * 255.).round() as u8;
    Some(format!(
        "#{:02X}{:02X}{:02X}",
        channel(colour.redComponent()),
        channel(colour.greenComponent()),
        channel(colour.blueComponent())
    ))
}
/// Installed families, for the font menu.
#[cfg(target_os = "macos")]
pub fn font_families() -> Vec<String> {
    let mtm = MainThreadMarker::new().unwrap();
    let mut families: Vec<String> = objc2_app_kit::NSFontManager::sharedFontManager(mtm)
        .availableFontFamilies()
        .iter()
        .map(|name| name.to_string())
        .collect();
    pm_text::san_francisco::list(&mut families);
    families
}
#[cfg(not(target_os = "macos"))]
pub fn font_families() -> Vec<String> {
    pm_text::registry::LinuxRegistry::new().family_names()
}
