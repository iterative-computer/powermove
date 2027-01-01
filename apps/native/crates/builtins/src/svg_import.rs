//! Editable SVG import. usvg resolves CSS, viewBoxes, paint servers and use
//! instances. The original XML supplies authoring names and import notes.
use pm_media::image::svg::{
    SvgDocument, SvgVertex, extract_subpaths, tiny_skia::Transform, usvg, utf8_source,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub fn is_markup(text: &str) -> bool {
    let mut text = text
        .trim_start()
        .trim_start_matches('\u{feff}')
        .trim_start();
    if text.starts_with("<?xml") {
        let Some((_, rest)) = text.split_once("?>") else {
            return false;
        };
        text = rest.trim_start();
        while text.starts_with("<!--") {
            let Some((_, rest)) = text.split_once("-->") else {
                return false;
            };
            text = rest.trim_start();
        }
    }
    text.strip_prefix("<svg")
        .and_then(|rest| rest.chars().next())
        .is_some_and(|c| c.is_ascii_whitespace() || matches!(c, '>' | '/'))
}

pub fn content_hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) struct Svg {
    pub size: (f64, f64),
    pub layers: Vec<Node>,
    pub notes: Vec<String>,
    pub shapes: usize,
    pub gradients: bool,
}

pub(crate) struct Node {
    pub name: String,
    pub id: Option<String>,
    pub transform: Transform,
    pub opacity: f64,
    /// The middle of what it draws, in its own coordinates.
    pub center: (f32, f32),
    pub item: Item,
    pub masks: Vec<Value>,
    pub shadow: Option<Value>,
    pub visible: bool,
}

pub(crate) enum Item {
    Group(Vec<Node>),
    Shape(Value),
}

struct Source<'a> {
    tag: &'a str,
    fallback: String,
    authored: bool,
    reference: Option<&'a str>,
    definition: bool,
}

struct Import<'a> {
    source: HashMap<String, Source<'a>>,
    notes: Vec<String>,
    shapes: usize,
    gradients: bool,
    displayed: Option<HashSet<String>>,
    mapped: HashSet<String>,
}

// Give unnamed geometry transient IDs so usvg's generated path can be
// associated with its original element type. Never save these as SVG IDs.
pub(crate) fn parse(bytes: &[u8]) -> Result<Svg, String> {
    #[cfg(target_os = "linux")]
    pm_render::text::host::install_svg_fonts();
    let source = utf8_source(bytes);
    let text = std::str::from_utf8(&source).map_err(|e| e.to_string())?;
    let xml = roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            nodes_limit: 1_000_000,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())?;
    let root = xml.root_element();
    let mut importer = Import {
        source: HashMap::new(),
        notes: vec![],
        shapes: 0,
        gradients: false,
        displayed: None,
        mapped: HashSet::new(),
    };
    let mut edits = vec![];
    let has_display = text.contains("display");
    let id_selector = xml
        .descendants()
        .filter(|node| node.has_tag_name("style"))
        .filter_map(|node| node.text())
        .any(|style| {
            style
                .split('[')
                .skip(1)
                .any(|part| part.trim_start().starts_with("id"))
        });
    if id_selector {
        importer.note("Unnamed elements with SVG ID selectors use generic layer names.".into());
    }
    let used: HashSet<&str> = xml
        .descendants()
        .filter_map(|node| node.attribute("id"))
        .collect();
    let mut counts = HashMap::new();
    for node in xml.descendants().filter(|node| node.is_element()) {
        let tag = node.tag_name().name();
        let id = node.attribute("id").filter(|id| !id.is_empty());
        let name = id.unwrap_or(tag);
        let issue = match tag {
            "text" => Some(format!(
                "Text on {name} was omitted. Outline the text in the SVG to import it."
            )),
            "image" | "foreignObject" => Some(format!("Embedded content on {name} was omitted.")),
            "animate" | "animateMotion" | "animateTransform" | "set" | "discard" => Some(format!(
                "SVG animation on {} was omitted.",
                node.parent_element()
                    .and_then(|parent| parent.attribute("id"))
                    .unwrap_or(name)
            )),
            _ => None,
        };
        if let Some(issue) = issue {
            importer.note(issue);
        }
        let geometry = matches!(
            tag,
            "g" | "use" | "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon"
        );
        if !geometry {
            continue;
        }
        let count = counts.entry(tag).or_insert(0);
        *count += 1;
        let label = match tag {
            "g" => "Group",
            "use" => "Use",
            "rect" => "Rect",
            "circle" => "Circle",
            "ellipse" => "Ellipse",
            "line" => "Line",
            "polyline" => "Polyline",
            "polygon" => "Polygon",
            _ => "Path",
        };
        let fallback = format!("{label} {count}");
        let key = if let Some(id) = id {
            id.to_owned()
        } else if node.attribute("id").is_some() || id_selector {
            // An explicit empty ID cannot be assigned a second attribute.
            // A CSS [id] selector must see the SVG's original ID attributes.
            continue;
        } else {
            let offset = tag_end(node, text)?;
            let mut id = format!("pm-import-{}", node.range().start);
            while used.contains(id.as_str()) {
                id.push('_');
            }
            edits.push((offset, format!(" id=\"{id}\"")));
            id
        };
        let reference = (tag == "use")
            .then(|| {
                node.attribute("href")
                    .or_else(|| node.attribute(("http://www.w3.org/1999/xlink", "href")))
                    .and_then(|href| href.strip_prefix('#'))
            })
            .flatten();
        let definition = node.ancestors().any(|node| {
            matches!(
                node.tag_name().name(),
                "defs" | "symbol" | "clipPath" | "mask" | "filter" | "pattern" | "marker"
            )
        });
        importer.source.insert(
            key,
            Source {
                tag,
                fallback,
                authored: id.is_some(),
                reference,
                definition,
            },
        );
    }
    if root.tag_name().name() == "svg" && root.tag_name().namespace().is_none() {
        edits.push((
            root.range().start + 4,
            " xmlns=\"http://www.w3.org/2000/svg\"".to_owned(),
        ));
    }
    let markup = edited_source(text, edits);
    let original = SvgDocument::from_data(markup.as_bytes()).map_err(|e| e.to_string())?;
    let size = original.size();
    let mut layers = if has_display {
        // SVG display:none removes nodes from usvg's rendered tree. Resolve a
        // second tree with display enabled, then keep the original visibility.
        let mut displayed = HashSet::new();
        collect_ids(original.tree().root(), &mut displayed);
        importer.displayed = Some(displayed);
        let inspect_hidden = Some("* { display: inline !important; }".to_owned());
        match SvgDocument::from_data_with_stylesheet(markup.as_bytes(), inspect_hidden) {
            Ok(all) => importer.children(all.tree().root(), ""),
            Err(_) => importer.children(original.tree().root(), ""),
        }
    } else {
        importer.children(original.tree().root(), "")
    };
    let mut missing: Vec<_> = importer
        .source
        .iter()
        .filter(|(id, source)| !source.definition && !importer.mapped.contains(*id))
        .map(|(id, source)| {
            if source.authored {
                id.as_str()
            } else {
                &source.fallback
            }
        })
        .collect();
    missing.sort_unstable();
    importer.notes.extend(
        missing
            .into_iter()
            .map(|name| format!("Geometry on {name} was omitted.")),
    );
    name_generated_layers(&mut layers, "#svg");
    Ok(Svg {
        size,
        layers,
        notes: importer.notes,
        shapes: importer.shapes,
        gradients: importer.gradients,
    })
}

