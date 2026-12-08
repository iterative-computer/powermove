//! `<canvas ops={…}>`: an extension draws whatever it wants (a timeline of
//! its own, a browser of filmstrips, a scope) as a flat list of operations
//! in the canvas's own points, painted natively in order. Pointer events on
//! the canvas carry where in it they land (`value: { x, y, width, height }`),
//! so the extension hit-tests its own drawing.
//!
//! Operations (`t` names each; colours are `#rgb`, `#rrggbb`, `#rrggbbaa`, a number
//! or a token name such as `colors.accent`; `opacity` multiplies any):
//! - `rect` x y w h, fill, stroke, lineWidth, radius
//! - `line` x1 y1 x2 y2, color, width
//! - `path` points [[x, y], …], fill, stroke, width, closed
//! - `text` x y, text, color, size, weight, w (a width to align and truncate
//!   in), align (`left` `center` `right`), mono
//! - `image` x y w h, asset (a media id: its poster, or with `time` the
//!   frame that many seconds into it, for skimming) or resource (a host
//!   picture: a poster `thumb/…`, or one of its filmstrip frames
//!   `thumb/…/f0`–`f7`), radius, fit (`cover`, `contain`)
//! - `strip` x y w h, asset (a media id) or resource (a poster key), from, to
//!   (0–1 across the media's eight filmstrip frames): frames tiled across,
//!   as a timeline draws a clip
//! - `group` x y w h, clip (true cuts its contents at its bounds), ops
use gpui::{prelude::*, *};
use serde_json::Value;
use std::sync::Arc;

