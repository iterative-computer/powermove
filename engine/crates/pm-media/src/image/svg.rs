//! SVG stills through usvg and resvg (plan section 13 "Images").
//!
//! An SVG is vector data: it is rasterized at the size the renderer asks
//! for, as today's compositor rasterizes it at a size chosen from the
//! layer's display transform (`svgRasterDimensions`), stretched to that
//! size from its intrinsic size as `drawImage` stretches it. Like an SVG
//! drawn through an `<img>`, it never loads anything outside the file:
//! embedded (`data:`) images render, external references do not. Text uses
//! the system fonts. Output is 8-bit premultiplied RGBA in sRGB (E).

use super::{ImageBackend, ImageColor, ImageFormat, Rgba, StillImage, pool_rgba};
use crate::error::{MediaError, Result};
use crate::pool::FramePool;
use pm_protocol::color::{AlphaMode, Transfer};
pub use resvg::{tiny_skia, usvg};
use std::mem::ManuallyDrop;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

/// The largest raster side (today's limit, `svgRasterDimensions`).
pub const MAX_DIMENSION: u32 = 8192;

/// The stack of the threads that read, draw, walk and free a tree. usvg and
/// resvg recurse once per nested element (about 1.5 KiB a level measured
/// reading, less drawing) and usvg reads 1,024 levels in a document, so
/// this holds a document and the [`EMBEDDED_DEPTH`] it may embed one inside
/// the other several times over. A caller's own stack may be far smaller.
const STACK: usize = 64 << 20;

/// More stack for each level the XML parser may nest: it recurses once per
/// element (about 0.7 KiB measured) and has no limit of its own.
const STACK_PER_LEVEL: usize = 4 << 10;

/// The parser levels every reading thread has stack for: an embedded SVG as
/// deep as usvg reads, with entities, is read whatever its parent's depth.
const EMBEDDED_LEVELS: usize = 11 * 1026;

/// How many SVG images may be embedded one inside the other.
const EMBEDDED_DEPTH: usize = 8;

/// Runs `f` on a thread with `stack` bytes of stack and waits for it.
fn on_stack<T: Send>(stack: usize, f: impl FnOnce() -> T + Send) -> Result<T> {
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .name("svg".into())
            .stack_size(stack)
            .spawn_scoped(s, f)?
            .join()
            .map_err(|_| MediaError::Image("SVG: the reader panicked".into()))
    })
}

/// The desktop renderer supplies the same local font selector to both
/// SVG readers. A process that only replays pictures has no selector.
#[cfg(not(target_os = "macos"))]
type DesktopFonts = fn(std::sync::Arc<std::sync::OnceLock<String>>) -> usvg::FontSelectionFn<'static>;
#[cfg(not(target_os = "macos"))]
static DESKTOP_FONTS: std::sync::OnceLock<DesktopFonts> = std::sync::OnceLock::new();

#[cfg(target_os = "linux")]
pub fn set_desktop_fonts(fonts: DesktopFonts) {
    let _ = DESKTOP_FONTS.set(fonts);
}

#[cfg(target_os = "macos")]
fn fonts() -> Arc<usvg::fontdb::Database> {
    static DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    })
    .clone()
}

/// Options for a reading thread with stack for `levels` parser levels.
fn options(levels: usize) -> usvg::Options<'static> {
    let resolve = usvg::ImageHrefResolver::default_data_resolver();
    let embedded = AtomicUsize::new(0);
    usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            // usvg reads an embedded SVG on the stack of the document that
            // embeds it, so one is drawn only when it is at most
            // `EMBEDDED_DEPTH` images deep and nests no deeper than the
            // stack has room for. Data that is not UTF-8 is not parsed.
            resolve_data: Box::new(move |mime, data, options| {
                if matches!(mime, "image/svg+xml" | "text/plain")
                    && let Ok(text) = std::str::from_utf8(&data)
                    && (embedded.load(Ordering::Relaxed) == EMBEDDED_DEPTH
                        || parser_levels(text).is_none_or(|n| n > levels))
                {
                    return None;
                }
                embedded.fetch_add(1, Ordering::Relaxed);
                let image = resolve(mime, data, options);
                embedded.fetch_sub(1, Ordering::Relaxed);
                image
            }),
            // No external files or URLs.
            resolve_string: Box::new(|_, _| None),
        },
        #[cfg(target_os = "macos")]
        fontdb: fonts(),
        ..usvg::Options::default()
    }
}