fn tag_end(node: roxmltree::Node<'_, '_>, text: &str) -> Result<usize, String> {
    let start = node.range().start + 1;
    text[start..]
        .find(|c: char| c.is_ascii_whitespace() || matches!(c, '>' | '/'))
        .map(|offset| start + offset)
        .ok_or_else(|| "Invalid SVG element".into())
}

fn edited_source(text: &str, mut edits: Vec<(usize, String)>) -> String {
    let mut source = text.to_owned();
    edits.sort_unstable_by_key(|(offset, _)| *offset);
    for (offset, insert) in edits.into_iter().rev() {
        source.insert_str(offset, &insert);
    }
    source
}

fn collect_ids(group: &usvg::Group, ids: &mut HashSet<String>) {
    for node in group.children() {
        if !node.id().is_empty() {
            ids.insert(node.id().to_owned());
        }
        if let usvg::Node::Group(group) = node {
            collect_ids(group, ids);
        }
    }
}

fn name_generated_layers(layers: &mut [Node], parent: &str) {
    let mut unnamed = HashMap::new();
    for node in layers {
        let id = node.id.get_or_insert_with(|| {
            let index = unnamed.entry(node.name.clone()).or_insert(0);
            *index += 1;
            node.name = format!("{} {index}", node.name);
            format!("{parent}/#{}", node.name)
        });
        if let Item::Group(children) = &mut node.item {
            name_generated_layers(children, id);
        }
    }
}

