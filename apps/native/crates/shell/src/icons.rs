//! Vendored glyphs (`icons/`, see its README): where one stands for an SF
//! Symbol of the same meaning, the app draws it instead, in the same place,
//! size and tint. Pierre's set (Apache-2.0) covers the general chrome, its
//! filled variant wherever it has one; glyphs it has no counterpart for are
//! drawn on the same grid in the same grammar (`icons/powermove`). SF Symbols
//! stay where AppKit itself draws the glyph inside a control (pop-up chevrons,
//! switches, menu marks, the window buttons) and for names not mapped here.
use resvg::{tiny_skia, usvg};

/// A vendored glyph: its SVG (a 16 px grid; a wider one is fitted by its
/// longer side), how many quarter turns (clockwise) it is drawn at, whether
/// it is mirrored left to right first, and its size against the shared
/// `FILL` (1 for all but a glyph matched by eye to the SF Symbol it replaced),
/// and, for a product mark that keeps its own colour (0xRRGGBB), that colour
/// in place of the surface's tint.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub svg: &'static str,
    pub turns: u8,
    pub mirror: bool,
    pub size: f32,
    pub color: Option<u32>,
    /// True when the SVG carries its own full-colour artwork (e.g. the
    /// Powermove app icon) rather than a single-ink template mask.
    pub full_color: bool,
}

macro_rules! pierre {
    ($name:literal) => {
        include_str!(concat!("../icons/pierre/Icon", $name, ".svg"))
    };
}
macro_rules! drawn {
    ($name:literal) => {
        include_str!(concat!("../icons/powermove/", $name, ".svg"))
    };
}

