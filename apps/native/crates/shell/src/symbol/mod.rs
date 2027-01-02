//! SF Symbols as GPUI elements. AppKit draws the symbol (template, tinted with a
//! token colour) into a bitmap at the window's backing scale; the bitmap is
//! cached per name, size, weight, colour and scale.
use gpui::{prelude::*, *};
use std::{cell::RefCell, collections::HashMap, sync::Arc};

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac::system;
#[cfg(not(target_os = "macos"))]
mod elsewhere;
#[cfg(not(target_os = "macos"))]
pub(crate) use elsewhere::glyph as elsewhere;
/// Whether a symbol somebody names has a picture here, where there are fewer
/// than the Mac has.
#[cfg(not(target_os = "macos"))]
pub(crate) fn pictured(name: &str) -> bool {
    crate::icons::glyph(name).is_some() || elsewhere(name).is_some()
}
/// Only the bundled glyphs are drawn off the Mac.
#[cfg(not(target_os = "macos"))]
fn system(_: &str, _: f32, _: Weight, _: u32, _: f32) -> Option<Arc<RenderImage>> {
    None
}

/// Symbol weight, matched to the adjacent text (language §8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
}

type Key = (String, u32, Weight, u32, u32, u32);
thread_local! {
    static CACHE: RefCell<HashMap<Key, Option<Arc<RenderImage>>>> = RefCell::new(HashMap::new());
}

/// Renders `name` at `points` in `color` (0xRRGGBB) at `scale` pixels per point.
/// `None` when the symbol does not exist on this system.
pub fn rasterize(
    name: &str,
    points: f32,
    weight: Weight,
    color: u32,
    scale: f32,
) -> Option<Arc<RenderImage>> {
    rasterize_turned(name, points, weight, color, scale, 0.)
}

/// [`rasterize`], turned `degrees` clockwise about its centre. Only a
/// vendored glyph turns; an SF Symbol is drawn upright.
pub fn rasterize_turned(
    name: &str,
    points: f32,
    weight: Weight,
    color: u32,
    scale: f32,
    degrees: f32,
) -> Option<Arc<RenderImage>> {
    let key = (
        name.to_string(),
        points.to_bits(),
        weight,
        color,
        scale.to_bits(),
        degrees.to_bits(),
    );
    if let Some(hit) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return hit;
    }
    let image = draw(name, points, weight, color, scale, degrees);
    CACHE.with(|c| c.borrow_mut().insert(key, image.clone()));
    image
}

fn draw(
    name: &str,
    points: f32,
    weight: Weight,
    color: u32,
    scale: f32,
    degrees: f32,
) -> Option<Arc<RenderImage>> {
    // A vendored glyph that stands for this symbol (`crate::icons`): drawn
    // from its SVG on the same square, in the same tint.
    if let Some(glyph) = crate::icons::glyph(name) {
        let side = (points * scale).ceil().max(1.) as u32;
        let pixels = crate::icons::tinted_bgra(glyph, side, color, degrees)?;
        let buffer = image::RgbaImage::from_raw(side, side, pixels)?;
        return Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])));
    }
    system(name, points, weight, color, scale)
}

/// An SF Symbol element `points` square, tinted `color`. Draws nothing (but
/// keeps its size) when the symbol is unavailable.
pub fn symbol(name: &str, points: f32, weight: Weight, color: u32, window: &Window) -> AnyElement {
    symbol_turned(name, points, weight, color, 0., window)
}

/// [`symbol`] turned `degrees` clockwise (a chevron whose menu is open).
pub fn symbol_turned(
    name: &str,
    points: f32,
    weight: Weight,
    color: u32,
    degrees: f32,
    window: &Window,
) -> AnyElement {
    match rasterize_turned(name, points, weight, color, window.scale_factor(), degrees) {
        Some(image) => img(ImageSource::Render(image))
            .flex_none()
            .size(px(points))
            .into_any_element(),
        None => div().flex_none().size(px(points)).into_any_element(),
    }
}

/// The shared panel identity used by library covers and workspace maps.
pub fn panel_symbol(id: &str) -> &'static str {
    match id {
        "viewer" => "viewfinder",
        "inspector" => "slider.horizontal.3",
        "timeline" => "timeline.selection",
        "project" | "assets" => "folder",
        "effects" | "fxbrowser" => "wand.and.stars",
        "effect-controls" | "layer-effects" => "diamond",
        "agent" => "sparkles",
        "notes" => "note.text",
        "perf" => "speedometer",
        "shader" => "chevron.left.forwardslash.chevron.right",
        "takes" => "square.stack.3d.up",
        "workspaces" => "rectangle.3.group",
        "captions" => "captions.bubble",
        "transcript" => "textformat",
        "mixer" => "speaker.wave.2",
        "easing" => "point.topleft.down.to.point.bottomright.curvepath",
        "outliner" => "list.bullet.indent",
        "color" => "paintpalette",
        "scopes" => "waveform.path.ecg",
        "gradient" => "circle.lefthalf.filled",
        _ => "rectangle.on.rectangle",
    }
}