impl Import<'_> {
    fn note(&mut self, message: String) {
        if !self.notes.contains(&message) {
            self.notes.push(message);
        }
    }

    fn name(&self, id: &str, default: &str) -> String {
        self.source.get(id).map_or_else(
            || default.to_owned(),
            |source| {
                if source.authored {
                    id.to_owned()
                } else {
                    source.fallback.clone()
                }
            },
        )
    }

    fn id(&self, id: &str, scope: &str) -> Option<String> {
        self.source.get(id).map(|source| {
            let key = if source.authored {
                id.to_owned()
            } else {
                format!("#{}", source.fallback)
            };
            if scope.is_empty() {
                key
            } else {
                format!("{scope}/{key}")
            }
        })
    }

    fn displayed(&self, id: &str) -> bool {
        id.is_empty() || self.displayed.as_ref().is_none_or(|ids| ids.contains(id))
    }

    fn children(&mut self, group: &usvg::Group, scope: &str) -> Vec<Node> {
        // SVG paints back to front. Powermove's top layer comes first.
        group
            .children()
            .iter()
            .rev()
            .filter_map(|node| match node {
                usvg::Node::Group(group) => self.group(group, scope),
                usvg::Node::Path(path) => self.shape(path, scope),
                // These are already reported by the source scan, including text
                // or external images which usvg never added to the tree.
                usvg::Node::Image(_) | usvg::Node::Text(_) => None,
            })
            .collect()
    }

    fn group(&mut self, group: &usvg::Group, scope: &str) -> Option<Node> {
        self.mapped.insert(group.id().to_owned());
        let id = self.id(group.id(), scope);
        let is_use = self
            .source
            .get(group.id())
            .is_some_and(|source| source.tag == "use");
        let instance = id.clone().unwrap_or_else(|| self.name(group.id(), "Use"));
        let mut children = self.children(group, if is_use { &instance } else { scope });
        let name = self.name(group.id(), "Group");
        if let Some(reference) = self
            .source
            .get(group.id())
            .and_then(|source| source.reference)
            && let [child] = children.as_mut_slice()
            && child.id.is_none()
        {
            // usvg drops duplicate IDs from referenced objects. Keep a
            // direct instance's name and match it within this use element.
            child.name = self.name(reference, &child.name);
            child.id = self.id(reference, &instance);
        }

        // usvg wraps a shape in an anonymous group for transform, opacity,
        // clip or filter. Keep those properties on the editable shape.
        let mut node = if group.id().is_empty()
            && let [child] = children.as_slice()
            && matches!(child.item, Item::Shape(_))
            && child.transform.is_identity()
            && child.opacity == 1.
            && child.masks.is_empty()
            && child.shadow.is_none()
        {
            children.pop().unwrap()
        } else {
            Node {
                name,
                id,
                transform: Transform::identity(),
                opacity: 1.,
                center: middle(group.bounding_box()),
                item: Item::Group(children),
                masks: vec![],
                shadow: None,
                visible: self.displayed(group.id()),
            }
        };
        node.transform = group.transform();
        node.opacity = group.opacity().get().into();
        if group.blend_mode() != usvg::BlendMode::Normal || group.isolate() {
            self.note(format!(
                "Compositing mode on {} could not be kept.",
                node.name
            ));
        }
        if let Some(clip) = group.clip_path() {
            self.clip(clip, &mut node.masks, &node.name);
        }
        if let Some(mask) = group.mask() {
            let kind = match mask.kind() {
                usvg::MaskType::Luminance => "Luminance",
                usvg::MaskType::Alpha => "Alpha",
            };
            self.note(format!("{kind} mask on {} was omitted.", node.name));
        }
        if !group.filters().is_empty() {
            node.shadow = shadow(group.filters());
            self.note(if node.shadow.is_some() {
                format!(
                    "A drop shadow filter on {} became a Drop Shadow effect.",
                    node.name
                )
            } else {
                format!("Filter on {} could not be converted.", node.name)
            });
        }
        Some(node)
    }

    fn shape(&mut self, path: &usvg::Path, scope: &str) -> Option<Node> {
        self.mapped.insert(path.id().to_owned());
        let name = self.name(path.id(), "Path");
        let mut contours = extract_subpaths(path.data(), Transform::identity(), 0., 0.);
        if contours.is_empty() {
            self.note(format!("Geometry on {name} could not be converted."));
            return None;
        }
        let fill = path.fill();
        let stroke = path.stroke();
        // SVG fills an open outline as if it were closed; a layer fills
        // closed ones only.
        let straight = |p: &SvgVertex| [p.in_x, p.in_y, p.out_x, p.out_y] == [0.; 4];
        if fill.is_some()
            && contours.iter().any(|(points, closed)| !closed && (points.len() > 2 || !points.iter().all(straight)))
        {
            if stroke.is_none() {
                contours.iter_mut().for_each(|(_, closed)| *closed = true);
            } else {
                self.note(format!("{name} is an open path with a stroke, so its fill is left out. End it with Z, or fill a second path without a stroke."));
            }
        }
        let (fill_color, fill_paint) = fill.map_or(("#ffffff".into(), None), |fill| {
            self.paint(fill.paint(), &name)
        });
        let (stroke_color, stroke_paint) = stroke.map_or(("#ffffff".into(), None), |stroke| {
            self.paint(stroke.paint(), &name)
        });
        let fill_rule = if fill.is_some_and(|f| f.rule() == usvg::FillRule::EvenOdd) {
            "evenodd"
        } else {
            "nonzero"
        };
        if path.paint_order() != usvg::PaintOrder::FillAndStroke {
            self.note(format!(
                "Paint order on {name} changed to fill then stroke."
            ));
        }
        let mut path_record = vector_path(&name, contours);
        let p = path_record["p"].as_object_mut().unwrap();
        p.insert("fill".into(), prop(json!(fill_color)));
        p.insert("fillEnabled".into(), prop(json!(fill.is_some())));
        p.insert(
            "fillOpacity".into(),
            prop(json!(fill.map_or(100., |f| f.opacity().get() * 100.))),
        );
        p.insert("stroke".into(), prop(json!(stroke_color)));
        p.insert(
            "strokeOpacity".into(),
            prop(json!(stroke.map_or(100., |s| s.opacity().get() * 100.))),
        );
        p.insert(
            "strokeWidth".into(),
            prop(json!(stroke.map_or(0., |s| s.width().get()))),
        );
        p.insert("fillRule".into(), json!(fill_rule));
        if let Some(paint) = fill_paint {
            path_record["fillPaint"] = paint;
        }
        if let Some(paint) = stroke_paint {
            path_record["strokePaint"] = paint;
        }
        if let Some(stroke) = stroke {
            path_record["strokeStyle"] = stroke_style(stroke);
            if stroke.linejoin() == usvg::LineJoin::MiterClip {
                self.note(format!("Miter-clip join on {name} became a miter join."));
            }
        }
        self.shapes += 1;
        Some(Node {
            name,
            id: self.id(path.id(), scope),
            transform: Transform::identity(),
            opacity: 1.,
            center: middle(path.bounding_box()),
            item: Item::Shape(path_record),
            visible: path.is_visible() && self.displayed(path.id()),
            masks: vec![],
            shadow: None,
        })
    }

    fn paint(&mut self, paint: &usvg::Paint, name: &str) -> (String, Option<Value>) {
        let (base, mut value) = match paint {
            usvg::Paint::Color(c) => return (color(*c), None),
            usvg::Paint::Pattern(_) => {
                self.note(format!("Pattern paint on {name} became a solid color."));
                return ("#808080".into(), None);
            }
            usvg::Paint::LinearGradient(g) => (
                &***g,
                json!({
                    "kind": "linear", "x1": prop(json!(g.x1())), "y1": prop(json!(g.y1())),
                    "x2": prop(json!(g.x2())), "y2": prop(json!(g.y2())),
                }),
            ),
            usvg::Paint::RadialGradient(g) => {
                if g.fr().get() != 0. {
                    self.note(format!(
                        "The radial gradient on {name} lost its focal radius."
                    ));
                }
                (
                    &***g,
                    json!({
                        "kind": "radial", "x1": prop(json!(g.cx())), "y1": prop(json!(g.cy())),
                        "radius": prop(json!(g.r().get())), "focalX": prop(json!(g.fx())), "focalY": prop(json!(g.fy())),
                    }),
                )
            }
        };
        if base.spread_method() != usvg::SpreadMethod::Pad {
            self.note(format!(
                "The gradient on {name} became clamped at its ends."
            ));
        }
        let t = base.transform();
        value["transform"] = json!([t.sx, t.ky, t.kx, t.sy, t.tx, t.ty]);
        value["stops"] = json!(
            base.stops()
                .iter()
                .map(|stop| json!({
                    "position": stop.offset().get(), "color": color(stop.color()),
                    "opacity": stop.opacity().get() * 100.,
                }))
                .collect::<Vec<_>>()
        );
        self.gradients = true;
        let fallback = base
            .stops()
            .first()
            .map_or_else(|| "#ffffff".into(), |stop| color(stop.color()));
        (fallback, Some(value))
    }

    fn clip(&mut self, clip: &usvg::ClipPath, masks: &mut Vec<Value>, name: &str) {
        let first = masks.len();
        clip_paths(clip.root(), clip.transform(), masks, clip.id());
        if masks.len() == first {
            self.note(format!("Clip path on {name} could not be converted."));
        } else if let Some(intersection) = clip.clip_path() {
            let start = masks.len();
            self.clip(intersection, masks, name);
            if masks.len() == start + 1 {
                masks[start]["mode"] = json!("intersect");
            } else if masks.len() > start {
                masks.truncate(start);
                self.note(format!(
                    "The intersecting clip paths on {name} were simplified."
                ));
            }
        }
    }
}

