//! The faces the app carries: the editor's fixed-width figures
//! (`pm_design::VALUE_FONT`). Everything else is the system's own.
use std::borrow::Cow;

const FACES: [&[u8]; 2] = [
    include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Medium.ttf"),
];

/// Makes the faces available to every window. Text drawn before this, or
/// without it (a headless test), falls back to the system face.
pub fn install(cx: &gpui::App) {
    let faces = FACES.iter().map(|face| Cow::Borrowed(*face)).collect();
    if let Err(error) = cx.text_system().add_fonts(faces) {
        eprintln!("The editor's figures use the system face: {error}");
    }
}