/// A parsed SVG document.
pub struct SvgDocument {
    /// Dropped on a thread with a deep stack, as it is read and drawn.
    tree: ManuallyDrop<usvg::Tree>,
}

impl Drop for SvgDocument {
    fn drop(&mut self) {
        // SAFETY: the tree is taken once, here, and not used afterwards.
        let tree = unsafe { ManuallyDrop::take(&mut self.tree) };
        // Without the thread the tree drops on this one.
        let _ = on_stack(STACK, move || drop(tree));
    }
}

/// One cubic Bezier vertex extracted from an SVG path, with tangents relative
/// to `(x, y)` in layer pixels centered on the SVG's viewBox.
#[derive(Debug, Clone, PartialEq)]
pub struct SvgVertex {
    pub x: f64,
    pub y: f64,
    pub in_x: f64,
    pub in_y: f64,
    pub out_x: f64,
    pub out_y: f64,
}

/// One editable vector contour extracted from an SVG document.
#[derive(Debug, Clone, PartialEq)]
pub struct SvgPath {
    pub name: String,
    pub vertices: Vec<SvgVertex>,
    pub closed: bool,
    pub fill_enabled: bool,
    pub fill: String,
    /// Percent `0..=100`.
    pub fill_opacity: f64,
    pub stroke: String,
    pub stroke_width: f64,
    /// Percent `0..=100`.
    pub stroke_opacity: f64,
    pub fill_group: Option<String>,
    pub fill_rule: &'static str,
}

/// Editable vector geometry extracted from an SVG for native shape layers.
#[derive(Debug, Clone, PartialEq)]
pub struct SvgVector {
    pub width: f64,
    pub height: f64,
    pub compound: bool,
    pub paths: Vec<SvgPath>,
}

fn hex_color(c: usvg::Color) -> String {
    format!("#{:02x}{:02x}{:02x}", c.red, c.green, c.blue)
}

fn paint_color(paint: &usvg::Paint) -> (String, f64) {
    match paint {
        usvg::Paint::Color(c) => (hex_color(*c), 1.0),
        usvg::Paint::LinearGradient(g) => g
            .stops()
            .first()
            .map(|s| (hex_color(s.color()), f64::from(s.opacity().get())))
            .unwrap_or_else(|| ("#ffffff".into(), 1.0)),
        usvg::Paint::RadialGradient(g) => g
            .stops()
            .first()
            .map(|s| (hex_color(s.color()), f64::from(s.opacity().get())))
            .unwrap_or_else(|| ("#ffffff".into(), 1.0)),
        usvg::Paint::Pattern(_) => ("#808080".into(), 1.0),
    }
}

fn transform_point(t: tiny_skia::Transform, p: tiny_skia::Point, cx: f64, cy: f64) -> (f64, f64) {
    let x = f64::from(t.sx) * f64::from(p.x) + f64::from(t.kx) * f64::from(p.y) + f64::from(t.tx);
    let y = f64::from(t.ky) * f64::from(p.x) + f64::from(t.sy) * f64::from(p.y) + f64::from(t.ty);
    (x - cx, y - cy)
}

