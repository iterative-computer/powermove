//! Symbols the system draws on the Mac and nothing else has: each stands for
//! the SF Symbol of its name, from our own glyphs or drawn here on their 16 px
//! grid, in 1.5 px lines with round ends (`icons/README.md`).
use crate::icons::Glyph;

macro_rules! pierre {
    ($name:literal) => {
        include_str!(concat!("../../icons/pierre/Icon", $name, ".svg"))
    };
}
macro_rules! ours {
    ($name:literal) => {
        include_str!(concat!("../../icons/powermove/", $name, ".svg"))
    };
}
macro_rules! lines {
    ($($body:expr),+) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#,
            $($body,)+
            "</svg>"
        )
    };
}
/// A filled shape with a mark cut out of it.
macro_rules! cut {
    ($shape:expr, $mark:expr) => {
        lines!(
            r#"<mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="16" height="16"><rect width="16" height="16" fill="white" stroke="none"/>"#,
            $mark,
            r#"</mask><g fill="black" mask="url(#m)">"#,
            $shape,
            "</g>"
        )
    };
}
macro_rules! ring {
    ($mark:expr) => {
        lines!(r#"<circle cx="8" cy="8" r="7"/>"#, $mark)
    };
}
macro_rules! disc {
    ($mark:expr) => {
        cut!(r#"<circle cx="8" cy="8" r="7"/>"#, $mark)
    };
}
macro_rules! tile {
    ($mark:expr) => {
        lines!(r#"<rect x="1.25" y="1.25" width="13.5" height="13.5" rx="3"/>"#, $mark)
    };
}
macro_rules! block {
    ($mark:expr) => {
        cut!(r#"<rect x="1.25" y="1.25" width="13.5" height="13.5" rx="3"/>"#, $mark)
    };
}
macro_rules! check {
    () => {
        r#"<path d="M5 8.4 7.2 10.5 11 5.8"/>"#
    };
}
macro_rules! cross {
    () => {
        r#"<path d="m5.6 5.6 4.8 4.8m0-4.8-4.8 4.8"/>"#
    };
}
macro_rules! dots {
    () => {
        r#"<path stroke-width="1.9" d="M4.75 8h.01M8 8h.01M11.25 8h.01"/>"#
    };
}
macro_rules! letter_m {
    () => {
        r#"<path d="M5 11V5l3 4 3-4v6"/>"#
    };
}
macro_rules! letter_s {
    () => {
        r#"<path d="M10.3 5.9C9.9 5.2 9 4.9 8 4.9c-1.4 0-2.3.6-2.3 1.5C5.7 8.7 10.4 7.3 10.4 9.6c0 .9-1 1.5-2.4 1.5-1.2 0-2.1-.4-2.5-1.2"/>"#
    };
}

/// The glyph that stands for SF Symbol `name` where the system has none.
#[rustfmt::skip]
pub(crate) fn glyph(name: &str) -> Option<Glyph> {
    let g = |svg| Glyph { svg, turns: 0, mirror: false, size: 1., color: None, full_color: false };
    let turned = |svg, turns| Glyph { turns, ..g(svg) };
    Some(match name {
        "folder.fill" => g(pierre!("Folder")),
        "lock.fill" => g(pierre!("Lock")),
        "eye.slash.fill" => g(pierre!("EyeSlash")),
        "star.fill" => g(pierre!("StarFill")),
        "circle.fill" => g(pierre!("CircleFill")),
        "key" => g(pierre!("KeyFill")),
        "info.circle" => g(pierre!("InfoFill")),
        "exclamationmark.triangle" => g(pierre!("CiWarningFill")),
        "doc.on.doc" | "square.on.square" => Glyph { size: 0.8, ..g(pierre!("Copy")) },
        "doc" => g(pierre!("File")),
        "finder" => g(pierre!("FolderOpen")),
        "doc.richtext" | "note.text" => g(pierre!("FileText")),
        "waveform.and.mic" => g(pierre!("Microphone")),
        "bubble.left.and.bubble.right" => g(pierre!("CommentFill")),
        "photo.badge.exclamationmark" => g(pierre!("Image")),
        "desktopcomputer" => g(pierre!("Laptop")),
        "square.3.layers.3d" | "square.2.layers.3d.top.filled" | "square.2.layers.3d.bottom.filled" => g(pierre!("Layers")),
        "arrow.right" => turned(pierre!("Arrow"), 2),
        "arrow.left.arrow.right" => turned(pierre!("ArrowsUpDown"), 1),
        "rotate.right" => g(pierre!("Reload")),
        "person.crop.circle" => g(ours!("account")),
        "person.2" => g(ours!("team")),
        "clock" => g(ours!("recents")),
        "keyboard" => g(ours!("keyboard")),
        "terminal" => g(ours!("prompt")),
        "speedometer" | "gauge.with.needle" => g(ours!("speed")),
        "rectangle.dashed" => g(ours!("dashed")),
        "circle.dotted" => g(ours!("null")),
        "film.stack.fill" => g(ours!("film-stack")),
        "puzzlepiece.extension" => g(ours!("blocks")),
        "stop.fill" => g(ours!("stop")),
        "play" => g(ours!("play")),
        "macwindow" => g(ours!("window")),
        "internaldrive" => g(ours!("drive")),
        "composer.capture" => g(ours!("camera")),
        "wifi.exclamationmark" => g(ours!("cloud-off")),

        // A pop-up's pair: both ways the value can go.
        "chevron.up.chevron.down" => g(lines!(r#"<path stroke-width="2.1" d="M4.25 5.35 8 1.6l3.75 3.75M4.25 10.65 8 14.4l3.75-3.75"/>"#)),
        "popup.chevron" => g(lines!(r#"<path stroke-width="1.9" d="M4.25 6.35 8 10.1l3.75-3.75"/>"#)),
        "checkmark.circle" => g(ring!(check!())),
        "checkmark.circle.fill" | "checkmark.seal" | "checkmark.seal.fill" => g(disc!(concat!(r#"<g stroke="black">"#, check!(), "</g>"))),
        "checkmark.square.fill" => g(block!(check!())),
        "xmark.circle" => g(ring!(cross!())),
        "xmark.circle.fill" | "xmark.octagon.fill" => g(disc!(cross!())),
        "xmark.square" => g(tile!(cross!())),
        "ellipsis.circle" => g(ring!(dots!())),
        "ellipsis.circle.fill" => g(disc!(dots!())),
        "exclamationmark.circle" => g(ring!(r#"<path d="M8 4.5v4M8 11.25h.01"/>"#)),
        "arrow.up.circle" => g(ring!(r#"<path d="M8 11.25v-6.5M5.25 7.5 8 4.75l2.75 2.75"/>"#)),
        "arrow.clockwise.circle" => g(ring!(r#"<path d="M10.9 8a2.9 2.9 0 1 1-.9-2.1l.9.8M11 4.7v2.1H8.9"/>"#)),
        "play.circle" => g(ring!(r#"<path fill="black" stroke-width="1" d="M6.6 5.3v5.4L11 8Z"/>"#)),
        "pause.circle" => g(ring!(r#"<path d="M6.3 5.75v4.5M9.7 5.75v4.5"/>"#)),
        "m.square" => g(tile!(letter_m!())),
        "m.square.fill" => g(block!(letter_m!())),
        "s.square" => g(tile!(letter_s!())),
        "s.square.fill" => g(block!(letter_s!())),

        "line.3.horizontal" => g(lines!(r#"<path d="M1.75 3.5h12.5M1.75 8h12.5M1.75 12.5h12.5"/>"#)),
        "text.alignleft" => g(lines!(r#"<path d="M1.75 2.75h12.5M1.75 6.25h7.5M1.75 9.75h12.5M1.75 13.25h7.5"/>"#)),
        "text.aligncenter" => g(lines!(r#"<path d="M1.75 2.75h12.5M4.25 6.25h7.5M1.75 9.75h12.5M4.25 13.25h7.5"/>"#)),
        "text.alignright" => g(lines!(r#"<path d="M1.75 2.75h12.5M6.75 6.25h7.5M1.75 9.75h12.5M6.75 13.25h7.5"/>"#)),
        "text.append" => g(lines!(r#"<path d="M1.75 3h12.5M1.75 7h12.5M1.75 11h5M12 9.5v5M9.5 12h5"/>"#)),
        "list.bullet.indent" => g(lines!(r#"<path d="M1.75 3h.01M5 3h9.25M5 8h.01M8.25 8h6M5 13h.01M8.25 13h6"/>"#)),
        "chart.bar.doc.horizontal" => g(lines!(r#"<path stroke-width="2.5" d="M2.25 3h11.5M2.25 8h6.5M2.25 13h9"/>"#)),
        "quote.opening" => g(lines!(r#"<path fill="black" d="M6.25 3.5C3.5 4.3 1.9 6.4 1.9 9.7v1.8a1 1 0 0 0 1 1h2.3a1 1 0 0 0 1-1V9.2a1 1 0 0 0-1-1H3M13.75 3.5C11 4.3 9.4 6.4 9.4 9.7v1.8a1 1 0 0 0 1 1h2.3a1 1 0 0 0 1-1V9.2a1 1 0 0 0-1-1h-2.2"/>"#)),

        "arrow.uturn.backward" => g(lines!(r#"<path d="M5.25 2 1.75 5.5 5.25 9M2 5.5h8a4.25 4.25 0 0 1 0 8.5H6"/>"#)),
        "arrow.uturn.forward" => Glyph { mirror: true, ..glyph("arrow.uturn.backward")? },
        "arrow.turn.down.right" => g(lines!(r#"<path d="M2.5 2v4.75a3 3 0 0 0 3 3H13.5M10.25 6.25l3.5 3.5-3.5 3.5"/>"#)),
        "arrow.down.right.and.arrow.up.left" => g(lines!(r#"<path d="M6.75 2.25v4.5h-4.5M6.5 6.5 1.75 1.75M9.25 13.75v-4.5h4.5M9.5 9.5l4.75 4.75"/>"#)),
        "square.and.arrow.up" => g(lines!(r#"<path d="M8 10V1.5M4.9 4.4 8 1.4l3.1 3M4.5 7h-.75a1.5 1.5 0 0 0-1.5 1.5v4.5a1.5 1.5 0 0 0 1.5 1.5h8.5a1.5 1.5 0 0 0 1.5-1.5V8.5a1.5 1.5 0 0 0-1.5-1.5h-.75"/>"#)),
        "square.and.arrow.down" => g(lines!(r#"<path d="M8 1.5V10M4.9 7.1 8 10.1l3.1-3M4.5 5.5h-.75a1.5 1.5 0 0 0-1.5 1.5v6a1.5 1.5 0 0 0 1.5 1.5h8.5a1.5 1.5 0 0 0 1.5-1.5V7a1.5 1.5 0 0 0-1.5-1.5h-.75"/>"#)),
        "repeat" => g(lines!(r#"<path d="M11 1.25 13.5 3.75 11 6.25M13.25 3.75H5a3 3 0 0 0-3 3v.75M5 14.75 2.5 12.25 5 9.75M2.75 12.25H11a3 3 0 0 0 3-3V8.5"/>"#)),

        "sidebar.left" | "sidebar.leading" => g(lines!(r#"<rect x="1.25" y="2.25" width="13.5" height="11.5" rx="2.5"/><path d="M6 2.5v11"/>"#)),
        "sidebar.right" | "sidebar.trailing" => Glyph { mirror: true, ..glyph("sidebar.left")? },
        "rectangle.split.2x1" => g(lines!(r#"<rect x="1.25" y="2.25" width="13.5" height="11.5" rx="2.5"/><path d="M8 2.5v11"/>"#)),
        "rectangle.3.group" => g(lines!(r#"<g fill="black" stroke="none"><rect x="1" y="2" width="6" height="12" rx="1.5"/><rect x="9" y="2" width="6" height="5" rx="1.5"/><rect x="9" y="9" width="6" height="5" rx="1.5"/></g>"#)),
        "rectangle.on.rectangle" => g(lines!(r#"<rect x="4.25" y="1.75" width="10.5" height="8" rx="2"/><path d="M1.25 6.5v5.25a2.5 2.5 0 0 0 2.5 2.5h7.75"/>"#)),
        "plus.square.on.square" => g(lines!(r#"<rect x="4.75" y="1.25" width="10" height="10" rx="2"/><path d="M1.25 5v7.25a2.5 2.5 0 0 0 2.5 2.5H11M9.75 4v4.5M7.5 6.25H12"/>"#)),
        "viewfinder" => g(lines!(r#"<path d="M1.5 5V3.5a2 2 0 0 1 2-2H5M11 1.5h1.5a2 2 0 0 1 2 2V5M14.5 11v1.5a2 2 0 0 1-2 2H11M5 14.5H3.5a2 2 0 0 1-2-2V11"/>"#)),
        "plus.viewfinder" => g(lines!(r#"<path d="M1.5 5V3.5a2 2 0 0 1 2-2H5M11 1.5h1.5a2 2 0 0 1 2 2V5M14.5 11v1.5a2 2 0 0 1-2 2H11M5 14.5H3.5a2 2 0 0 1-2-2V11M8 5.25v5.5M5.25 8h5.5"/>"#)),
        "timeline.selection" => g(lines!(r#"<path d="M4 1.75v12.5M12 1.75v12.5"/><g fill="black" stroke="none"><rect x="6" y="5" width="4" height="6" rx="1"/><path d="M0 6.5A1.5 1.5 0 0 1 1.5 5h.75v6H1.5A1.5 1.5 0 0 1 0 9.5ZM16 6.5A1.5 1.5 0 0 0 14.5 5h-.75v6h.75A1.5 1.5 0 0 0 16 9.5Z"/></g>"#)),
        "waveform.path.ecg" => g(lines!(r#"<path d="M1.25 8.5H4l2-5.75 3.5 10.5 2-4.75h3.25"/>"#)),
        "camera.filters" => g(lines!(r#"<circle cx="8" cy="5.5" r="4"/><circle cx="5.25" cy="10.25" r="4"/><circle cx="10.75" cy="10.25" r="4"/>"#)),
        "paintpalette" => g(cut!(
            r#"<path stroke="none" d="M8 1C3.9 1 .75 4 .75 8S4 15 7.9 15c1.3 0 1.9-.8 1.9-1.7 0-1.2-.9-1.5-.9-2.4 0-.8.6-1.3 1.5-1.3h1.9c1.8 0 2.95-1.2 2.95-2.9C15.25 3.5 12.1 1 8 1Z"/>"#,
            r#"<path stroke-width="2.1" d="M4.25 8.25h.01M5.75 5h.01M9.25 4.25h.01M12 6.5h.01"/>"#
        )),
        "globe" => g(ring!(r#"<path d="M1.25 8h13.5M8 1c-4 4.2-4 9.8 0 14M8 1c4 4.2 4 9.8 0 14"/>"#)),
        "cloud.fill" => g(lines!(r#"<path fill="black" d="M4.5 12.75a3.25 3.25 0 0 1-.4-6.47 4.25 4.25 0 0 1 8.2 1A2.8 2.8 0 0 1 12 12.75Z"/>"#)),
        "bolt" => g(lines!(r#"<path fill="black" d="M9 1.75 3.5 9H7.5L7 14.25 12.5 7H8.5Z"/>"#)),
        "bolt.horizontal" => turned(lines!(r#"<path fill="black" d="M9 1.75 3.5 9H7.5L7 14.25 12.5 7H8.5Z"/>"#), 1),
        "paperclip" => g(lines!(r#"<path d="M13.75 7.25 8 13a3.54 3.54 0 0 1-5-5l6-6a2.3 2.3 0 0 1 3.25 3.25L6.5 11a1.06 1.06 0 0 1-1.5-1.5l5-5"/>"#)),
        "paperplane.fill" => g(cut!(
            r#"<path stroke-width="1.25" d="M14.5 1.5 1.5 6.25l5 3.25 3.25 5Z"/>"#,
            r#"<path stroke-width="1.25" d="M6.9 9.1 10.5 5.5"/>"#
        )),
        "eraser" => g(lines!(r#"<path d="M6 13.75 2 9.75a1.5 1.5 0 0 1 0-2.1L7.65 2a1.5 1.5 0 0 1 2.1 0l4.25 4.25a1.5 1.5 0 0 1 0 2.1L8.6 13.75ZM4.75 4.9l6.35 6.35M6 13.75h8.25"/>"#)),
        "hand.raised" => g(lines!(r#"<path d="M4.75 8.5V3.75a1 1 0 0 1 2 0V7.5M6.75 7V2.25a1 1 0 0 1 2 0V7M8.75 7V3a1 1 0 0 1 2 0v4.5M10.75 7.5V5a1 1 0 0 1 2 0v4.75a5 5 0 0 1-5 5c-2 0-3.2-.9-4.1-2.5L2 9.4c-.6-1 .8-2 1.6-1.1l1.15 1.3"/>"#)),
        "return" => g(lines!(r#"<path d="M5.5 5.5 2.25 8.75 5.5 12M2.75 8.75h8.5a2.5 2.5 0 0 0 2.5-2.5V3.5"/>"#)),
        "pin" => g(lines!(r#"<path d="M5.25 1.75h5.5M6 1.75v4.5L3.75 9.25h8.5L10 6.25v-4.5M8 9.25v5"/>"#)),
        "swatchpalette" => g(lines!(r#"<path d="M2 3.5A1.5 1.5 0 0 1 3.5 2h2A1.5 1.5 0 0 1 7 3.5v8a2.5 2.5 0 0 1-5 0ZM7 5.6l2-2a1.5 1.5 0 0 1 2.1 0l1.3 1.3a1.5 1.5 0 0 1 0 2.1L6.3 13.3M10.6 9h1.9a1.5 1.5 0 0 1 1.5 1.5v2a1.5 1.5 0 0 1-1.5 1.5h-8M4.5 11.5h.01"/>"#)),
        "wrench.and.screwdriver" => g(lines!(r#"<path d="M10 6 13.3 2.7a3.9 3.9 0 0 1-5 5L4 12.9a1.35 1.35 0 0 1-1.9-1.9L7.3 6.7a3.9 3.9 0 0 1 5-5L9 5Z"/>"#)),
        "link.slash" => g(lines!(r#"<path d="M2 2l12 12M9.5 11.75 8.25 13A3.18 3.18 0 0 1 3.75 8.5L5 7.25M7.5 3.5 8 3a3.18 3.18 0 0 1 4.5 4.5l-.5.5"/>"#)),
        _ => return None,
    })
}
