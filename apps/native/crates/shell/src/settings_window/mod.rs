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

// Tiles. One drawing for every place a section's tile shows (the sidebar,
// the page header), rendered from SVG once per appearance and size.

/// The SVG's room around the tile for its shadow, in tile units (22).
const TILE_UNITS: f64 = 22.;
const MARGIN_UNITS: f64 = 3.;
fn tile_margin(side: f64) -> f64 {
    MARGIN_UNITS * side / TILE_UNITS
}
#[cfg(target_os = "macos")]
fn tile_top_margin(side: f64) -> f64 {
    tile_margin(side)
}
fn tile_size(side: f64) -> (f64, f64) {
    let s = side + 2. * tile_margin(side);
    (s, s)
}
/// The image is centred on the tile, so its centre is the tile's.
#[cfg(target_os = "macos")]
fn tile_centre_offset(_side: f64) -> f64 {
    0.
}

macro_rules! pierre {
    ($name:literal) => {
        include_str!(concat!("../../icons/pierre/Icon", $name, ".svg"))
    };
}
macro_rules! drawn {
    ($name:literal) => {
        include_str!(concat!("../../icons/powermove/", $name, ".svg"))
    };
}

/// A section's glyph, all in one filled style: Pierre's filled glyphs, or
/// ours drawn in its grammar where it has none or only an outline (film,
/// photo, keyboard, drive, blocks, prompt, window).
fn glyph(id: &str) -> Option<&'static str> {
    Some(match id {
        "general" => pierre!("GearFill"),
        "playback" => drawn!("play"),
        "project" => drawn!("film"),
        "media" => drawn!("photo"),
        "shortcuts" => drawn!("keyboard"),
        "transcription" => pierre!("Microphone"),
        "storage" => drawn!("drive"),
        "providers" => pierre!("KeyFill"),
        "agents" => pierre!("Sparkles"),
        "interface" => drawn!("window"),
        "extensions" => drawn!("blocks"),
        "privacy" => pierre!("ShieldFill"),
        "about" => pierre!("InfoFill"),
        "account" => drawn!("account"),
        "workspaces" => drawn!("team"),
        // The sign-in sheet's tile.
        "powermove" => drawn!("powermove"),
        // Settings › Agents' apps with no mark of their own.
        "terminal" => drawn!("prompt"),
        "window" => drawn!("window"),
        // Settings › Mods & Extensions' kinds (panels are "window", media
        // "media", anything else "extensions").
        "effects" => drawn!("wand"),
        "appearance" => drawn!("diamond-half"),
        "layers" => drawn!("rect-stack"),
        "tools" => drawn!("pen"),
        "forks" => drawn!("path"),
        "mods" => drawn!("sliders"),
        _ => return None,
    })
}

/// The inside of a 16-unit glyph file, painted with `paint`. A mask's own
/// black and white stay as they are (painting them would fill the glyph's
/// knock-outs).
fn glyph_body(svg: &str, paint: &str) -> String {
    let start = svg
        .find("<svg")
        .and_then(|at| svg[at..].find('>').map(|end| at + end + 1));
    let end = svg.rfind("</svg>");
    let inner = match (start, end) {
        (Some(start), Some(end)) if start < end => &svg[start..end],
        _ => "",
    };
    let recolour = |part: &str| {
        part.replace("fill=\"black\"", &format!("fill=\"{paint}\""))
            .replace("stroke=\"black\"", &format!("stroke=\"{paint}\""))
    };
    let mut out = String::new();
    let mut rest = inner;
    while let Some(at) = rest.find("<mask") {
        out += &recolour(&rest[..at]);
        let close = rest[at..]
            .find("</mask>")
            .map_or(rest.len(), |c| at + c + "</mask>".len());
        out += &rest[at..close];
        rest = &rest[close..];
    }
    out + &recolour(rest)
}

/// A continuous-corner square (a superellipse) of side `s` at the origin,
/// inset by `inset`.
fn squircle(s: f64, inset: f64) -> String {
    let a = s / 2. - inset;
    let n = 5.;
    let steps = 120;
    let mut d = String::new();
    for i in 0..steps {
        let t = std::f64::consts::TAU * i as f64 / steps as f64;
        let (sin, cos) = t.sin_cos();
        let x = s / 2. + a * cos.signum() * cos.abs().powf(2. / n);
        let y = s / 2. + a * sin.signum() * sin.abs().powf(2. / n);
        d.push_str(&format!("{}{x:.3} {y:.3}", if i == 0 { "M" } else { "L" }));
    }
    d.push('Z');
    d
}