/// Convert the path segments to editable cubic contours in the requested coordinate space.
pub fn extract_subpaths(
    data: &tiny_skia::Path,
    t: tiny_skia::Transform,
    cx: f64,
    cy: f64,
) -> Vec<(Vec<SvgVertex>, bool)> {
    let mut subpaths: Vec<(Vec<SvgVertex>, bool)> = Vec::new();
    let mut current: Vec<SvgVertex> = Vec::new();
    let mut closed = false;

    let flush = |current: &mut Vec<SvgVertex>,
                 closed: &mut bool,
                 subpaths: &mut Vec<(Vec<SvgVertex>, bool)>| {
        if current.len() >= 2 {
            if *closed && current.len() > 2 {
                let first = &current[0];
                let last = &current[current.len() - 1];
                if (first.x - last.x).hypot(first.y - last.y) < 1e-4 {
                    let (in_x, in_y) = (last.in_x, last.in_y);
                    current.pop();
                    current[0].in_x = in_x;
                    current[0].in_y = in_y;
                }
            }
            subpaths.push((std::mem::take(current), *closed));
        } else {
            current.clear();
        }
        *closed = false;
    };

    for seg in data.segments() {
        match seg {
            tiny_skia::PathSegment::MoveTo(p) => {
                flush(&mut current, &mut closed, &mut subpaths);
                let (x, y) = transform_point(t, p, cx, cy);
                current.push(SvgVertex {
                    x,
                    y,
                    in_x: 0.0,
                    in_y: 0.0,
                    out_x: 0.0,
                    out_y: 0.0,
                });
            }
            tiny_skia::PathSegment::LineTo(p) => {
                let (x, y) = transform_point(t, p, cx, cy);
                if let Some(last) = current.last()
                    && (x - last.x).hypot(y - last.y) < 1e-5
                {
                    continue;
                }
                current.push(SvgVertex {
                    x,
                    y,
                    in_x: 0.0,
                    in_y: 0.0,
                    out_x: 0.0,
                    out_y: 0.0,
                });
            }
            tiny_skia::PathSegment::QuadTo(c, p) => {
                let (qcx, qcy) = transform_point(t, c, cx, cy);
                let (x, y) = transform_point(t, p, cx, cy);
                let Some(last) = current.last_mut() else {
                    continue;
                };
                let (x0, y0) = (last.x, last.y);
                let c1x = x0 + (2.0 / 3.0) * (qcx - x0);
                let c1y = y0 + (2.0 / 3.0) * (qcy - y0);
                let c2x = x + (2.0 / 3.0) * (qcx - x);
                let c2y = y + (2.0 / 3.0) * (qcy - y);
                last.out_x = c1x - x0;
                last.out_y = c1y - y0;
                current.push(SvgVertex {
                    x,
                    y,
                    in_x: c2x - x,
                    in_y: c2y - y,
                    out_x: 0.0,
                    out_y: 0.0,
                });
            }
            tiny_skia::PathSegment::CubicTo(c1, c2, p) => {
                let (c1x, c1y) = transform_point(t, c1, cx, cy);
                let (c2x, c2y) = transform_point(t, c2, cx, cy);
                let (x, y) = transform_point(t, p, cx, cy);
                let Some(last) = current.last_mut() else {
                    continue;
                };
                last.out_x = c1x - last.x;
                last.out_y = c1y - last.y;
                current.push(SvgVertex {
                    x,
                    y,
                    in_x: c2x - x,
                    in_y: c2y - y,
                    out_x: 0.0,
                    out_y: 0.0,
                });
            }
            tiny_skia::PathSegment::Close => {
                closed = true;
                flush(&mut current, &mut closed, &mut subpaths);
            }
        }
    }
    flush(&mut current, &mut closed, &mut subpaths);
    subpaths
}

