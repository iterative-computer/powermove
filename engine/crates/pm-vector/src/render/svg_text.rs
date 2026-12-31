//! SVG text as shapes, for a machine without fonts
//! (`docs/engine/text-lines.md`). A Mac lays the text out; what is sent has
//! none left. The result is drawn against the original before it is given
//! out, so it is either the same picture or an error.

use std::fmt::Write;

use kurbo::Affine;

use super::*;

impl SvgDocument {
    /// `data` with every `<text>` replaced by the shapes this Mac draws for
    /// it, or `None` when it has no text.
    pub fn text_as_shapes(data: &[u8]) -> Result<Option<Vec<u8>>, SvgError> {
        let original = Self::parse(data)?;
        let source = std::str::from_utf8(data).map_err(|_| SvgError("not UTF-8".into()))?;
        let Some(shaped) = with_stack(original.depth, || shapes(source))? else {
            return Ok(None);
        };
        let shaped = shaped.into_bytes();
        if !original.draws_like(&Self::parse(&shaped)?) {
            return Err(SvgError(
                "its text cannot be turned into shapes that draw the same".into(),
            ));
        }
        Ok(Some(shaped))
    }

    /// Whether the whole of `other` draws the same, at two placements: one
    /// that moves no point and one that shows where every transform sits.
    /// Where only pixels can tell, a picture past `MAX_TILES` counts as
    /// different.
    fn draws_like(&self, other: &Self) -> bool {
        const TILE: u32 = 2048;
        const MAX_TILES: f64 = 64.0;
        let (w, h) = self.size();
        let turned = Affine::translate((3.1, 7.3)) * Affine::rotate(0.7) * Affine::scale(1.37);
        (w, h) == other.size()
            && [Affine::IDENTITY, turned].into_iter().all(|m| {
                match (self.float_scene(m, &[]), other.float_scene(m, &[])) {
                    (Some(a), Some(b)) => format!("{a:?}") == format!("{b:?}"),
                    (None, None) => {
                        let all = m.transform_rect_bbox(kurbo::Rect::new(0.0, 0.0, w, h));
                        let tile = f64::from(TILE);
                        let (x0, y0) = ((all.x0 / tile).floor(), (all.y0 / tile).floor());
                        let (x1, y1) = ((all.x1 / tile).ceil(), (all.y1 / tile).ceil());
                        (x1 - x0) * (y1 - y0) <= MAX_TILES
                            && (y0 as i32..y1 as i32).all(|y| {
                                (x0 as i32..x1 as i32).all(|x| {
                                    let side = TILE as i32;
                                    let rect = PixelRect::new(x * side, y * side, TILE, TILE);
                                    self.raster_device(m, rect, None).rgba
                                        == other.raster_device(m, rect, None).rgba
                                })
                            })
                    }
                    _ => false,
                }
            })
    }
}

fn is_text(node: &usvg::roxmltree::Node<'_, '_>) -> bool {
    node.is_element() && node.tag_name().name() == "text"
}

fn shapes(source: &str) -> Result<Option<String>, SvgError> {
    let xml = |e: usvg::roxmltree::Error| SvgError(e.to_string());
    let source = super::super::svg_xml::libxml2_text(source).map_err(xml)?;
    let doc = super::super::svg_xml::parse(&source).map_err(xml)?;
    let texts: Vec<_> = doc
        .descendants()
        .filter(|node| is_text(node) && !node.ancestors().skip(1).any(|n| is_text(&n)))
        .collect();
    if texts.is_empty() {
        return Ok(None);
    }
    // Names every text, to find what usvg laid it out as.
    let mut named = String::with_capacity(source.len());
    let mut ids = Vec::new();
    let mut end = 0;
    for (n, text) in texts.iter().enumerate() {
        let name = text.range().start + 1 + tag(&source, text).len();
        named.push_str(&source[end..name]);
        end = name;
        ids.push(match text.attribute("id") {
            Some(id) => id.to_owned(),
            None => {
                let id = format!("pm-laid-out-text-{n}");
                write!(named, " id=\"{id}\"").expect("a string");
                id
            }
        });
    }
    named.push_str(&source[end..]);
    let laid_out = SvgDocument::parse(named.as_bytes())?;

    let mut out = String::with_capacity(source.len());
    let mut end = 0;
    for (text, id) in texts.iter().zip(&ids) {
        out.push_str(&source[end..text.range().start]);
        end = text.range().end;
        // The element's own transform, opacity, clip and filter stay on the
        // group that takes its place.
        let prefix = tag(&source, text).strip_suffix("text").unwrap_or_default();
        write!(out, "<{prefix}g").expect("a string");
        for attribute in text.attributes() {
            write!(out, " {}", &source[attribute.range()]).expect("a string");
        }
        out.push('>');
        if let Some(text) = find(laid_out.tree.root(), id) {
            paths(text.flattened(), prefix, &mut out)?;
        }
        write!(out, "</{prefix}g>").expect("a string");
    }
    out.push_str(&source[end..]);
    // The declaration can name the encoding the file had. This is UTF-8.
    if out.starts_with("<?xml")
        && let Some(end) = out.find("?>")
    {
        out.drain(..end + 2);
    }
    Ok(Some(out))
}