fn clip_paths(group: &usvg::Group, transform: Transform, masks: &mut Vec<Value>, name: &str) {
    for child in group.children() {
        match child {
            usvg::Node::Group(group) => clip_paths(group, transform, masks, name),
            usvg::Node::Path(path) if path.is_visible() => {
                let contours = extract_subpaths(
                    path.data(),
                    transform.pre_concat(path.abs_transform()),
                    0.,
                    0.,
                );
                if contours.is_empty() {
                    continue;
                }
                let mut outline = vector_path(
                    name,
                    contours.into_iter().map(|(vertices, _)| (vertices, true)),
                );
                if path
                    .fill()
                    .is_some_and(|fill| fill.rule() == usvg::FillRule::EvenOdd)
                {
                    outline["p"]["fillRule"] = json!("evenodd");
                }
                masks.push(json!({
                    "id": pm_kernel::new_id("mSvg"), "name": name, "shape": "path", "mode": "add",
                    "on": true, "p": {"x": prop(json!(0.)), "y": prop(json!(0.)),
                    "rotation": prop(json!(0.)), "feather": prop(json!(0.))}, "path": outline,
                }));
            }
            _ => {}
        }
    }
}

fn vector_path(name: &str, contours: impl IntoIterator<Item = (Vec<SvgVertex>, bool)>) -> Value {
    let geometry = geometry(contours);
    let closed = geometry["contours"][0]["closed"]
        .as_bool()
        .unwrap_or_default();
    json!({
        "id": pm_kernel::new_id("path"), "name": name, "parent": null, "vertices": [],
        "p": {
            "x": prop(json!(0.)), "y": prop(json!(0.)), "rotation": prop(json!(0.)),
            "scaleX": prop(json!(100.)), "scaleY": prop(json!(100.)),
            "closed": prop(json!(closed)), "trimStart": prop(json!(0.)), "trimEnd": prop(json!(100.)),
            "trimOffset": prop(json!(0.)), "copies": prop(json!(1.)), "path": prop(geometry),
        }
    })
}

fn geometry(contours: impl IntoIterator<Item = (Vec<SvgVertex>, bool)>) -> Value {
    let contours: Vec<_> = contours
        .into_iter()
        .map(|(vertices, closed)| {
            let points: Vec<_> = vertices.into_iter().map(|vertex| json!({
            "id": pm_kernel::new_id("v"), "x": vertex.x, "y": vertex.y,
            "inX": vertex.in_x, "inY": vertex.in_y, "outX": vertex.out_x, "outY": vertex.out_y,
        })).collect();
            json!({"closed": closed, "points": points})
        })
        .collect();
    json!({"contours": contours})
}

fn middle(bounds: usvg::Rect) -> (f32, f32) {
    (
        (bounds.left() + bounds.right()) / 2.,
        (bounds.top() + bounds.bottom()) / 2.,
    )
}

/// `t` as layer properties about `anchor`, which stays where `t` puts it.
fn transform(t: Transform, opacity: f64, anchor: (f32, f32)) -> Value {
    let (a, b, c, d) = (
        f64::from(t.sx),
        f64::from(t.ky),
        f64::from(t.kx),
        f64::from(t.sy),
    );
    let sx = a.hypot(b);
    let sy = if sx > 0. {
        (a * d - b * c) / sx
    } else {
        c.hypot(d)
    };
    let skew = if sx != 0. && sy != 0. {
        ((a * c + b * d) / (sx * sy)).atan().to_degrees()
    } else {
        0.
    };
    let angle = if sx > 0. { b.atan2(a) } else { (-c).atan2(d) };
    let mut position = pm_media::image::svg::tiny_skia::Point::from(anchor);
    t.map_point(&mut position);
    json!({
        "position.x": position.x, "position.y": position.y, "anchor.x": anchor.0, "anchor.y": anchor.1,
        "scale.x": sx * 100., "scale.y": sy * 100., "rotation": angle.to_degrees(),
        "skew": skew, "opacity": opacity * 100.,
    })
}