/// At most this many operations in one canvas, groups included.
pub const MOST: usize = 50_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Rect { b: [f32; 4], fill: Option<Rgba>, stroke: Option<Rgba>, line: f32, radius: f32 },
    Line { a: [f32; 2], z: [f32; 2], color: Rgba, width: f32 },
    Path { points: Vec<[f32; 2]>, fill: Option<Rgba>, stroke: Option<Rgba>, width: f32, closed: bool },
    Text { at: [f32; 2], w: Option<f32>, text: SharedString, color: Rgba, size: f32, weight: f32, align: Align, mono: bool },
    Image { b: [f32; 4], resource: SharedString, time: Option<f32>, radius: f32, contain: bool },
    Strip { b: [f32; 4], resource: SharedString, from: f32, to: f32 },
    Group { b: [f32; 4], clip: bool, ops: Vec<Op> },
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// The canvas's operations, or `None` when `ops` is absent or not a list.
/// Malformed operations are left out; the rest draw.
pub fn parse(value: Option<&Value>, color: &dyn Fn(&Value) -> Option<u32>) -> Option<Arc<[Op]>> {
    let list = value?.as_array()?;
    let mut budget = MOST;
    Some(ops(list, color, &mut budget).into())
}
fn ops(list: &[Value], color: &dyn Fn(&Value) -> Option<u32>, budget: &mut usize) -> Vec<Op> {
    let mut out = Vec::with_capacity(list.len().min(*budget));
    for v in list {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        if let Some(op) = one(v, color, budget) {
            out.push(op);
        }
    }
    out
}
fn num(v: &Value, k: &str) -> Option<f32> {
    v.get(k)?.as_f64().filter(|n| n.is_finite()).map(|n| n as f32)
}
fn paint(v: &Value, k: &str, opacity: f32, color: &dyn Fn(&Value) -> Option<u32>) -> Option<Rgba> {
    let raw = v.get(k)?;
    let (rgb, alpha) = match raw {
        Value::String(s) if s.starts_with('#') => {
            // `#rgb` and `#rgba` as their doubled digits.
            let short: String;
            let hex = match &s[1..] {
                h if h.len() == 3 || h.len() == 4 => {
                    short = h.chars().flat_map(|c| [c, c]).collect();
                    short.as_str()
                }
                h => h,
            };
            let rgb = u32::from_str_radix(hex.get(..6)?, 16).ok()?;
            let alpha = match hex.get(6..8) {
                Some(a) => u8::from_str_radix(a, 16).ok()? as f32 / 255.,
                None => 1.,
            };
            (rgb, alpha)
        }
        Value::String(s) => (color(&serde_json::json!({ "token": s }))?, 1.),
        other => (color(other)?, 1.),
    };
    Some(with_alpha(rgb, alpha * opacity))
}
/// `0xrrggbb` at `alpha` (0–1).
fn with_alpha(rgb: u32, alpha: f32) -> Rgba {
    let a = (alpha.clamp(0., 1.) * 255.).round() as u32;
    gpui::rgba(((rgb & 0xffffff) << 8) | a)
}
/// A picture's source: `resource` as given, or `asset` as `asset:<id>`
/// (its poster, looked up when drawn: posters are made after the fact).
fn source(v: &Value) -> Option<SharedString> {
    if let Some(r) = v.get("resource").and_then(Value::as_str) {
        return Some(r.to_owned().into());
    }
    v.get("asset").and_then(Value::as_str).map(|a| format!("asset:{a}").into())
}
/// The host key for a source and, for a strip, a frame.
fn key(source: &str, frame: Option<usize>) -> Option<String> {
    let base = match source.strip_prefix("asset:") {
        Some(asset) => crate::media_thumbs::poster_key(asset)?,
        None => source.to_owned(),
    };
    Some(match frame {
        Some(n) => format!("{base}/f{n}"),
        None => base,
    })
}
fn bounds(v: &Value) -> Option<[f32; 4]> {
    Some([num(v, "x")?, num(v, "y")?, num(v, "w")?.max(0.), num(v, "h")?.max(0.)])
}
fn one(v: &Value, color: &dyn Fn(&Value) -> Option<u32>, budget: &mut usize) -> Option<Op> {
    let opacity = num(v, "opacity").unwrap_or(1.).clamp(0., 1.);
    let text = |k: &str| v.get(k).and_then(Value::as_str).map(|s| SharedString::from(s.to_owned()));
    Some(match v.get("t")?.as_str()? {
        "rect" => Op::Rect {
            b: bounds(v)?,
            fill: paint(v, "fill", opacity, color),
            stroke: paint(v, "stroke", opacity, color),
            line: num(v, "lineWidth").unwrap_or(1.).max(0.),
            radius: num(v, "radius").unwrap_or(0.).max(0.),
        },
        "line" => Op::Line {
            a: [num(v, "x1")?, num(v, "y1")?],
            z: [num(v, "x2")?, num(v, "y2")?],
            color: paint(v, "color", opacity, color)?,
            width: num(v, "width").unwrap_or(1.).max(0.),
        },
        "path" => Op::Path {
            points: v
                .get("points")?
                .as_array()?
                .iter()
                .filter_map(|p| {
                    let p = p.as_array()?;
                    Some([p.first()?.as_f64()? as f32, p.get(1)?.as_f64()? as f32])
                })
                .take(4096)
                .collect(),
            fill: paint(v, "fill", opacity, color),
            stroke: paint(v, "stroke", opacity, color),
            width: num(v, "width").unwrap_or(1.).max(0.),
            closed: v.get("closed").and_then(Value::as_bool).unwrap_or(false),
        },
        "text" => Op::Text {
            at: [num(v, "x")?, num(v, "y")?],
            w: num(v, "w"),
            text: text("text")?,
            color: paint(v, "color", opacity, color).unwrap_or_else(|| with_alpha(0xffffff, opacity)),
            size: num(v, "size").unwrap_or(11.).clamp(4., 200.),
            weight: num(v, "weight").unwrap_or(400.).clamp(100., 900.),
            align: match v.get("align").and_then(Value::as_str) {
                Some("center") => Align::Center,
                Some("right") => Align::Right,
                _ => Align::Left,
            },
            mono: v.get("mono").and_then(Value::as_bool).unwrap_or(false),
        },
        "image" => Op::Image {
            b: bounds(v)?,
            resource: source(v)?,
            time: num(v, "time"),
            radius: num(v, "radius").unwrap_or(0.).max(0.),
            contain: v.get("fit").and_then(Value::as_str) == Some("contain"),
        },
        "strip" => Op::Strip {
            b: bounds(v)?,
            resource: source(v)?,
            from: num(v, "from").unwrap_or(0.).clamp(0., 1.),
            to: num(v, "to").unwrap_or(1.).clamp(0., 1.),
        },
        "group" => Op::Group {
            b: bounds(v)?,
            clip: v.get("clip").and_then(Value::as_bool).unwrap_or(false),
            ops: ops(v.get("ops").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default(), color, budget),
        },
        _ => return None,
    })
}

