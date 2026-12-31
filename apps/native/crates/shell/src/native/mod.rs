//! The editor window around its panels: tabs, toolbar, menus and what the
//! viewer stands in. No project or document state is authored here.
pub(crate) mod chooser_rows;
mod shared;
pub use shared::*;
mod tab_layout;
mod toolbar_items;
pub(crate) mod version_rows;
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub use drawn::*;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