fn collect_group(
    group: &usvg::Group,
    parent_opacity: f64,
    cx: f64,
    cy: f64,
    next_group: &mut usize,
    compound: &mut bool,
    out: &mut Vec<SvgPath>,
) {
    let opacity = (parent_opacity * f64::from(group.opacity().get())).clamp(0.0, 1.0);
    if opacity <= 0.0 {
        return;
    }
    for node in group.children() {
        match node {
            usvg::Node::Group(g) => {
                collect_group(g, opacity, cx, cy, next_group, compound, out);
            }
            usvg::Node::Text(t) => {
                collect_group(t.flattened(), opacity, cx, cy, next_group, compound, out);
            }
            usvg::Node::Path(p) => {
                if !p.is_visible() {
                    continue;
                }
                let (fill_enabled, fill, fill_opacity, fill_rule) = match p.fill() {
                    Some(fill) => {
                        let (color, paint_a) = paint_color(fill.paint());
                        let alpha = (f64::from(fill.opacity().get()) * paint_a * opacity * 100.0)
                            .clamp(0.0, 100.0);
                        let rule = match fill.rule() {
                            usvg::FillRule::EvenOdd => "evenodd",
                            usvg::FillRule::NonZero => "nonzero",
                        };
                        (alpha > 0.0, color, alpha, rule)
                    }
                    None => (false, "#ffffff".into(), 100.0, "nonzero"),
                };
                let t = p.abs_transform();
                let sx = f64::from(t.sx).hypot(f64::from(t.ky));
                let sy = f64::from(t.kx).hypot(f64::from(t.sy));
                let scale = ((sx + sy) * 0.5).max(1e-6);
                let (stroke, stroke_width, stroke_opacity) = match p.stroke() {
                    Some(stroke) => {
                        let (color, paint_a) = paint_color(stroke.paint());
                        let alpha =
                            (f64::from(stroke.opacity().get()) * paint_a * opacity * 100.0)
                                .clamp(0.0, 100.0);
                        let width = if alpha > 0.0 {
                            f64::from(stroke.width().get()) * scale
                        } else {
                            0.0
                        };
                        (color, width, alpha)
                    }
                    None => ("#ffffff".into(), 0.0, 100.0),
                };
                if !fill_enabled && stroke_width <= 0.0 {
                    continue;
                }
                let subpaths = extract_subpaths(p.data(), t, cx, cy);
                if subpaths.is_empty() {
                    continue;
                }
                let is_compound = subpaths.len() > 1;
                let fill_group = if is_compound {
                    *compound = true;
                    let id = *next_group;
                    *next_group += 1;
                    Some(id.to_string())
                } else {
                    None
                };
                let base_name = if p.id().is_empty() {
                    None
                } else {
                    Some(p.id().to_owned())
                };
                for (idx, (vertices, closed)) in subpaths.into_iter().enumerate() {
                    let name = match &base_name {
                        Some(base) if is_compound => format!("{base} {}", idx + 1),
                        Some(base) => base.clone(),
                        None => format!("Path {}", out.len() + 1),
                    };
                    out.push(SvgPath {
                        name,
                        vertices,
                        closed,
                        fill_enabled,
                        fill: fill.clone(),
                        fill_opacity,
                        stroke: stroke.clone(),
                        stroke_width,
                        stroke_opacity,
                        fill_group: fill_group.clone(),
                        fill_rule,
                    });
                }
            }
            usvg::Node::Image(_) => {}
        }
    }
}

impl SvgDocument {
    pub fn open(path: &Path) -> Result<SvgDocument> {
        let data = std::fs::read(path)?;
        Self::from_data(&data)
    }

    pub fn from_data(data: &[u8]) -> Result<SvgDocument> {
        Self::from_data_with_stylesheet(data, None)
    }

    /// Resolve an additional stylesheet through the same restricted SVG parser.
    pub fn from_data_with_stylesheet(data: &[u8], stylesheet: Option<String>) -> Result<Self> {
        let error = |e: usvg::Error| MediaError::Image(format!("SVG: {e}"));
        // Only gzipped data is not text here, and this usvg does not inflate.
        let source = utf8_source(data);
        let text =
            std::str::from_utf8(&source).map_err(|_| error(usvg::Error::SvgzFeatureNotEnabled))?;
        // Chromium shows a deeper document as a broken image.
        let levels = parser_levels(text)
            .ok_or_else(|| {
                MediaError::Image(format!(
                    "SVG: elements nest deeper than {MAX_ELEMENT_DEPTH}"
                ))
            })?
            .max(EMBEDDED_LEVELS);
        #[cfg(not(target_os = "macos"))]
        let failed = Arc::new(OnceLock::new());
        #[cfg(not(target_os = "macos"))]
        let selector = DESKTOP_FONTS.get().map(|select| select(failed.clone()));
        let tree = on_stack(STACK + levels * STACK_PER_LEVEL, || {
            let mut options = options(levels);
            options.style_sheet = stylesheet;
            #[cfg(not(target_os = "macos"))]
            if let Some(select) = selector {
                options.font_family = "Inter".into();
                options.font_resolver.select_font = select;
            } else {
                let failed = failed.clone();
                options.font_resolver.select_font = Box::new(move |_, _| {
                    let _ = failed.set("convert SVG text to outlines before rendering without fonts".into());
                    None
                });
            }
            let tree = usvg::Tree::from_str(text, &options).map_err(error)?;
            #[cfg(not(target_os = "macos"))]
            if let Some(why) = failed.get() {
                return Err(MediaError::Image(format!("SVG: {why}")));
            }
            Ok::<_, MediaError>(tree)
        })??;
        Ok(SvgDocument {
            tree: ManuallyDrop::new(tree),
        })
    }