/// The canvas's drawing, filling its node: each operation in order, later
/// ones over earlier ones.
pub fn element(ops: &[Op], mono: &SharedString) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .children(ops.iter().map(|op| draw(op, mono)))
        .into_any_element()
}
fn place(b: [f32; 4]) -> Div {
    div().absolute().left(px(b[0])).top(px(b[1])).w(px(b[2])).h(px(b[3]))
}
fn draw(op: &Op, mono: &SharedString) -> AnyElement {
    match op {
        Op::Rect { b, fill, stroke, line, radius } => {
            let mut d = place(*b).rounded(px(*radius));
            if let Some(fill) = fill {
                d = d.bg(*fill);
            }
            if let Some(stroke) = stroke {
                d = d.border(px(*line)).border_color(*stroke);
            }
            d.into_any_element()
        }
        Op::Line { a, z, color, width } => {
            let (color, width) = (*color, *width);
            let (a, z) = (*a, *z);
            // Straight across or down: a quad, crisp at any width.
            if (a[0] - z[0]).abs() < 0.01 || (a[1] - z[1]).abs() < 0.01 {
                let (x, y) = (a[0].min(z[0]), a[1].min(z[1]));
                let (w, h) = ((a[0] - z[0]).abs(), (a[1] - z[1]).abs());
                let b = if w < 0.01 {
                    [x - width / 2., y, width, h]
                } else {
                    [x, y - width / 2., w, width]
                };
                return place(b).bg(color).into_any_element();
            }
            stroke_path(vec![a, z], false, None, Some(color), width)
        }
        Op::Path { points, fill, stroke, width, closed } => {
            stroke_path(points.clone(), *closed, *fill, *stroke, *width)
        }
        Op::Text { at, w, text, color, size, weight, align, mono: is_mono } => {
            let mut d = div()
                .absolute()
                .left(px(at[0]))
                .top(px(at[1]))
                .text_color(*color)
                .text_size(px(*size))
                .line_height(px(size * 1.25))
                .font_weight(FontWeight(*weight))
                .whitespace_nowrap();
            if *is_mono {
                d = d.font_family(mono.clone());
            }
            if let Some(w) = w {
                d = d.w(px(*w)).overflow_hidden().text_ellipsis();
                d = match align {
                    Align::Center => d.text_center(),
                    Align::Right => d.text_right(),
                    Align::Left => d,
                };
            }
            d.child(text.clone()).into_any_element()
        }
        Op::Image { b, resource, time, radius, contain } => {
            let mut d = place(*b).rounded(px(*radius)).overflow_hidden();
            // A time picks the skim frame there, else the filmstrip frame
            // nearest it, else the poster.
            let at = time.and_then(|t| {
                let poster = key(resource, None)?;
                crate::media_thumbs::skim_key(&poster, t as f64)
                    .and_then(|k| crate::media_thumbs::resolve(&k))
            });
            if let Some(path) = at.or_else(|| key(resource, None).and_then(|k| crate::media_thumbs::resolve(&k))) {
                d = d.child(
                    img(path)
                        .size_full()
                        .object_fit(if *contain { ObjectFit::Contain } else { ObjectFit::Cover }),
                );
            }
            d.into_any_element()
        }
        Op::Strip { b, resource, from, to } => {
            // Frames as wide as the strip is tall at 16:9, each the
            // filmstrip frame nearest its place in the clip.
            let frame_w = (b[3] * 16. / 9.).max(8.);
            let count = ((b[2] / frame_w).ceil() as usize).clamp(1, 256);
            let mut row = place(*b).overflow_hidden().flex().flex_row();
            for i in 0..count {
                let along = from + (to - from) * ((i as f32 + 0.5) * frame_w / b[2].max(1.)).min(1.);
                let index = ((along * 8.).floor() as usize).min(7);
                let mut cell = div().flex_none().w(px(frame_w)).h_full().overflow_hidden();
                let skim = key(resource, None)
                    .and_then(|poster| crate::media_thumbs::skim_key_along(&poster, along as f64))
                    .and_then(|k| crate::media_thumbs::resolve(&k));
                if let Some(path) = skim.or_else(|| key(resource, Some(index)).and_then(|k| crate::media_thumbs::resolve(&k))) {
                    cell = cell.child(img(path).size_full().object_fit(ObjectFit::Cover));
                }
                row = row.child(cell);
            }
            row.into_any_element()
        }
        Op::Group { b, clip, ops } => {
            let mut d = place(*b);
            if *clip {
                d = d.overflow_hidden();
            }
            d.children(ops.iter().map(|op| draw(op, mono))).into_any_element()
        }
    }
}
fn stroke_path(
    points: Vec<[f32; 2]>,
    closed: bool,
    fill: Option<Rgba>,
    stroke: Option<Rgba>,
    width: f32,
) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let at = |p: [f32; 2]| point(bounds.origin.x + px(p[0]), bounds.origin.y + px(p[1]));
            if points.len() < 2 {
                return;
            }
            if let Some(fill) = fill.filter(|_| points.len() >= 3) {
                let mut b = PathBuilder::fill();
                b.move_to(at(points[0]));
                for p in &points[1..] {
                    b.line_to(at(*p));
                }
                b.close();
                if let Ok(path) = b.build() {
                    window.paint_path(path, fill);
                }
            }
            if let Some(stroke) = stroke {
                let mut b = PathBuilder::stroke(px(width));
                b.move_to(at(points[0]));
                for p in &points[1..] {
                    b.line_to(at(*p));
                }
                if closed {
                    b.close();
                }
                if let Ok(path) = b.build() {
                    window.paint_path(path, stroke);
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's `test` attribute macro would shadow `#[test]`.
    use super::{Align, MOST, Op, parse, with_alpha};
    use serde_json::{Value, json};
    fn none(_: &Value) -> Option<u32> {
        Some(0x123456)
    }
    #[test]
    fn operations_parse_with_colours_opacity_and_groups() {
        let ops = parse(
            Some(&json!([
                {"t":"rect","x":1,"y":2,"w":30,"h":10,"fill":"#ff000080","radius":4},
                {"t":"text","x":0,"y":0,"text":"Clip","color":"colors.text","w":40,"align":"center"},
                {"t":"group","x":10,"y":10,"w":100,"h":20,"clip":true,"ops":[{"t":"line","x1":0,"y1":0,"x2":0,"y2":20,"color":"#fff"}]},
                {"t":"nope"},
                {"t":"rect","x":"bad"}
            ])),
            &none,
        )
        .unwrap();
        assert_eq!(ops.len(), 3);
        let Op::Rect { fill: Some(fill), radius, .. } = &ops[0] else { panic!() };
        assert_eq!(*fill, with_alpha(0xff0000, 128. / 255.));
        assert_eq!(*radius, 4.);
        let Op::Text { align, w, .. } = &ops[1] else { panic!() };
        assert_eq!((*align, *w), (Align::Center, Some(40.)));
        let Op::Group { ops: inner, clip, .. } = &ops[2] else { panic!() };
        assert!(*clip && inner.len() == 1);
        assert!(parse(None, &none).is_none());
    }
    #[test]
    fn the_budget_caps_a_runaway_list() {
        let many: Vec<Value> = (0..MOST + 10).map(|i| json!({"t":"rect","x":i,"y":0,"w":1,"h":1})).collect();
        assert_eq!(parse(Some(&Value::Array(many)), &none).unwrap().len(), MOST);
    }
}