fn stroke_style(stroke: &usvg::Stroke) -> Value {
    let cap = match stroke.linecap() {
        usvg::LineCap::Butt => "butt",
        usvg::LineCap::Round => "round",
        usvg::LineCap::Square => "square",
    };
    let join = match stroke.linejoin() {
        usvg::LineJoin::Miter | usvg::LineJoin::MiterClip => "miter",
        usvg::LineJoin::Round => "round",
        usvg::LineJoin::Bevel => "bevel",
    };
    json!({
        "cap": prop(json!(cap)), "join": prop(json!(join)),
        "miterLimit": prop(json!(stroke.miterlimit().get())), "align": prop(json!("center")),
        "dashArray": stroke.dasharray().unwrap_or_default(), "dashOffset": prop(json!(stroke.dashoffset())),
    })
}

fn shadow(filters: &[std::sync::Arc<usvg::filter::Filter>]) -> Option<Value> {
    let [filter] = filters else { return None };
    let [primitive] = filter.primitives() else {
        return None;
    };
    let usvg::filter::Kind::DropShadow(shadow) = primitive.kind() else {
        return None;
    };
    if shadow.std_dev_x() != shadow.std_dev_y()
        || !matches!(shadow.input(), usvg::filter::Input::SourceGraphic)
    {
        return None;
    }
    let (x, y) = (f64::from(shadow.dx()), f64::from(shadow.dy()));
    let distance = x.hypot(y);
    let softness = f64::from(shadow.std_dev_x().get()) * 2.;
    if distance > 400. || softness > 400. {
        return None;
    }
    Some(
        json!({"color": color(shadow.color()), "opacity": shadow.opacity().get() * 100.,
        "angle": x.atan2(-y).to_degrees(), "distance": distance, "softness": softness}),
    )
}

fn color(c: usvg::Color) -> String {
    format!("#{:02x}{:02x}{:02x}", c.red, c.green, c.blue)
}

fn prop(value: Value) -> Value {
    json!({"v": value, "kf": []})
}

use pm_kernel::commands::layers::{AddLayer, BlockLayer, SvgBlock, SvgLayer};
use pm_kernel::{Command, LayerCommand};
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SvgMode {
    #[default]
    Editable,
    Image,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImportedSvg {
    pub layer: String,
    pub file: String,
    pub shapes: usize,
    pub gradients: bool,
    pub notes: Vec<String>,
}

pub struct Placement<'a> {
    pub file: &'a str,
    pub source: Option<&'a Path>,
    /// The imported file. None: markup a script wrote ([`draw`]), whose parts
    /// each turn and scale about their own middle.
    pub asset: Option<&'a str>,
    pub at: f64,
    pub duration: f64,
    pub center: (f64, f64),
    pub index: Option<usize>,
    pub track: Option<u32>,
    pub comp: Option<String>,
    pub update: Option<String>,
}

pub fn plan(bytes: &[u8], place: Placement<'_>) -> Result<(ImportedSvg, Command), String> {
    let svg = match parse(bytes) {
        Ok(svg) => svg,
        Err(reason) if place.update.is_none() && place.asset.is_some() => {
            let original = SvgDocument::from_data(bytes).map_err(|err| err.to_string())?;
            Svg {
                size: original.size(),
                layers: vec![],
                shapes: 0,
                gradients: false,
                notes: vec![format!("Editable SVG conversion failed. {reason}")],
            }
        }
        Err(reason) => return Err(reason),
    };
    let name = Path::new(place.file)
        .file_stem()
        .filter(|_| place.asset.is_some())
        .and_then(|s| s.to_str())
        .unwrap_or(place.file)
        .to_owned();
    let (w, h) = svg.size;
    let id = pm_kernel::new_id("L");
    let source = place.source.map(|path| {
        json!({
            "path": path.canonicalize().as_deref().unwrap_or(path).to_string_lossy(),
            "contentHash": content_hash(bytes),
        })
    });
    let mut content = json!({"svgWidth": w, "svgHeight": h, "importNotes": svg.notes});
    if let Some(asset) = place.asset {
        content["svgSourceAsset"] = json!(asset);
    }
    if let Some(source) = source {
        content["svgSource"] = source;
    }
    let root = AddLayer {
        id: id.clone(),
        layer_type: "group".into(),
        name: Some(name),
        comp: None,
        from: None,
        duration: Some(place.duration),
        content: map(&content)?,
        properties: map(
            &json!({"position.x": place.center.0, "position.y": place.center.1,
            "anchor.x": w / 2., "anchor.y": h / 2.}),
        )?,
        color: None,
        index: None,
        parent: None,
        blend: None,
        motion_blur: None,
        visible: None,
        shy: None,
        collapsed: Some(true),
        track: place.track,
        time: place.at,
    };
    let mut layers = vec![SvgLayer {
        layer: BlockLayer {
            add: root.clone(),
            group: None,
            locked: false,
        },
        masks: vec![],
        shadow: None,
    }];
    let drawn = place.asset.is_none();
    append(svg.layers, &id, &root, svg.size, drawn, &mut layers)?;
    let command = LayerCommand::Svg(Box::new(SvgBlock {
        layers,
        comp: place.comp,
        index: place.index,
        update: place.update,
    }));
    Ok((
        ImportedSvg {
            layer: id,
            file: place.file.to_owned(),
            shapes: svg.shapes,
            gradients: svg.gradients,
            notes: svg.notes,
        },
        command.into(),
    ))
}

/// The one path of each layer [`draw`] makes, so `g.path.stroke` and the rest
/// name a part's paint without a read.
pub const PATH_ID: &str = "path";

/// Markup a script wrote (or a path's `d` alone, filled like a new shape
/// layer) as editable layers.
pub fn draw(markup: &str, place: Placement<'_>) -> Result<(ImportedSvg, Command), String> {
    let bare = !markup.trim_start().starts_with('<');
    let wrapped = if bare { Some(path_markup(markup)?) } else { None };
    let (svg, mut command) = plan(wrapped.as_deref().unwrap_or(markup).as_bytes(), place)?;
    if svg.shapes == 0 {
        return Err(format!("The SVG draws no shapes. {}", svg.notes.join(" ")));
    }
    // A bare path has no artboard: its group sits on the path's own middle.
    if bare && let Command::Layer(LayerCommand::Svg(block)) = &mut command {
        for key in ["anchor.x", "anchor.y"] {
            let middle = block.layers[1].layer.add.properties.get(key).cloned();
            let root = &mut block.layers[0].layer.add.properties;
            root.insert(key, middle.unwrap_or_default());
        }
    }
    Ok((svg, command))
}