    /// The resolved tree for clients that need hierarchy and authored paint.
    pub fn tree(&self) -> &usvg::Tree {
        &self.tree
    }

    /// The intrinsic size in CSS pixels (width and height, or the viewBox).
    pub fn size(&self) -> (f64, f64) {
        let s = self.tree.size();
        (f64::from(s.width()), f64::from(s.height()))
    }

    /// Extracts editable cubic Bezier vector contours centered around `(0, 0)`
    /// for creating native shape layers.
    pub fn extract_vector(&self) -> SvgVector {
        let (width, height) = self.size();
        let (cx, cy) = (width / 2.0, height / 2.0);
        let collect = || {
            let mut paths = Vec::new();
            let mut next_group = 0usize;
            let mut compound = false;
            collect_group(
                self.tree.root(),
                1.0,
                cx,
                cy,
                &mut next_group,
                &mut compound,
                &mut paths,
            );
            (compound, paths)
        };
        // Without the thread the groups are walked on this one.
        let (compound, paths) = on_stack(STACK, collect).unwrap_or_else(|_| collect());
        SvgVector {
            width,
            height,
            compound,
            paths,
        }
    }

    /// Rasterizes the whole document stretched to `width` × `height`.
    pub fn render(&self, width: u32, height: u32, pool: &FramePool) -> Result<StillImage> {
        if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
            return Err(MediaError::invalid(format!(
                "SVG raster of {width}×{height} is outside 1..{MAX_DIMENSION}"
            )));
        }
        let mut pixmap = tiny_skia::Pixmap::new(width, height)
            .ok_or(MediaError::OutOfMemory((width * height * 4) as usize))?;
        let (sw, sh) = self.size();
        let transform = tiny_skia::Transform::from_scale(
            (f64::from(width) / sw) as f32,
            (f64::from(height) / sh) as f32,
        );
        on_stack(STACK, || {
            resvg::render(&self.tree, transform, &mut pixmap.as_mut())
        })?;
        let frame = pool_rgba(
            pool,
            width as usize,
            height as usize,
            Rgba::U8(pixmap.data()),
            true,
            8,
            "resvg rgba8 premultiplied".into(),
        )?;
        Ok(StillImage {
            frame,
            format: ImageFormat::Svg,
            backend: ImageBackend::Resvg,
            bit_depth: 8,
            float: false,
            color: ImageColor::plain(Transfer::DisplayE, AlphaMode::Premultiplied),
            orientation: 1,
            oriented: true,
        })
    }
}

/// The character encoding Chromium's XML parser reads an SVG image in
/// (Blink `TextResourceDecoder` for XML with no transport charset, as a
/// `blob:` or `file:` image has): a byte order mark; else UTF-16 recognized
/// from `<?` in 16-bit units; else the XML declaration's `encoding` label
/// (a UTF-16 label on 8-bit bytes means UTF-8, an unknown label is ignored);
/// else UTF-8.
pub fn source_encoding(data: &[u8]) -> &'static encoding_rs::Encoding {
    use encoding_rs::{UTF_8, UTF_16BE, UTF_16LE};
    if let Some((encoding, _)) = encoding_rs::Encoding::for_bom(data) {
        return encoding;
    }
    if data.starts_with(b"<\0?\0") {
        return UTF_16LE;
    }
    if data.starts_with(b"\0<\0?") {
        return UTF_16BE;
    }
    declared_encoding(data)
        .map(|e| {
            if e == UTF_16LE || e == UTF_16BE {
                UTF_8
            } else {
                e
            }
        })
        .unwrap_or(UTF_8)
}

/// The encoding an XML declaration at the start of `data` names.
fn declared_encoding(data: &[u8]) -> Option<&'static encoding_rs::Encoding> {
    let head = &data[..data.len().min(1024)];
    if !head.starts_with(b"<?xml") {
        return None;
    }
    let end = head.windows(2).position(|w| w == b"?>")?;
    let decl = &head[5..end];
    let at = decl.windows(8).position(|w| w == b"encoding")?;
    let rest = &decl[at + 8..];
    let rest = &rest[rest.iter().position(|b| !b.is_ascii_whitespace())?..];
    let rest = rest.strip_prefix(b"=")?;
    let rest = &rest[rest.iter().position(|b| !b.is_ascii_whitespace())?..];
    let quote = *rest.first().filter(|q| matches!(q, b'"' | b'\''))?;
    let len = rest[1..].iter().position(|&b| b == quote)?;
    encoding_rs::Encoding::for_label(&rest[1..1 + len])
}