/// The colours of one tile family in one appearance.
/// The tile: a dark (light in Aqua) squircle with a soft top light, an
/// inner edge and a monochrome glyph pressed into it (`TilePalette`).
fn look(dark: bool) -> pm_design::TilePalette {
    let scheme = if dark {
        pm_design::Scheme::Dark
    } else {
        pm_design::Scheme::Light
    };
    pm_design::Settings::of(scheme).tile
}

/// The real Powermove app icon (the sign-in sheet's tile), on the tile's
/// canvas with its drop shadow.
fn app_icon_svg(dark: bool) -> String {
    let source = if dark {
        include_str!("../../assets/brand/app-icon-dark.svg")
    } else {
        include_str!("../../assets/brand/app-icon-light.svg")
    };
    let t = look(dark);
    let s = TILE_UNITS;
    let m = MARGIN_UNITS;
    let full = s + 2. * m;
    let (iw, ih) = view_box(source).unwrap_or((1024., 1024.));
    let body = source
        .find("<svg")
        .and_then(|at| source[at..].find('>').map(|end| at + end + 1))
        .zip(source.rfind("</svg>"))
        .filter(|(a, b)| a < b)
        .map_or("", |(a, b)| &source[a..b]);
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{full}" height="{full}" viewBox="{nm} {nm} {full} {full}">
<defs><filter id="drop" x="-30%" y="-30%" width="160%" height="160%"><feDropShadow dx="0" dy="{sd}" stdDeviation="{sb}" flood-color="{shc}" flood-opacity="{so}"/></filter></defs>
<g filter="url(#drop)"><g transform="scale({kx} {ky})">{body}</g></g>
</svg>"##,
        nm = -m,
        sd = t.shadow_offset,
        sb = t.shadow_blur,
        shc = pm_design::css(t.shadow),
        so = t.shadow_opacity,
        kx = s / iw,
        ky = s / ih,
    )
}

/// An SVG's view box size (width, height).
fn view_box(svg: &str) -> Option<(f64, f64)> {
    let at = svg.find("viewBox=\"")? + "viewBox=\"".len();
    let end = svg[at..].find('"')? + at;
    let n: Vec<f64> = svg[at..end]
        .split_whitespace()
        .filter_map(|v| v.parse().ok())
        .collect();
    (n.len() == 4).then(|| (n[2], n[3]))
}

fn tile_svg(id: &str, dark: bool) -> Option<String> {
    if id == "powermove" {
        return Some(app_icon_svg(dark));
    }
    let source = glyph(id)?;
    let glyph = glyph_body(source, "url(#g)");
    let t = look(dark);
    let s = TILE_UNITS;
    let m = MARGIN_UNITS;
    let full = s + 2. * m;
    // The glyph: 14 of the tile's 22 units across its longer side, centred
    // (Pierre's are 16 units; the Powermove mark has its own box).
    let (gw, gh) = view_box(source).unwrap_or((16., 16.));
    let k = 14. / gw.max(gh);
    let (ax, ay) = ((s - gw * k) / 2., (s - gh * k) / 2.);
    Some(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{full}" height="{full}" viewBox="{nm} {nm} {full} {full}">
<defs>
<linearGradient id="body" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{b0}"/><stop offset="1" stop-color="{b1}"/></linearGradient>
<linearGradient id="edge" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{ec}" stop-opacity="{e0}"/><stop offset="1" stop-color="{ec}" stop-opacity="{e1}"/></linearGradient>
<radialGradient id="light" cx="0.5" cy="0" r="0.9"><stop offset="0" stop-color="{lc}" stop-opacity="{light}"/><stop offset="1" stop-color="{lc}" stop-opacity="0"/></radialGradient>
<linearGradient id="g" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="0" y2="{gh}"><stop offset="0" stop-color="{g0}"/><stop offset="1" stop-color="{g1}"/></linearGradient>
<filter id="drop" x="-30%" y="-30%" width="160%" height="160%"><feDropShadow dx="0" dy="{sd}" stdDeviation="{sb}" flood-color="{shc}" flood-opacity="{so}"/></filter>
<filter id="press" x="-30%" y="-30%" width="160%" height="160%"><feDropShadow dx="0" dy="0.55" stdDeviation="0.3" flood-color="{pc}" flood-opacity="{po}"/></filter>
</defs>
<path d="{outer}" fill="url(#body)" filter="url(#drop)"/>
<path d="{outer}" fill="url(#light)"/>
<path d="{inner}" fill="none" stroke="url(#edge)" stroke-width="0.5"/>
<g filter="url(#press)"><g transform="translate({ax} {ay}) scale({k})">{glyph}</g></g>
</svg>"##,
        nm = -m,
        b0 = pm_design::css(t.body_top),
        b1 = pm_design::css(t.body_bottom),
        ec = pm_design::css(t.edge),
        e0 = t.edge_top,
        e1 = t.edge_bottom,
        lc = pm_design::css(t.light),
        light = t.light_opacity,
        g0 = pm_design::css(t.glyph_top),
        g1 = pm_design::css(t.glyph_bottom),
        shc = pm_design::css(t.shadow),
        sd = t.shadow_offset,
        sb = t.shadow_blur,
        so = t.shadow_opacity,
        pc = pm_design::css(t.press),
        po = t.press_opacity,
        outer = squircle(s, 0.),
        inner = squircle(s, 0.25),
    ))
}