/// The vendored glyph that stands for SF Symbol `name`, if one does.
pub fn glyph(name: &str) -> Option<Glyph> {
    let g = |svg| {
        Some(Glyph {
            svg,
            turns: 0,
            mirror: false,
            size: 1.,
            color: None,
            full_color: false,
        })
    };
    let turned = |svg, turns| {
        Some(Glyph {
            svg,
            turns,
            mirror: false,
            size: 1.,
            color: None,
            full_color: false,
        })
    };
    match name {
        // Home stands among SF Symbols in the toolbar: the filled house at
        // the optical size of the SF `house` it replaced (14 pt ink in a
        // 14 pt square, where the shared fill would make it 12.25 pt).
        "house" => Some(Glyph {
            svg: pierre!("HomeFill"),
            turns: 0,
            mirror: false,
            size: 16. / 14.,
            color: None,
            full_color: false,
        }),
        "align.horizontal.left" => g(pierre!("AlignLeft")),
        "align.horizontal.center" => g(pierre!("AlignCenter")),
        "align.horizontal.right" => g(pierre!("AlignRight")),
        // The same three drawings turned a quarter: one family.
        "align.vertical.top" => turned(pierre!("AlignLeft"), 1),
        "align.vertical.center" => turned(pierre!("AlignCenter"), 1),
        "align.vertical.bottom" => turned(pierre!("AlignRight"), 1),
        "distribute.horizontal.center" => g(drawn!("distribute-horizontal")),
        "distribute.vertical.center" => turned(drawn!("distribute-horizontal"), 1),
        // Chrome.
        // Pierre's plus spans 10 of 16 px in a 1.5 px line: beside the
        // search glass it reads small and thin, so it is drawn full size.
        "plus" => g(drawn!("plus")),
        // The Agent composer's "+": the same plus in Pierre's 1.5 px line,
        // drawn large and light beside the draft.
        "composer.add" => g(drawn!("plus-thin")),
        // The composer's Comment: a comment pin's own shape, in the same
        // line as its "+".
        "composer.comment" => g(drawn!("comment")),
        // The composer's Send and Stop, inside their circle.
        "composer.send" => turned(pierre!("Arrow"), 1),
        "composer.stop" => g(drawn!("stop")),
        // The model chooser's one small chevron.
        "composer.chevron" => g(pierre!("ChevronSm")),
        // Provider marks beside the model's name. OpenAI's blossom
        // identifies ChatGPT and OpenAI, monochrome (as in Settings, see its
        // ATTRIBUTION); the Claude logo identifies Claude, Claude Code and
        // Anthropic keys, in its own colour (SVGL's file, unchanged, same
        // ATTRIBUTION); custom endpoints show Pierre's neutral sparkle.
        "provider.chatgpt" => Some(Glyph {
            svg: include_str!("../../app/assets/settings-agent-icons/openai-blossom.svg"),
            turns: 0,
            mirror: false,
            // The official file keeps clear space round the mark (about half
            // its square): drawn at the sparkle's size.
            size: 2.,
            color: None,
            full_color: false,
        }),
        "provider.claude" | "provider.anthropic" => Some(Glyph {
            svg: include_str!("../../app/assets/settings-agent-icons/claude-ai-icon.svg"),
            turns: 0,
            mirror: false,
            size: 1.,
            color: Some(0xD97757),
            full_color: false,
        }),
        "provider.compatible" => g(pierre!("Sparkle")),
        // Powermove Aerolite: the app's own icon, drawn in full colour.
        "provider.powermove" => Some(Glyph {
            svg: drawn!("powermove"),
            turns: 0,
            mirror: false,
            size: 1.,
            color: None,
            full_color: true,
        }),
        "minus" => g(pierre!("Minus")),
        // Apple's own on the Mac, and the bar of a window with no system frame.
        #[cfg(not(target_os = "macos"))]
        "square.and.arrow.up" => g(drawn!("export")),
        #[cfg(not(target_os = "macos"))]
        "hand.raised" => g(drawn!("hand")),
        #[cfg(not(target_os = "macos"))]
        "rotate.right" => g(pierre!("Reload")),
        #[cfg(not(target_os = "macos"))]
        "macwindow" => g(drawn!("window")),
        "window.menu" => g(drawn!("menu")),
        "window.maximize" => g(drawn!("maximize")),
        "window.restore" => g(drawn!("restore")),
        "xmark" => g(pierre!("X")),
        "ellipsis" => g(pierre!("Ellipsis")),
        "eyedropper" => g(drawn!("eyedropper")),
        // A value's own Copy, beside other glyphs of this set.
        // It alone fills its whole grid: drawn as large as they read.
        "value.copy" => Some(Glyph {
            svg: pierre!("Copy"),
            turns: 0,
            mirror: false,
            size: 0.8,
            color: None,
            full_color: false,
        }),
        "magnifyingglass" => g(pierre!("Search")),
        "gearshape" => g(pierre!("GearFill")),
        "sparkles" => g(pierre!("Sparkles")),
        "square.grid.2x2" => g(drawn!("grid")),
        "trash" => g(drawn!("trash")),
        "clock.fill" => g(drawn!("recents")),
        "calendar" => g(drawn!("calendar")),
        "basket.fill" => g(drawn!("store")),
        "person.crop.circle.fill" => g(drawn!("account")),
        "bell.fill" => g(drawn!("bell")),
        "person.2.fill" => g(drawn!("team")),
        "folder" => g(pierre!("Folder")),
        "list.bullet" => g(pierre!("ListUnordered")),
        "link" => g(pierre!("Link")),
        "icloud.and.arrow.down" => g(pierre!("Download")),
        "sync.push" => turned(pierre!("Arrow"), 1),
        "sync.pull" => turned(pierre!("Arrow"), 3),
        "sync.done" => g(drawn!("check")),
        "sync.offline" => g(drawn!("cloud-off")),
        "exclamationmark.triangle.fill" => g(pierre!("CiWarningFill")),
        "arrow.clockwise" => g(pierre!("Reload")),
        "arrow.counterclockwise" => Some(Glyph {
            svg: pierre!("Reload"),
            turns: 0,
            mirror: true,
            size: 1.,
            color: None,
            full_color: false,
        }),
        // Pierre's chevron points down; the others are it turned.
        "chevron.down" => g(pierre!("Chevron")),
        "chevron.left" => turned(pierre!("Chevron"), 1),
        "chevron.up" => turned(pierre!("Chevron"), 2),
        "chevron.right" => turned(pierre!("Chevron"), 3),
        // Tools (the toolbar's segments and the Shape tool's kinds).
        "cursorarrow" => g(pierre!("Cursor")),
        "crop.rotate" => g(pierre!("Reload")),
        "scope" => g(drawn!("anchor")),
        "square.on.circle" => g(drawn!("shape")),
        // The Pen tool draws paths: a nib, not Pierre's pencil (rename).
        "pencil.tip" => g(drawn!("pen")),
        "vector.bend" => g(drawn!("bend")),
        "scissors" => g(drawn!("cut")),
        "textformat" => g(pierre!("Type")),
        // The timeline's edit tools (the toolbar's Select segment): Selection is the
        // toolbar's arrow; Split is a razor blade; the trim tools (Roll,
        // Ripple, Slip, Slide) share an edit line with a handle each side.
        "timeline.blade" => g(drawn!("blade")),
        "timeline.trim" => g(drawn!("trim")),
        "square" | "square.fill" => g(drawn!("rectangle")),
        "app" => g(pierre!("Squircle")),
        "circle" => g(pierre!("CircleFill")),
        // Of two to choose from, one that isn't chosen.
        "choice" => g(drawn!("ring")),
        "hexagon" => g(drawn!("hexagon")),
        "star" => g(pierre!("StarFill")),
        // Timeline rows: switches and transport.
        "eye" => g(pierre!("Eye")),
        "eye.slash" => g(pierre!("EyeSlash")),
        "lock" => g(pierre!("Lock")),
        "lock.open" => g(pierre!("LockOpen")),
        "shield.fill" => g(pierre!("ShieldFill")),
        "speaker.wave.2" => g(drawn!("speaker")),
        "speaker.slash" => g(drawn!("speaker-off")),
        // Solo, as After Effects shows it: a dot, small while off (the
        // timeline dims it), larger in the accent while on.
        "s.circle.fill" => g(drawn!("solo")),
        "s.circle" => g(drawn!("solo-off")),
        // Shy: the filled face in both states (its dashed twin reads as a
        // sun at 1x); the timeline dims it while off.
        "face.dashed" | "face.dashed.fill" => g(pierre!("EmojiSmileFill")),
        "play.fill" => g(drawn!("play")),
        "pause.fill" => g(drawn!("pause")),
        "backward.end.fill" => g(drawn!("backward-end")),
        "backward.frame.fill" => g(drawn!("backward-frame")),
        "forward.frame.fill" => g(drawn!("forward-frame")),
        "forward.end.fill" => g(drawn!("forward-end")),
        // What a value is, inside its well (Properties).
        "angle" => g(drawn!("angle")),
        "skew" => g(drawn!("skew")),
        "scale.horizontal" => g(drawn!("scale-across")),
        "scale.vertical" => turned(drawn!("scale-across"), 1),
        "scale.depth" => g(drawn!("scale-deep")),
        "circle.lefthalf.filled" => g(drawn!("opacity")),
        "text.leading" => g(drawn!("leading")),
        "text.tracking" => g(drawn!("tracking")),
        "textformat.size" => g(drawn!("text-size")),
        "stroke.width" => g(drawn!("stroke-width")),
        "speed" => g(drawn!("speed")),
        "feather" => g(drawn!("feather")),
        "fade.in" => g(drawn!("fade")),
        "fade.out" => Some(Glyph {
            svg: drawn!("fade"),
            turns: 0,
            mirror: true,
            size: 1.,
            color: None,
            full_color: false,
        }),
        "flip.horizontal" => g(drawn!("flip")),
        "flip.vertical" => turned(drawn!("flip"), 1),
        "corners.all" => g(drawn!("corners-all")),
        "corners.each" => g(drawn!("corners-each")),
        "corner.top.left" => g(drawn!("corner")),
        "corner.top.right" => turned(drawn!("corner"), 1),
        "corner.bottom.right" => turned(drawn!("corner"), 2),
        "corner.bottom.left" => turned(drawn!("corner"), 3),
        "checkmark" => g(drawn!("check")),
        "motion.blur" => g(drawn!("motion-blur")),
        "pick.whip" => g(drawn!("pick-whip")),
        "square.outline" => g(drawn!("square-outline")),
        "chart.xyaxis.line" => g(drawn!("graph-line")),
        "cube" => g(drawn!("layer-cube")),
        "cube.fill" => g(drawn!("layer-cube-fill")),
        "stopwatch" => g(drawn!("stopwatch")),
        "stopwatch.fill" => g(drawn!("stopwatch-fill")),
        "diamond" => g(drawn!("diamond-outline")),
        "diamond.fill" => g(drawn!("diamond")),
        "diamond.lefthalf.filled" => g(drawn!("diamond-half")),
        "wand.and.rays" | "wand.and.stars" => g(drawn!("wand")),
        "point.topleft.down.to.point.bottomright.curvepath" => g(drawn!("path")),
        "arrow.right.and.line.vertical.and.arrow.left" => g(drawn!("squeeze")),
        // The timeline's snapping switch: Pierre has no magnet.
        "magnet" => g(drawn!("magnet")),
        "captions.bubble" => g(pierre!("CommentFill")),
        // Layer kinds (rows, the Project panel).
        "film" => g(drawn!("film")),
        "film.stack" => g(drawn!("film-stack")),
        "photo" | "photo.on.rectangle" | "photo.on.rectangle.angled.fill" => g(pierre!("Image")),
        "photo.stack" => g(drawn!("photo-stack")),
        "waveform" => g(drawn!("waveform")),
        "music.note" => g(drawn!("note")),
        "slider.horizontal.3" => g(drawn!("sliders")),
        "circle.dashed" => g(drawn!("null")),
        "camera" => g(drawn!("camera")),
        "square.stack" => g(drawn!("stack")),
        "rectangle.stack" => g(drawn!("rect-stack")),
        "square.dashed" => g(drawn!("dashed")),
        "lightbulb" => g(pierre!("BulbFill")),
        "square.stack.3d.up" | "square.stack.3d.down.right" => g(pierre!("Layers")),
        // The Store: a listing's facts, its files, and its lists' controls.
        "tag" => g(pierre!("TagFill")),
        "arrow.down.circle" => g(pierre!("Download")),
        "arrow.triangle.branch" => g(pierre!("Branch")),
        "checkmark.shield" | "exclamationmark.shield" => g(pierre!("ShieldFill")),
        "laptopcomputer" => g(pierre!("Laptop")),
        "doc.text" => g(pierre!("FileText")),
        "book" => g(pierre!("Book")),
        "chevron.left.forwardslash.chevron.right" => g(pierre!("Code")),
        "file" => g(pierre!("File")),
        "file.code" => g(pierre!("FileCode")),
        "file.data" => g(pierre!("Braces")),
        "folder.open" => g(pierre!("FolderOpen")),
        "sparkle" => g(pierre!("Sparkle")),
        "pencil" => g(pierre!("Pencil")),
        "line.3.horizontal.decrease" => g(pierre!("Filter")),
        "arrow.up.arrow.down" => g(pierre!("ArrowsUpDown")),
        // Agent provider marks in the composer model picker.
        "provider.openai" => g(drawn!("provider-openai")),
        // Onboarding's community links, monochrome.
        "brand.discord" => g(pierre!("BrandDiscord")),
        "brand.github" => g(pierre!("BrandGithub")),
        // The system has the rest on the Mac.
        #[cfg(not(target_os = "macos"))]
        _ => crate::symbol::elsewhere(name),
        #[cfg(target_os = "macos")]
        _ => None,
    }
}

