//! AppKit's own text view, on the main thread: the Mac only.
#[cfg(target_os = "macos")]
#[path = "composer_undo/mac.rs"]
mod mac;
fn main() {
    #[cfg(target_os = "macos")]
    mac::main();
}
