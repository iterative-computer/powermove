use super::Section;

pub struct SettingsChrome;

impl SettingsChrome {
    pub fn show(&self, _: &[Section], _: &str) {}
    pub fn update_sidebar_appearance(&self) {}
    pub fn focus_search(&self) {}
    pub fn set_search(&self, _: &str) {}
}

pub fn remembered_section() -> Option<String> {
    None
}

pub fn remember_section(_: &str) {}

pub fn tile_png(_: &str, _: bool, _: f64, _: f64) -> Option<Vec<u8>> {
    None
}

pub fn tile_image_size(side: f64) -> (f64, f64) {
    (side, side)
}