/// `data` as UTF-8 for usvg: decoded from [`source_encoding`] with
/// malformed sequences replaced (U+FFFD), as Chromium decodes before
/// parsing, and the byte order mark removed. Gzipped data is returned as is
/// (usvg inflates SVGZ itself).
pub fn utf8_source(data: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    use std::borrow::Cow;
    if data.starts_with(&[0x1f, 0x8b]) {
        return Cow::Borrowed(data);
    }
    match source_encoding(data).decode_with_bom_removal(data).0 {
        Cow::Borrowed(s) => Cow::Borrowed(s.as_bytes()),
        Cow::Owned(s) => Cow::Owned(s.into_bytes()),
    }
}

/// Whether a file's first bytes look like SVG (or gzipped SVGZ), in any
/// encoding [`source_encoding`] reads.
pub fn sniff(head: &[u8]) -> bool {
    if head.starts_with(&[0x1f, 0x8b]) {
        return false;
    }
    // A head may end inside a character; the lossy decode only affects
    // the last one.
    let text = source_encoding(head)
        .decode_without_bom_handling(
            head.strip_prefix(&[0xEF, 0xBB, 0xBF][..])
                .or_else(|| head.strip_prefix(&[0xFF, 0xFE][..]))
                .or_else(|| head.strip_prefix(&[0xFE, 0xFF][..]))
                .unwrap_or(head),
        )
        .0;
    let t = text.trim_start_matches('\u{feff}').trim_start();
    let lower = t.to_ascii_lowercase();
    lower.starts_with("<svg")
        || ((lower.starts_with("<?xml")
            || lower.starts_with("<!--")
            || lower.starts_with("<!doctype"))
            && lower.contains("<svg"))
}

use super::svg_broken::parser_levels;
pub use super::svg_broken::{MAX_ELEMENT_DEPTH, broken_image, broken_image_file};