/// A section's tile as PNG bytes at `side` points drawn at `scale` (for a
/// GPUI view: the sign-in sheet's Powermove tile), its shadow margin around it.
pub fn tile_png(id: &str, dark: bool, side: f64, scale: f64) -> Option<Vec<u8>> {
    let image = tile_pixels(id, dark, side, scale)?;
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).ok()?;
    Some(bytes.into_inner())
}

fn tile_pixels(id: &str, dark: bool, side: f64, scale: f64) -> Option<image::RgbaImage> {
    let (w, h) = tile_size(side);
    svg_pixels(&tile_svg(id, dark)?, (w * scale).round() as u32, (h * scale).round() as u32)
}

/// `svg` drawn `w` × `h` pixels, straight alpha.
pub fn svg_pixels(svg: &str, w: u32, h: u32) -> Option<image::RgbaImage> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(w, h)?;
    let view = tree.size();
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(w as f32 / view.width(), h as f32 / view.height()),
        &mut pixmap.as_mut(),
    );
    // tiny-skia's pixels are premultiplied; PNG's are not.
    let mut rgba = Vec::with_capacity(pixmap.data().len());
    for px in pixmap.pixels() {
        let c = px.demultiply();
        rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    image::RgbaImage::from_raw(w, h, rgba)
}
/// The room a tile's image keeps around the tile, in points.
pub fn tile_image_size(side: f64) -> (f64, f64) {
    tile_size(side)
}

#[cfg(test)]
mod tile_tests {
    use super::*;

    const IDS: &[&str] = &[
        "general",
        "playback",
        "workspaces",
        "project",
        "media",
        "shortcuts",
        "storage",
        "providers",
        "agents",
        "transcription",
        "interface",
        "extensions",
        "privacy",
        "about",
        "terminal",
        "window",
        "powermove",
    ];

    #[test]
    fn every_tile_renders_in_both_appearances() {
        for id in IDS {
            for dark in [true, false] {
                let png = tile_png(id, dark, 22., 2.).unwrap_or_else(|| panic!("{id} {dark}"));
                assert!(png.len() > 200, "{id} {dark}");
            }
        }
    }

    /// Every section's tile is the one grey material: no tinted body.
    #[test]
    fn section_tiles_are_monochrome() {
        use resvg::{tiny_skia, usvg};
        for id in &IDS[..14] {
            for dark in [true, false] {
                let svg = tile_svg(id, dark).unwrap();
                let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).unwrap();
                let mut pixmap = tiny_skia::Pixmap::new(48, 48).unwrap();
                let view = tree.size();
                resvg::render(
                    &tree,
                    tiny_skia::Transform::from_scale(48. / view.width(), 48. / view.height()),
                    &mut pixmap.as_mut(),
                );
                for px in pixmap.pixels() {
                    let c = px.demultiply();
                    let (r, g, b) = (c.red() as i32, c.green() as i32, c.blue() as i32);
                    let spread = r.max(g).max(b) - r.min(g).min(b);
                    assert!(c.alpha() < 255 || spread <= 12, "{id} {dark}: {r} {g} {b}");
                }
            }
        }
    }
}