fn path_markup(d: &str) -> Result<String, String> {
    if !d.trim_start().starts_with(['M', 'm']) || d.contains(['"', '<', '&']) {
        return Err(
            "Write SVG markup (\"<svg viewBox=…>…</svg>\") or a path's d (\"M0 0 L100 50\").".into(),
        );
    }
    Ok(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"><path fill="#E8E2CF" d="{d}"/></svg>"##
    ))
}

/// A path's `d` as the geometry of a Path property (a morph's target).
pub fn path_geometry(d: &str) -> Result<pm_model::schema::PathGeometry, String> {
    use pm_model::schema::Codec;
    let svg = parse(path_markup(d)?.as_bytes())?;
    let Some(Item::Shape(path)) = svg.layers.first().map(|node| &node.item) else {
        return Err(format!("The path's d could not be read: {d}"));
    };
    pm_model::schema::PathGeometry::decode(model(&path["p"]["path"]["v"])?)
        .map_err(|_| "The path's geometry could not be read.".into())
}

fn append(
    nodes: Vec<Node>,
    group: &str,
    root: &AddLayer,
    size: (f64, f64),
    drawn: bool,
    layers: &mut Vec<SvgLayer>,
) -> Result<(), String> {
    for node in nodes {
        let id = pm_kernel::new_id("L");
        let mut add = root.clone();
        add.id = id.clone();
        add.name = Some(node.name);
        let anchor = if drawn { node.center } else { (0., 0.) };
        add.properties = map(&transform(node.transform, node.opacity, anchor))?;
        add.track = None;
        add.visible = Some(node.visible);
        let mut content = json!({});
        if let Some(source_id) = node.id {
            content["svgId"] = json!(source_id);
        }
        let children = match node.item {
            Item::Group(children) => children,
            Item::Shape(mut path) => {
                if drawn {
                    path["id"] = json!(PATH_ID);
                }
                add.layer_type = "shape".into();
                content["w"] = json!(size.0);
                content["h"] = json!(size.1);
                content["paths"] = json!([path]);
                vec![]
            }
        };
        add.content = map(&content)?;
        let shadow = node.shadow.map(|params| {
            let p: serde_json::Map<String, Value> = params.as_object().unwrap().iter()
                .map(|(key, value)| (key.clone(), prop(value.clone()))).collect();
            json!({"id": pm_kernel::new_id("fSvg"), "type": "shadow", "version": 2, "on": true, "p": p})
        }).as_ref().map(model).transpose()?;
        layers.push(SvgLayer {
            layer: BlockLayer {
                add,
                group: Some(group.to_owned()),
                locked: false,
            },
            masks: node.masks.iter().map(model).collect::<Result<_, _>>()?,
            shadow,
        });
        append(children, &id, root, size, drawn, layers)?;
    }
    Ok(())
}

pub fn flat_image(
    asset: &str,
    name: &str,
    size: (f64, f64),
    place: &Placement<'_>,
) -> Result<(String, Command), String> {
    let id = pm_kernel::new_id("L");
    let add = AddLayer {
        id: id.clone(),
        layer_type: "image".into(),
        comp: place.comp.clone(),
        name: Some(name.into()),
        from: None,
        duration: Some(place.duration),
        content: map(&json!({"asset": asset, "w": size.0, "h": size.1}))?,
        properties: map(&json!({"position.x": place.center.0, "position.y": place.center.1}))?,
        color: None,
        index: place.index,
        parent: None,
        blend: None,
        motion_blur: None,
        visible: None,
        shy: None,
        collapsed: None,
        track: place.track,
        time: place.at,
    };
    Ok((id, LayerCommand::Add(Box::new(add)).into()))
}

fn model(value: &Value) -> Result<pm_model::Value, String> {
    crate::data::model(value)
}

fn map(value: &Value) -> Result<pm_model::Map, String> {
    match model(value)? {
        pm_model::Value::Object(map) => Ok(map),
        _ => Err("Expected SVG layer fields".into()),
    }
}

/// Sample the visible SVG contours into one centered Path value for Morph To.
pub fn morph_geometry(path: &Path) -> Result<pm_model::schema::PathGeometry, String> {
    use pm_model::schema::Codec;

    fn collect(
        group: &usvg::Group,
        center: (f64, f64),
        contours: &mut Vec<(Vec<SvgVertex>, bool)>,
    ) {
        if group.opacity().get() == 0. {
            return;
        }
        for child in group.children() {
            match child {
                usvg::Node::Group(group) => collect(group, center, contours),
                usvg::Node::Path(path) if path.is_visible() => contours.extend(extract_subpaths(
                    path.data(),
                    path.abs_transform(),
                    center.0,
                    center.1,
                )),
                _ => {}
            }
        }
    }

    let doc = SvgDocument::open(path).map_err(|err| err.to_string())?;
    let (w, h) = doc.size();
    let mut contours = vec![];
    collect(doc.tree().root(), (w / 2., h / 2.), &mut contours);
    if contours.is_empty() {
        return Err("The SVG has no visible vector paths to morph to.".into());
    }
    let mut value = geometry(contours);
    if let Some(name) = path.file_stem() {
        value["name"] = json!(name.to_string_lossy());
    }
    pm_model::schema::PathGeometry::decode(model(&value)?)
        .map_err(|_| "The SVG geometry could not be read.".into())
}

pub struct UpdatedSvg {
    pub revision: u64,
    pub notes: Vec<String>,
}