/// Rasterizes an SVG file at its intrinsic size (rounded up), the still
/// [`super::read`] returns; renderers ask [`SvgDocument::render`] for the
/// size they draw at.
pub fn read(path: &Path, pool: &FramePool) -> Result<StillImage> {
    let doc = SvgDocument::open(path)?;
    let (w, h) = doc.size();
    doc.render(
        (w.ceil() as u32).clamp(1, MAX_DIMENSION),
        (h.ceil() as u32).clamp(1, MAX_DIMENSION),
        pool,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQUARES: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20" viewBox="0 0 4 2">
  <rect x="0" y="0" width="2" height="2" fill="#ff0000"/>
  <rect x="2" y="0" width="2" height="2" fill="#0000ff" fill-opacity="0.5"/>
  <image href="/etc/hosts" width="4" height="2"/>
</svg>"##;

    fn px(s: &StillImage, x: usize, y: usize) -> [u8; 4] {
        s.frame
            .with_planes(|p| unsafe {
                let row = p[0].ptr.add(y * p[0].stride);
                [0, 1, 2, 3].map(|c| *row.add(x * 4 + c))
            })
            .unwrap()
    }

    #[test]
    fn renders_stretched_premultiplied_without_external_files() {
        let doc = SvgDocument::from_data(SQUARES.as_bytes()).unwrap();
        assert_eq!(doc.size(), (40.0, 20.0));
        let pool = FramePool::new(0);
        let s = doc.render(80, 10, &pool).unwrap();
        assert_eq!((s.frame.format.width, s.frame.format.height), (80, 10));
        assert!(s.frame.format.rgba_premultiplied);
        assert_eq!(px(&s, 10, 5), [255, 0, 0, 255]);
        // Half-transparent blue, premultiplied.
        let b = px(&s, 70, 5);
        assert_eq!((b[0], b[1]), (0, 0));
        assert!(
            (127..=128).contains(&b[2]) && (127..=128).contains(&b[3]),
            "{b:?}"
        );
        assert!(doc.render(0, 10, &pool).is_err());
    }

    /// `content` inside `depth` nested groups.
    fn nested(depth: usize, content: &str) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8">{}{content}{}</svg>"#,
            "<g>".repeat(depth),
            "</g>".repeat(depth)
        )
    }

    const RECT: &str = r#"<rect width="8" height="8" fill="red"/>"#;
    const RED: [u8; 4] = [255, 0, 0, 255];

    /// An element that draws `svg` as an embedded image.
    fn image(svg: &str) -> String {
        let href = svg
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('"', "&quot;");
        format!(r#"<image width="8" height="8" href="data:image/svg+xml;utf8,{href}"/>"#)
    }

    /// What `svg` draws at its top left corner.
    fn drawn(svg: &str) -> [u8; 4] {
        let doc = SvgDocument::from_data(svg.as_bytes()).unwrap();
        px(&doc.render(8, 8, &FramePool::new(0)).unwrap(), 1, 1)
    }

    /// Nesting costs the caller no stack: documents as deep as usvg reads
    /// are read, drawn, walked and freed from a thread with a small stack,
    /// embedded one inside the other too, and a deeper one is an error or
    /// an image left out.
    #[test]
    fn deep_documents_are_safe_on_a_small_caller_stack() {
        std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(|| {
                let doc = SvgDocument::from_data(nested(1000, RECT).as_bytes()).unwrap();
                let s = doc.render(8, 8, &FramePool::new(0)).unwrap();
                assert_eq!(px(&s, 1, 1), RED);
                assert_eq!(doc.extract_vector().paths.len(), 1);
                drop(doc);

                // Deeper than usvg reads, and deeper than is parsed at all.
                assert!(
                    SvgDocument::from_data(nested(MAX_ELEMENT_DEPTH - 2, RECT).as_bytes()).is_err()
                );
                for depth in [MAX_ELEMENT_DEPTH - 1, 200_000] {
                    let e = SvgDocument::from_data(nested(depth, RECT).as_bytes()).err();
                    assert!(
                        matches!(&e, Some(MediaError::Image(m)) if m.contains("nest deeper")),
                        "{depth}: {e:?}"
                    );
                }

                // An entity's elements nest inside the elements around it.
                let entity = nested(1000, &format!("&e;{RECT}"))
                    .replace("<svg", r#"<!DOCTYPE svg [<!ENTITY e "<g><g/></g>">]><svg"#);
                assert_eq!(drawn(&entity), RED);

                // An embedded SVG is read inside the one that embeds it.
                let embedded = |levels| {
                    (0..levels).fold(nested(1000, RECT), |svg, _| nested(1000, &image(&svg)))
                };
                assert_eq!(drawn(&embedded(EMBEDDED_DEPTH)), RED);
                assert_eq!(drawn(&embedded(EMBEDDED_DEPTH + 1)), [0; 4]);
                assert_eq!(drawn(&nested(1, &image(&nested(200_000, RECT)))), [0; 4]);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn sniffs_svg() {
        assert!(sniff(b"<svg xmlns='http://www.w3.org/2000/svg'/>"));
        assert!(sniff(b"<?xml version=\"1.0\"?>\n<svg>"));
        assert!(sniff("\u{feff}  <svg>".as_bytes()));
        assert!(!sniff(b"\x89PNG"));
        let utf16: Vec<u8> = "<?xml version=\"1.0\"?><svg/>"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        assert!(sniff(&utf16));
        assert!(sniff(
            b"<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\"><svg/>"
        ));
        assert!(sniff(b"<!-- comment --><SVG width='10' height='10'/>"));
    }

    /// Valid SVGs in the encodings Chromium honors parse; their text keeps
    /// its characters.
    #[test]
    fn reads_declared_and_marked_encodings() {
        use encoding_rs::{UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252};
        let body = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"2\"><title>Café</title><rect width=\"4\" height=\"2\" fill=\"red\"/></svg>";
        let latin1 = |decl: &str| {
            let mut v = decl.as_bytes().to_vec();
            v.extend(body.chars().map(|c| c as u32 as u8));
            v
        };
        let l1 = latin1("<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n");
        assert_eq!(source_encoding(&l1), WINDOWS_1252);
        assert!(std::str::from_utf8(&l1).is_err());
        assert!(
            String::from_utf8(utf8_source(&l1).into_owned())
                .unwrap()
                .contains("Café")
        );
        assert_eq!(SvgDocument::from_data(&l1).unwrap().size(), (4.0, 2.0));
        let single = latin1("<?xml version='1.0' encoding = 'windows-1252' ?>");
        assert_eq!(source_encoding(&single), WINDOWS_1252);

        let decl = "<?xml version=\"1.0\" encoding=\"UTF-16\"?>";
        let text = format!("{decl}{body}");
        let le: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        let mut be_bom = vec![0xFE, 0xFF];
        be_bom.extend_from_slice(&be);
        assert_eq!(source_encoding(&le), UTF_16LE);
        assert_eq!(source_encoding(&be), UTF_16BE);
        assert_eq!(source_encoding(&be_bom), UTF_16BE);
        for data in [&le, &be, &be_bom] {
            assert_eq!(SvgDocument::from_data(data).unwrap().size(), (4.0, 2.0));
        }
        // A UTF-16 label on 8-bit bytes, an unknown label, and no
        // declaration all read as UTF-8; malformed UTF-8 is replaced.
        assert_eq!(source_encoding(format!("{decl}{body}").as_bytes()), UTF_8);
        assert_eq!(
            source_encoding(b"<?xml version=\"1.0\" encoding=\"x-nope\"?><svg/>"),
            UTF_8
        );
        let mut bad = body.as_bytes().to_vec();
        let at = body.find("Caf").unwrap() + 3;
        bad.splice(at..at + 2, [0xFF]);
        assert_eq!(SvgDocument::from_data(&bad).unwrap().size(), (4.0, 2.0));
        // Valid UTF-8 is not copied.
        assert!(matches!(
            utf8_source(body.as_bytes()),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    #[test]
    fn extracts_vector_paths_curves_and_compound_holes() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="80" viewBox="0 0 100 80">
          <g opacity="0.5" transform="translate(10, 0)">
            <rect id="box" x="0" y="10" width="20" height="20" fill="#ff0000" stroke="#00ff00" stroke-width="2"/>
          </g>
          <path id="curve" d="M 0 0 Q 20 0 20 20" fill="none" stroke="#0000ff" stroke-width="3"/>
          <path id="donut" fill="#112233" fill-rule="evenodd" d="M 10 10 H 90 V 70 H 10 Z M 30 20 H 70 V 60 H 30 Z"/>
        </svg>"##;
        let doc = SvgDocument::from_data(svg.as_bytes()).unwrap();
        let vec = doc.extract_vector();
        assert_eq!((vec.width, vec.height), (100.0, 80.0));
        assert!(vec.compound);
        assert_eq!(vec.paths.len(), 4);

        let rect = &vec.paths[0];
        assert_eq!(rect.name, "box");
        assert!(rect.closed);
        assert!(rect.fill_enabled);
        assert_eq!(rect.fill, "#ff0000");
        assert!((rect.fill_opacity - 50.0).abs() < 1e-3);
        assert_eq!(rect.stroke, "#00ff00");
        assert!((rect.stroke_width - 2.0).abs() < 1e-3);
        assert_eq!(rect.vertices.len(), 4);
        // x=0 + translate(10) - cx(50) = -40, y=10 - cy(40) = -30
        assert!((rect.vertices[0].x - (-40.0)).abs() < 1e-3);
        assert!((rect.vertices[0].y - (-30.0)).abs() < 1e-3);

        let curve = &vec.paths[1];
        assert!(!curve.closed);
        assert!(!curve.fill_enabled);
        assert_eq!(curve.stroke, "#0000ff");
        assert_eq!(curve.vertices.len(), 2);
        assert!(curve.vertices[0].out_x.abs() > 1.0);
        assert!(curve.vertices[1].in_y.abs() > 1.0);

        let outer = &vec.paths[2];
        let inner = &vec.paths[3];
        assert!(outer.fill_group.is_some());
        assert_eq!(outer.fill_group, inner.fill_group);
        assert_eq!(outer.fill_rule, "evenodd");
        assert_eq!(inner.fill_rule, "evenodd");
        assert_eq!(outer.fill, "#112233");
    }
}
