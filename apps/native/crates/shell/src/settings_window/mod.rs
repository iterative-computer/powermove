#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;

#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub use drawn::*;

// Every size and colour here is a token (`pm_design::Settings`, `TextSize`):
// the window, its sidebar rows and tiles, the page header, the veil.
fn st() -> pm_design::Settings {
    crate::scale().settings
}
/// The sidebar's width (fixed; the sidebar does not collapse).
pub fn sidebar_width() -> f64 {
    st().sidebar as f64
}
/// The window's default and minimum content sizes. The width is fixed (the
/// maximum width is the minimum): the page fills it, never a centred column
/// in a gutter. The height is the person's, and remembered.
pub fn default_size() -> (f64, f64) {
    let s = st();
    (s.window_width as f64, s.window_default_height as f64)
}
pub fn min_size() -> (f64, f64) {
    let s = st();
    (s.window_width as f64, s.window_height as f64)
}

/// One row of the sidebar.
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub id: String,
    pub title: String,
    pub account_name: Option<String>,
    /// The signed-in account's email, under its name on the account row.
    pub account_email: Option<String>,
    /// Theirs, where somebody is signed in.
    pub avatar: Option<crate::avatar::Avatar>,
    /// A search is on and nothing in this section matches it.
    pub dim: bool,
}

/// What the person did in the window's chrome.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Select(String),
    Search(String),
    Escape,
    Back,
    Forward,
}

/// The sidebar's named groups. The app's own pages come first, unnamed
/// (as Radian's); a section not listed here belongs with them.
pub fn group_of(id: &str) -> Option<&'static str> {
    match id {
        "providers" | "agents" | "transcription" => Some("Agents & Providers"),
        "interface" | "extensions" => Some("Mods & Extensions"),
        "privacy" | "about" => Some("Powermove"),
        _ => None,
    }
}