fn update_result(published: &pm_kernel::Published, layer: &str, revision: u64) -> UpdatedSvg {
    let notes = published
        .snapshot
        .root()
        .and_then(|root| {
            pm_kernel::model::layer_at(root, &pm_kernel::model::find_layer(root, layer)?)
        })
        .and_then(|layer| layer.get("d")?.get("importNotes"))
        .map(|node| node.to_value());
    let notes = notes
        .as_ref()
        .and_then(pm_model::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|note| note.as_str().map(str::to_owned))
        .collect();
    UpdatedSvg { revision, notes }
}

pub fn update_from_file(
    kernel: &pm_kernel::KernelHandle,
    project: &str,
    published: &pm_kernel::Published,
    profile: &Path,
    layer: &str,
    caller: pm_kernel::Caller,
) -> Result<UpdatedSvg, String> {
    let root = published.snapshot.root().ok_or("Open a project first")?;
    let loc = pm_kernel::model::find_layer(root, layer).ok_or("The SVG group was removed")?;
    let group = pm_kernel::model::layer_at(root, &loc).ok_or("The SVG group was removed")?;
    let wire = crate::data::wire(&group.to_value());
    let source = &wire["d"]["svgSource"];
    let path = source["path"]
        .as_str()
        .map(Path::new)
        .ok_or("The group has no linked SVG file")?;
    let bytes =
        std::fs::read(path).map_err(|err| format!("The linked SVG could not be read. {err}"))?;
    let hash = content_hash(&bytes);
    if source["contentHash"] == hash {
        return Ok(update_result(published, layer, published.revision()));
    }
    let file = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("SVG");
    let number = |key: &str, default: f64| wire[key].as_f64().unwrap_or(default);
    // An updated group points to new retained bytes; an image layer elsewhere
    // can still use the original version it imported.
    let asset = pm_kernel::new_id("a");
    let (_, command) = plan(
        &bytes,
        Placement {
            file,
            source: Some(path),
            asset: Some(&asset),
            at: number("from", 0.),
            duration: number("dur", 1.),
            center: (0., 0.),
            index: None,
            track: None,
            comp: loc.comp_id,
            update: Some(layer.into()),
        },
    )?;
    let Command::Layer(LayerCommand::Svg(block)) = &command else {
        unreachable!()
    };
    let content = &block.layers[0].layer.add.content;
    let archive =
        pm_kernel::media_archive::Archive::open(profile).map_err(|err| err.to_string())?;
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    let original = archive
        .retain_path(path, "image/svg+xml", &cancelled)
        .map_err(|err| err.to_string())?;
    if original.hash() != hash {
        return Err("The SVG changed while it was being read. Try again.".into());
    }
    let metadata = json!({"name": file, "kind": "image", "format": "svg",
        "w": content.get("svgWidth").and_then(pm_model::Value::as_f64),
        "h": content.get("svgHeight").and_then(pm_model::Value::as_f64),
        "sourcePath": path.to_string_lossy(), "size": bytes.len(), "persisted": true});
    let catalog =
        pm_panel_media::Catalog::published(published).map_err(|err| format!("{err:?}"))?;
    let edit = catalog
        .prepare_import(
            &catalog.stamp,
            vec![pm_panel_media::StoredAsset {
                id: asset.clone(),
                metadata: model(&metadata)?,
                original_version: original.version().into(),
            }],
            None,
            None,
            &[],
        )
        .map_err(|err| format!("{err:?}"))?;
    let mut request = edit.request_with_media(
        caller,
        vec![pm_kernel::MediaBinding {
            asset,
            expected: None,
            original,
            previous: None,
        }],
        vec![command],
    );
    if let pm_kernel::Call::AdmitMedia(admission) = &mut request.call {
        admission.label = "Update from File".into();
    }
    let result = kernel
        .call(project, request)
        .wait()
        .ok_or("Project closed")?
        .map_err(|err| err.to_string())?;
    if let pm_kernel::Reply::Throw(err) = result.reply {
        return Err(err.to_string());
    }
    let next = kernel
        .published(project)
        .filter(|next| next.snapshot.doc_id == published.snapshot.doc_id)
        .ok_or("Project closed")?;
    Ok(update_result(&next, layer, result.revision))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_raw_svg_markup_with_or_without_xml_declaration() {
        assert!(is_markup("  <svg/>"));
        assert!(is_markup(
            "\u{feff} <?xml version=\"1.0\"?>\n<svg width=\"30\">"
        ));
        assert!(!is_markup("<svg-example/>"));
        assert!(!is_markup("<?xml version=\"1.0\"?> <html><svg/></html>"));
        assert!(!is_markup("body { background: url(test.svg) }"));
        assert!(!is_markup("<?xml malformed <svg>"));
    }

    #[test]
    fn resolves_css_paints_and_stroke_parameters() {
        let svg = parse(br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="80">
          <defs>
            <linearGradient id="paint"><stop stop-color="#123456"/><stop offset="1" stop-color="#fedcba"/></linearGradient>
            <radialGradient id="ink"><stop stop-color="#ffffff" stop-opacity=".4"/><stop offset="1" stop-color="#121212"/></radialGradient>
          </defs>
          <style>.pattern { fill:url(#paint); fill-opacity:.5; stroke:url(#ink); stroke-width:4;
             stroke-linecap:round; stroke-linejoin:bevel; stroke-miterlimit:3;
             stroke-dasharray:8 3; stroke-dashoffset:2; }</style>
          <rect id="box" rx="4" width="90" height="60" class="pattern" style="opacity:.75"/>
        </svg>"##).unwrap();
        assert!(svg.gradients);
        assert_eq!(svg.notes, Vec::<String>::new());
        let rect = &svg.layers[0];
        assert_eq!(rect.opacity, 0.75);
        let Item::Shape(path) = &rect.item else {
            panic!("expected editable path")
        };
        assert_eq!(path["fillPaint"]["kind"], "linear");
        assert_eq!(path["fillPaint"]["stops"][0]["color"], "#123456");
        assert_eq!(path["fillPaint"]["stops"][1]["position"], 1.);
        assert_eq!(path["strokePaint"]["kind"], "radial");
        assert_eq!(path["strokePaint"]["stops"][0]["opacity"], 40.);
        assert_eq!(path["p"]["fillOpacity"]["v"], 50.);
        assert_eq!(path["strokeStyle"]["cap"]["v"], "round");
        assert_eq!(path["strokeStyle"]["join"]["v"], "bevel");
        assert_eq!(path["strokeStyle"]["miterLimit"]["v"], 3.);
        assert_eq!(path["strokeStyle"]["dashArray"], json!([8., 3.]));
        assert_eq!(path["strokeStyle"]["dashOffset"]["v"], 2.);
        let points = path["p"]["path"]["v"]["contours"][0]["points"]
            .as_array()
            .unwrap();
        assert!(points.iter().any(|p| p["outX"] != 0. || p["outY"] != 0.));
    }

    #[test]
    fn preserves_hidden_geometry_from_css_attributes_and_groups() {
        let svg = parse(
            br#"<svg width="100" height="80">
          <style>.hidden { display: none !important }</style>
          <rect id="painted" width="10" height="15"/>
          <rect id="class-hidden" class="hidden" width="10" height="15"/>
          <rect id="attr-hidden" display="none" width="10" height="15"/>
          <g id="hidden-group" style="display:none!important">
            <rect id="in-group" width="10" height="15"/>
          </g>
        </svg>"#,
        )
        .unwrap();
        let layer = |name| {
            svg.layers
                .iter()
                .find(|layer| layer.name == name)
                .unwrap_or_else(|| {
                    panic!(
                        "missing {name} from {:?}",
                        svg.layers.iter().map(|l| &l.name).collect::<Vec<_>>()
                    )
                })
        };
        assert!(layer("painted").visible);
        assert!(!layer("class-hidden").visible);
        assert!(!layer("attr-hidden").visible);
        let group = layer("hidden-group");
        assert!(!group.visible);
        assert!(matches!(&group.item, Item::Group(children) if children[0].name == "in-group"));
    }

    #[test]
    fn morph_geometry_bakes_svg_transforms_and_uses_only_visible_paths() {
        use pm_model::schema::Codec;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Target.svg");
        std::fs::write(
            &file,
            br#"<svg width="100" height="80">
            <g transform="translate(20 30)"><path d="M5 6L7 8Z"/></g>
            <rect width="10" height="10" visibility="hidden"/>
        </svg>"#,
        )
        .unwrap();
        let geometry = morph_geometry(&file).unwrap();
        let wire = crate::data::wire(&geometry.encode());
        assert_eq!(wire["name"], "Target");
        let contours = wire["contours"].as_array().unwrap();
        assert_eq!(contours.len(), 1);
        assert_eq!(contours[0]["points"][0]["x"], -25.);
        assert_eq!(contours[0]["points"][0]["y"], -4.);
    }

    #[test]
    fn maps_clipping_use_visibility_shadow_and_omissions() {
        let svg = parse(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="80">
          <defs>
            <path id="source" d="M0 0H10V10Z"/>
            <clipPath id="clip"><rect width="10" height="10"/></clipPath>
            <filter id="shadow"><feDropShadow dx="3" dy="4" stdDeviation="2"/></filter>
            <filter id="blur"><feGaussianBlur stdDeviation="2"/></filter>
            <pattern id="pattern" width=".5" height=".5"><rect width="1" height="1"/></pattern>
            <mask id="lum"><rect width="20" height="20" fill="white"/></mask>
          </defs>
          <g id="outer" transform="translate(5,7)">
            <g id="inner"><use href="#source" id="copy" x="8"/></g>
            <rect id="cropped" width="20" height="30" clip-path="url(#clip)" filter="url(#shadow)"/>
            <rect id="blurred" width="20" height="30" filter="url(#blur)"/>
            <rect id="hidden" width="12" height="14" visibility="hidden"/>
            <rect id="patterned" width="12" height="14" fill="url(#pattern)" mask="url(#lum)"/>
            <text id="label">Example</text><image id="image" href="external.png"/>
            <animate attributeName="opacity" values="0;1" dur="1s"/>
          </g>
        </svg>"##,
        )
        .unwrap();
        let outer = &svg.layers[0];
        assert_eq!(outer.id.as_deref(), Some("outer"));
        assert_eq!(outer.transform.tx, 5.);
        let Item::Group(children) = &outer.item else {
            panic!("expected outer group")
        };
        let node = |name| children.iter().find(|n| n.name == name).unwrap();
        let Item::Group(inner) = &node("inner").item else {
            panic!("expected inner group")
        };
        let copy = &inner[0];
        assert_eq!(copy.id.as_deref(), Some("copy"));
        assert!(matches!(&copy.item, Item::Group(children) if !children.is_empty()));
        assert!(!node("hidden").visible);
        let cropped = node("cropped");
        assert_eq!(cropped.masks.len(), 1);
        assert_eq!(cropped.masks[0]["shape"], "path");
        assert_eq!(cropped.masks[0]["p"]["feather"]["v"], 0.);
        assert_eq!(cropped.shadow.as_ref().unwrap()["distance"], 5.);
        for term in [
            "Outline the text",
            "Embedded content",
            "SVG animation",
            "Drop Shadow effect",
            "Filter on blurred",
            "Pattern paint",
            "Luminance mask",
        ] {
            assert!(
                svg.notes.iter().any(|note| note.contains(term)),
                "missing {term}: {:?}",
                svg.notes
            );
        }
    }
}