/// How much of a symbol's square a vendored glyph fills: the 16 px grid
/// drawn edge to edge reads larger than an SF Symbol of the same point size,
/// so it stands a little inside (matched by eye against SF neighbours).
pub const FILL: f32 = 14. / 16.;

/// `glyph`'s coverage (0–255 per pixel) on a `side` × `side` canvas, centred,
/// its longer side filling `FILL` × `glyph.size` of it.
pub fn coverage(glyph: Glyph, side: u32) -> Option<Vec<u8>> {
    turned(glyph, side, 0.)
}

/// `glyph` rasterised on a `side` × `side` canvas, centred, turned `degrees`
/// clockwise, as premultiplied RGBA (`tiny_skia` pixel layout).
pub fn rgba(glyph: Glyph, side: u32, degrees: f32) -> Option<Vec<u8>> {
    let tree = usvg::Tree::from_str(glyph.svg, &usvg::Options::default()).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(side, side)?;
    let (w, h) = (tree.size().width(), tree.size().height());
    let scale = side as f32 * FILL * glyph.size / w.max(h);
    let (cx, cy) = (w / 2., h / 2.);
    let half = side as f32 / 2.;
    let mut transform = tiny_skia::Transform::from_translate(half, half)
        .pre_rotate(degrees)
        .pre_scale(scale, scale)
        .pre_rotate(90. * glyph.turns as f32);
    if glyph.mirror {
        transform = transform.pre_scale(-1., 1.);
    }
    let transform = transform.pre_translate(-cx, -cy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Some(pixmap.take())
}

/// `glyph`'s coverage turned `degrees` clockwise about its centre (a
/// chevron springing round to point up while its menu is open).
fn turned(glyph: Glyph, side: u32, degrees: f32) -> Option<Vec<u8>> {
    Some(
        rgba(glyph, side, degrees)?
            .chunks_exact(4)
            .map(|p| p[3])
            .collect(),
    )
}

/// `glyph` tinted `color` (0xRRGGBB), or in its own colour, turned
/// `degrees` clockwise, as straight BGRA, GPUI's sprite format.
pub fn tinted_bgra(glyph: Glyph, side: u32, color: u32, degrees: f32) -> Option<Vec<u8>> {
    if glyph.full_color {
        let premul = rgba(glyph, side, degrees)?;
        let mut out = Vec::with_capacity(premul.len());
        for p in premul.chunks_exact(4) {
            let a = p[3];
            if a == 0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else if a == 255 {
                out.extend_from_slice(&[p[2], p[1], p[0], 255]);
            } else {
                let un = |v: u8| ((u16::from(v) * 255 + u16::from(a) / 2) / u16::from(a)).min(255) as u8;
                out.extend_from_slice(&[un(p[2]), un(p[1]), un(p[0]), a]);
            }
        }
        return Some(out);
    }
    let color = glyph.color.unwrap_or(color);
    let (r, g, b) = ((color >> 16) as u8, (color >> 8) as u8, color as u8);
    Some(
        turned(glyph, side, degrees)?
            .into_iter()
            .flat_map(|a| [b, g, r, a])
            .collect(),
    )
}

/// The cursor's nib uses the same pen silhouette as the toolbar. Each
/// variant pairs it with a small mark in the supplied design accent.
pub fn pen_cursor_png(mark: u8, accent: u32) -> Option<Vec<u8>> {
    let modifier = match mark {
        1 => r#"<circle cx="18" cy="15" r="2.4"/>"#,
        2 => r#"<path d="M15.5 15h5m-2.5-2.5v5"/>"#,
        3 => r#"<path d="m16 17.5 4-5"/>"#,
        _ => "",
    };
    let artwork = format!(
        r##"<svg width="23" height="23" viewBox="0 0 23 23" xmlns="http://www.w3.org/2000/svg">
        <g transform="translate(8.8 3.3) rotate(42)">
        <path d="M1 0h6v2.8H1zM0 4h8v1.5C8 8 6.4 11 4 14 1.6 11 0 8 0 5.5z" fill="white" stroke="black" stroke-width="1.2" stroke-linejoin="round"/>
        <path d="M4 8.1v4.4" stroke="black" stroke-width="1.2"/>
        <circle cx="4" cy="7.65" r="1.25" fill="black"/>
        </g>
        <g fill="none" stroke="#{accent:06x}" stroke-width="1.6" stroke-linecap="round">{modifier}</g>
        </svg>"##,
        accent = accent & 0xff_ffff,
    );
    let tree = usvg::Tree::from_str(&artwork, &usvg::Options::default()).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(69, 69)?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(3., 3.), &mut pixmap.as_mut());
    pixmap.encode_png().ok()
}