/// Extensions may supply an SF Symbol; unrecognised icon formats keep the neutral fallback.
pub fn panel_symbol_with_manifest<'a>(id: &str, manifest: Option<&'a str>) -> &'a str {
    let builtin = panel_symbol(id);
    if builtin != "rectangle.on.rectangle" {
        return builtin;
    }
    manifest
        .filter(|name| rasterize(name, 14., Weight::Regular, 0, 1.).is_some())
        .unwrap_or(builtin)
}

#[cfg(test)]
mod panel_symbol_tests {
    #[test]
    fn builtins_aliases_and_unknown_panels_have_symbols() {
        assert_eq!(super::panel_symbol("timeline"), "timeline.selection");
        assert_eq!(
            super::panel_symbol_with_manifest("timeline", Some("unknown-icon")),
            "timeline.selection"
        );
        assert_eq!(
            super::panel_symbol_with_manifest("custom", None),
            "rectangle.on.rectangle"
        );
        assert_eq!(
            super::panel_symbol("assets"),
            super::panel_symbol("project")
        );
        assert_eq!(
            super::panel_symbol("com.example.custom"),
            "rectangle.on.rectangle"
        );
    }
}

/// A picture already decoded (straight RGBA, `width` × `height`) as GPUI
/// draws it: shown from the first frame it is laid out in, where a path
/// loads after it.
pub fn picture(width: u32, height: u32, mut rgba: Vec<u8>) -> Option<Arc<RenderImage>> {
    for p in rgba.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(width, height, rgba)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

/// Off the Mac a name without a glyph is an empty square: none may be used.
#[cfg(all(test, not(target_os = "macos")))]
mod every_symbol_has_a_glyph {
    use std::path::Path;

    /// The names a line of source gives for a symbol.
    fn names(line: &str) -> Vec<&str> {
        let mut out = vec![];
        for key in ["symbol=", "symbol: ", "symbol(", "Symbol(", "Titled(", "\"symbol\": "] {
            // `panel_symbol(` takes a panel's name.
            for (at, _) in line.match_indices(key).filter(|(at, _)| !line[..*at].ends_with('_')) {
                let rest = line[at + key.len()..].trim_start_matches(['{', '&', ' ']);
                let rest = rest.strip_prefix("Some(").unwrap_or(rest);
                let mut before = "";
                for (i, part) in rest.split('"').enumerate() {
                    let name = !part.is_empty()
                        && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.');
                    // The first thing it is given, or one of two or more by turns.
                    let turn = ["? ", ": ", "=> ", "{ "].iter().any(|end| before.ends_with(end));
                    if i % 2 == 1 && name && (before.is_empty() || turn && part.contains('.')) {
                        out.push(part);
                    }
                    before = part;
                }
            }
        }
        out
    }
    fn look(dir: &Path, seen: &mut usize, without: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
            if path.is_dir() {
                if !["tests", "mac", "node_modules", "target", "fixtures", "compiler", "examples"].contains(&name.as_str()) {
                    look(&path, seen, without);
                }
                continue;
            }
            let source = [".rs", ".ts", ".tsx"].iter().any(|end| name.ends_with(end));
            if !source || name.contains("test") || name == "mac.rs" {
                continue;
            }
            for (n, line) in std::fs::read_to_string(&path).unwrap_or_default().lines().enumerate() {
                for symbol in names(line) {
                    *seen += 1;
                    if crate::icons::glyph(symbol).is_none() {
                        without.push(format!("{symbol}: {}:{}", path.display(), n + 1));
                    }
                }
            }
        }
    }
    #[test]
    fn in_the_app_and_its_panels() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let (mut seen, mut without) = (0, vec![]);
        for dir in ["..", "../../js/v4"] {
            look(&here.join(dir), &mut seen, &mut without);
        }
        assert!(seen > 150, "only {seen} names were found");
        assert!(without.is_empty(), "no glyph for\n{}", without.join("\n"));
    }
    #[test]
    fn and_each_draws_inside_its_square() {
        let side = 64usize;
        let source = include_str!("elsewhere.rs");
        let table = &source[source.find("Some(match name {").unwrap()..];
        let arms = table.lines().filter_map(|line| line.trim_start().split_once("\" => "));
        let names: Vec<&str> = arms.flat_map(|(names, _)| names.split('"').filter(|n| !n.is_empty() && *n != " | ")).collect();
        assert!(names.len() > 90, "{}", names.len());
        for name in names {
            let glyph = crate::icons::glyph(name).unwrap_or_else(|| panic!("{name}"));
            let c = crate::icons::coverage(glyph, side as u32).unwrap_or_else(|| panic!("{name} doesn't parse"));
            let inked = c.iter().filter(|a| **a > 128).count();
            assert!(inked > side * side / 40, "{name} draws too little: {inked}");
            let mut edge = (0..side).flat_map(|i| [i, (side - 1) * side + i, i * side, i * side + side - 1]);
            assert!(edge.all(|i| c[i] < 128), "{name} touches its square's edge");
        }
    }
}