/// The element's name as written, with its prefix.
fn tag<'a>(source: &'a str, node: &usvg::roxmltree::Node<'_, '_>) -> &'a str {
    let start = &source[node.range().start + 1..];
    let end = start.find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/');
    &start[..end.unwrap_or(start.len())]
}

fn find<'a>(group: &'a usvg::Group, id: &str) -> Option<&'a usvg::Text> {
    group.children().iter().find_map(|node| match node {
        usvg::Node::Text(text) if text.id() == id => Some(&**text),
        usvg::Node::Group(group) => find(group, id),
        _ => None,
    })
}

/// Each path with everything it is painted with, in a `style` of its own:
/// nothing is inherited.
fn paths(group: &usvg::Group, prefix: &str, out: &mut String) -> Result<(), SvgError> {
    let unsent = |what: &str| SvgError(format!("its text has {what}, which has no shapes to send"));
    for node in group.children() {
        let path = match node {
            usvg::Node::Path(path) => path,
            usvg::Node::Group(_) | usvg::Node::Image(_) => {
                return Err(unsent("emoji or color glyphs"));
            }
            usvg::Node::Text(_) => return Err(unsent("text inside it")),
        };
        let solid = |paint: &usvg::Paint| match paint {
            usvg::Paint::Color(c) => Ok(format!("#{:02x}{:02x}{:02x}", c.red, c.green, c.blue)),
            _ => Err(unsent("a gradient or a pattern")),
        };
        write!(out, "<{prefix}path style=\"").expect("a string");
        match path.fill() {
            None => out.push_str("fill:none"),
            Some(fill) => {
                let rule = match fill.rule() {
                    usvg::FillRule::NonZero => "nonzero",
                    usvg::FillRule::EvenOdd => "evenodd",
                };
                let (paint, opacity) = (solid(fill.paint())?, fill.opacity().get());
                write!(out, "fill:{paint};fill-opacity:{opacity};fill-rule:{rule}")
                    .expect("a string");
            }
        }
        match path.stroke() {
            None => out.push_str(";stroke:none"),
            Some(stroke) => {
                let join = match stroke.linejoin() {
                    usvg::LineJoin::Miter => "miter",
                    usvg::LineJoin::MiterClip => "miter-clip",
                    usvg::LineJoin::Round => "round",
                    usvg::LineJoin::Bevel => "bevel",
                };
                let cap = match stroke.linecap() {
                    usvg::LineCap::Butt => "butt",
                    usvg::LineCap::Round => "round",
                    usvg::LineCap::Square => "square",
                };
                let dashes = stroke.dasharray().map_or("none".to_owned(), |dashes| {
                    let dashes: Vec<_> = dashes.iter().map(f32::to_string).collect();
                    dashes.join(",")
                });
                write!(
                    out,
                    ";stroke:{};stroke-opacity:{};stroke-width:{};stroke-miterlimit:{}\
                     ;stroke-linejoin:{join};stroke-linecap:{cap}\
                     ;stroke-dasharray:{dashes};stroke-dashoffset:{}",
                    solid(stroke.paint())?,
                    stroke.opacity().get(),
                    stroke.width().get(),
                    stroke.miterlimit().get(),
                    stroke.dashoffset(),
                )
                .expect("a string");
            }
        }
        out.push_str(match path.paint_order() {
            usvg::PaintOrder::FillAndStroke => ";paint-order:normal",
            usvg::PaintOrder::StrokeAndFill => ";paint-order:stroke",
        });
        out.push_str(match path.rendering_mode() {
            usvg::ShapeRendering::OptimizeSpeed => ";shape-rendering:optimizeSpeed",
            usvg::ShapeRendering::CrispEdges => ";shape-rendering:crispEdges",
            usvg::ShapeRendering::GeometricPrecision => ";shape-rendering:geometricPrecision",
        });
        out.push_str(match path.is_visible() {
            true => ";visibility:visible\" d=\"",
            false => ";visibility:hidden\" d=\"",
        });
        // Rust writes the shortest decimal that reads back as the same `f32`.
        for segment in path.data().segments() {
            use tiny_skia::PathSegment;
            let (letter, points) = match segment {
                PathSegment::MoveTo(p) => ('M', vec![p]),
                PathSegment::LineTo(p) => ('L', vec![p]),
                PathSegment::QuadTo(a, p) => ('Q', vec![a, p]),
                PathSegment::CubicTo(a, b, p) => ('C', vec![a, b, p]),
                PathSegment::Close => ('Z', vec![]),
            };
            out.push(letter);
            for p in points {
                write!(out, "{} {} ", p.x, p.y).expect("a string");
            }
        }
        out.push_str("\"/>");
    }
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    fn svg(body: &str) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 200" width="400" height="200">{body}</svg>"#
        )
    }

    #[test]
    fn text_becomes_shapes_that_draw_the_same() {
        for body in [
            r#"<text x="10" y="60" font-family="Helvetica" font-size="40">Plain</text>"#,
            r##"<rect width="50" height="50"/><text id="a" transform="rotate(12 90 90)" opacity=".5"
                x="20.3" y="80" font-size="33" fill="#c05" stroke="#0a4" stroke-width="1.3"
                stroke-dasharray="3 1.7">Turned <tspan fill="gold" dy="9">twice</tspan></text><circle r="9"/>"##,
            r#"<style>.t{font:700 30px Georgia;fill:teal;letter-spacing:2px}</style>
                <g transform="scale(1.1)"><text class="t" x="50%" y="50%" text-anchor="middle">Sty&amp;led</text></g>"#,
            r#"<filter id="f" filterUnits="userSpaceOnUse" x="0" y="0" width="400" height="200"><feGaussianBlur stdDeviation="2"/></filter>
                <text filter="url(#f)" y="70" font-size="50">Blurred</text><text y="150">你好 مرحبا</text>"#,
            r#"<text y="70" display="none">Hidden</text><rect width="9" height="9"/>"#,
        ] {
            let source = svg(body);
            let shaped = SvgDocument::text_as_shapes(source.as_bytes())
                .unwrap_or_else(|e| panic!("{e}: {body}"))
                .expect("it has text");
            let shaped = String::from_utf8(shaped).unwrap();
            assert!(!shaped.contains("<text"), "{shaped}");
        }
        let declared = r#"<?xml version="1.0" encoding="latin1"?>"#.to_owned();
        let declared = declared + &svg(r#"<text y="50">é</text>"#);
        let shaped = SvgDocument::text_as_shapes(declared.as_bytes())
            .unwrap()
            .unwrap();
        assert!(shaped.starts_with(b"<svg"));
    }

    #[test]
    fn an_svg_without_text_is_sent_as_it_is() {
        let source = svg(r#"<rect width="9" height="9"/>"#);
        assert_eq!(SvgDocument::text_as_shapes(source.as_bytes()), Ok(None));
    }

    #[test]
    fn text_that_would_draw_otherwise_is_an_error() {
        for (body, why) in [
            (r#"<text y="70">🎉</text>"#, "emoji"),
            (
                r#"<linearGradient id="g"><stop/></linearGradient><linearGradient id="h"><stop/><stop offset="1" stop-color="red"/></linearGradient><text y="70" fill="url(#h)">Shade</text>"#,
                "gradient",
            ),
            // The filter's region is a share of the text's box, which is not
            // the box of its shapes.
            (
                r#"<filter id="f"><feGaussianBlur stdDeviation="2"/></filter><text filter="url(#f)" y="70">Blurred</text>"#,
                "draw the same",
            ),
            (
                r#"<style>text{opacity:.4}</style><text y="70">Selected by its name</text>"#,
                "draw the same",
            ),
            (
                r#"<clipPath id="c"><text y="70" font-size="60">Clip</text></clipPath><rect width="200" height="99" clip-path="url(#c)"/>"#,
                "draw the same",
            ),
        ] {
            let error = SvgDocument::text_as_shapes(svg(body).as_bytes()).unwrap_err();
            assert!(error.0.contains(why), "{error}: {body}");
        }
        // Drawn as pixels, and the text is far from the corner.
        let far = r#"<svg xmlns="http://www.w3.org/2000/svg" width="4096" height="4096">
            <style>text{opacity:.4}</style><rect width="9" height="9" shape-rendering="crispEdges"/>
            <text x="3500" y="3500" font-size="60">Far</text></svg>"#;
        let error = SvgDocument::text_as_shapes(far.as_bytes()).unwrap_err();
        assert!(error.0.contains("draw the same"), "{error}");
    }
}