/// The viewer's turn cursor (24 pt at 3×): a quarter arc with an arrow at
/// each end, black on a white outline like AppKit's own cursors. Its arc
/// wraps a box corner that points `degrees` on screen (x right, y down);
/// the hot spot is the arc's middle, at the centre.
pub fn rotate_cursor_png(degrees: f32) -> Option<Vec<u8>> {
    // Drawn for the top-right corner (−45°): the arc's centre sits inside
    // the box, below-left of the hot spot.
    let turn = degrees + 45.;
    let shape = r#"<path d="M6.2 9.5A8.5 8.5 0 0 1 14.5 17.8" fill="none"/>
        <path d="M3.4 9.5 6.4 6.9v5.2zM14.5 20.6l2.6-3h-5.2z"/>"#;
    let artwork = format!(
        r##"<svg width="24" height="24" viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg">
        <g transform="rotate({turn} 12 12) translate(0.3 -0.3)" stroke-linejoin="round" stroke-linecap="round">
        <g fill="white" stroke="white" stroke-width="3.2">{shape}</g>
        <g fill="black" stroke="black" stroke-width="1.3">{shape}</g>
        </g>
        </svg>"##,
    );
    let tree = usvg::Tree::from_str(&artwork, &usvg::Options::default()).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(72, 72)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(3., 3.),
        &mut pixmap.as_mut(),
    );
    pixmap.encode_png().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_turn_cursor_follows_its_corner() {
        let corner = rotate_cursor_png(-45.).expect("turn cursor artwork");
        assert_ne!(
            Some(&corner),
            rotate_cursor_png(45.).as_ref(),
            "another corner, another arc"
        );
    }

    #[test]
    fn vector_pen_cursors_have_distinct_accent_marks() {
        let mut pngs = std::collections::HashSet::new();
        for mark in 0..4 {
            let png = pen_cursor_png(mark, 0x0066cc).expect("Pen cursor artwork");
            assert!(pngs.insert(png), "cursor marker {mark} has its own artwork");
        }
        assert_ne!(pen_cursor_png(1, 0x0022cc), pen_cursor_png(1, 0x22cc00));
    }

    /// Every mapped symbol the main surfaces draw.
    const MAPPED: &[&str] = &[
        "house",
        "align.horizontal.left",
        "align.horizontal.center",
        "align.horizontal.right",
        "align.vertical.top",
        "align.vertical.center",
        "align.vertical.bottom",
        "distribute.horizontal.center",
        "distribute.vertical.center",
        "plus",
        "composer.add",
        "composer.comment",
        "composer.send",
        "composer.stop",
        "composer.chevron",
        "provider.chatgpt",
        "provider.claude",
        "provider.anthropic",
        "provider.compatible",
        "provider.powermove",
        "minus",
        "window.menu",
        "window.maximize",
        "window.restore",
        "xmark",
        "ellipsis",
        "scale.horizontal",
        "scale.vertical",
        "scale.depth",
        "eyedropper",
        "value.copy",
        "magnifyingglass",
        "gearshape",
        "sparkles",
        "square.grid.2x2",
        "calendar",
        "trash",
        "folder",
        "list.bullet",
        "link",
        "icloud.and.arrow.down",
        "sync.push",
        "sync.pull",
        "sync.done",
        "sync.offline",
        "choice",
        "exclamationmark.triangle.fill",
        "arrow.clockwise",
        "arrow.counterclockwise",
        "chevron.down",
        "chevron.left",
        "chevron.up",
        "chevron.right",
        "cursorarrow",
        "crop.rotate",
        "scope",
        "square.on.circle",
        "pencil.tip",
        "vector.bend",
        "scissors",
        "textformat",
        "square",
        "square.fill",
        "app",
        "circle",
        "hexagon",
        "star",
        "eye",
        "eye.slash",
        "lock",
        "lock.open",
        "shield.fill",
        "speaker.wave.2",
        "speaker.slash",
        "s.circle.fill",
        "s.circle",
        "face.dashed",
        "face.dashed.fill",
        "play.fill",
        "pause.fill",
        "backward.end.fill",
        "backward.frame.fill",
        "forward.frame.fill",
        "forward.end.fill",
        "angle",
        "skew",
        "circle.lefthalf.filled",
        "text.leading",
        "text.tracking",
        "textformat.size",
        "corner.top.left",
        "corner.top.right",
        "corner.bottom.right",
        "corner.bottom.left",
        "checkmark",
        "motion.blur",
        "pick.whip",
        "square.outline",
        "chart.xyaxis.line",
        "cube",
        "cube.fill",
        "stopwatch",
        "stopwatch.fill",
        "diamond",
        "diamond.fill",
        "diamond.lefthalf.filled",
        "wand.and.rays",
        "wand.and.stars",
        "point.topleft.down.to.point.bottomright.curvepath",
        "arrow.right.and.line.vertical.and.arrow.left",
        "magnet",
        "captions.bubble",
        "film",
        "film.stack",
        "photo",
        "photo.on.rectangle",
        "photo.on.rectangle.angled.fill",
        "photo.stack",
        "waveform",
        "music.note",
        "slider.horizontal.3",
        "circle.dashed",
        "camera",
        "square.stack",
        "rectangle.stack",
        "square.dashed",
        "lightbulb",
        "square.stack.3d.up",
        "square.stack.3d.down.right",
        "provider.openai",
        "provider.claude",
        "brand.discord",
        "brand.github",
    ];

    /// Every mapped glyph parses, draws inside its square (nothing clipped
    /// at the canvas edge) and covers a fair part of it.
    #[test]
    fn every_glyph_draws_inside_its_square() {
        let side = 64usize;
        for name in MAPPED {
            let c = coverage(
                glyph(name).unwrap_or_else(|| panic!("{name} unmapped")),
                side as u32,
            )
            .unwrap();
            let inked = c.iter().filter(|a| **a > 128).count();
            assert!(inked > side * side / 40, "{name} draws too little: {inked}");
            let edge =
                (0..side).flat_map(|i| [i, (side - 1) * side + i, i * side, i * side + side - 1]);
            // Home alone fills its square (matched to the SF house's size).
            if *name != "house" {
                assert!(
                    edge.map(|i| c[i]).all(|a| a < 128),
                    "{name} touches its square's edge"
                );
            }
        }
    }

    /// A quarter turn moves an align-left glyph's edge line to the top; a
    /// mirror moves Reload's arrowhead to the other side; a 16 × 18 grid is
    /// fitted by its longer side.
    #[test]
    fn turns_mirrors_and_wide_grids() {
        let side = 32usize;
        let at = |c: &[u8], x: usize, y: usize| c[y * side + x];
        let left = coverage(glyph("align.horizontal.left").unwrap(), 32).unwrap();
        let top = coverage(glyph("align.vertical.top").unwrap(), 32).unwrap();
        let edge = (32. - 32. * FILL) as usize / 2 + 1;
        assert!(at(&left, edge, 16) > 200 && at(&left, 16, edge) < 50);
        assert!(at(&top, 16, edge) > 200 && at(&top, edge, 16) < 50);
        let cw = coverage(glyph("arrow.clockwise").unwrap(), 32).unwrap();
        let ccw = coverage(glyph("arrow.counterclockwise").unwrap(), 32).unwrap();
        // The ink of each half moves to the other one.
        let half = |c: &[u8], left: bool| -> u32 {
            (0..side)
                .flat_map(|y| (0..side / 2).map(move |x| (x, y)))
                .map(|(x, y)| at(c, if left { x } else { side - 1 - x }, y) as u32)
                .sum()
        };
        let (l, r) = (half(&cw, true), half(&ccw, false));
        assert!(l.abs_diff(r) * 50 < l, "{l} vs {r}");
        assert!(
            half(&cw, true).abs_diff(half(&cw, false)) * 10 > half(&cw, true),
            "Reload is not symmetric"
        );
        let folder = coverage(glyph("folder").unwrap(), 32).unwrap();
        let columns = (0..side)
            .filter(|x| (0..side).any(|y| at(&folder, *x, y) > 128))
            .count();
        assert!(columns as f32 <= 32. * FILL + 1., "{columns} columns");
    }

    /// Home stands at the optical size of the SF `house` it replaced.
    #[test]
    fn home_is_drawn_at_the_sf_house_size() {
        let c = coverage(glyph("house").unwrap(), 140).unwrap();
        let rows = (0..140)
            .filter(|y| (0..140).any(|x| c[y * 140 + x] > 128))
            .count();
        assert!((138..=140).contains(&rows), "{rows} of 140 rows");
    }
}
