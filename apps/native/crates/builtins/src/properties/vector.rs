//! Native vector inspector rows, using the same leases and scrubs as Transform.
use super::{Properties, member, node_string};
use pm_kernel::commands::vector::{
    PathEdit, PointEdit, StaggerOrder, VectorCommand, VectorStylePatch,
};
use pm_kernel::{Call, Caller, Command, Request, WriteBody};
use pm_model::schema::{
    Channel, ChannelValue, Codec, FollowPath, GradientStop, MorphDirection, MorphMatching,
    PathGeometry, PathPoint, PointMirroring, Prop, ShapeAnimator, ShapeAnimatorKind, VectorPaint,
    VectorPaintKind, VectorStroke,
};
use pm_model::{Node, NodeKind};
use pm_panel_inspector::vector::{composition_point, mixed, path_keys, path_point, points};
use pm_panel_inspector::{Binding, Inspector, PropertyId};
use serde_json::{Value, json};

const MIRROR: &[(&str, &str)] = &[
    ("none", "None"),
    ("angle", "Angle"),
    ("angleAndLength", "Angle & length"),
];
const GHOSTS: &[(&str, &str)] = &[("off", "Off"), ("previous", "Previous"), ("both", "Both")];
const ALIGN: &[(&str, &str)] = &[
    ("inside", "Inside"),
    ("center", "Center"),
    ("outside", "Outside"),
];
const CAP: &[(&str, &str)] = &[("butt", "Butt"), ("round", "Round"), ("square", "Square")];
const JOIN: &[(&str, &str)] = &[("miter", "Miter"), ("round", "Round"), ("bevel", "Bevel")];
const PAINT: &[(&str, &str)] = &[
    ("solid", "Solid"),
    ("linear", "Linear"),
    ("radial", "Radial"),
];
const DIRECTION: &[(&str, &str)] = &[("clockwise", "Clockwise"), ("counter", "Counter")];
const STAGGER_ORDER: &[(&str, &str)] = &[
    ("layer", "Layer order"),
    ("center", "From centre"),
    ("random", "Random"),
];
const ANIMATORS: &[(&str, &str)] = &[
    ("trim", "Trim path"),
    ("offset", "Offset path"),
    ("wiggle", "Wiggle path"),
    ("roundCorners", "Round corners"),
    ("zigZag", "Zig zag"),
    ("puckerBloat", "Pucker & bloat"),
    ("twist", "Twist"),
    ("repeater", "Repeater"),
];

#[derive(Clone, Copy)]
enum Input {
    Number {
        unit: &'static str,
        step: f64,
        min: Option<f64>,
        max: Option<f64>,
    },
    Choice(&'static [(&'static str, &'static str)]),
    Segments(&'static [(&'static str, &'static str)]),
    Colour,
    Toggle,
}
const fn num(unit: &'static str, step: f64) -> Input {
    Input::Number {
        unit,
        step,
        min: None,
        max: None,
    }
}
const fn bounded(unit: &'static str, step: f64, min: f64, max: f64) -> Input {
    Input::Number {
        unit,
        step,
        min: Some(min),
        max: Some(max),
    }
}
const fn positive(unit: &'static str, step: f64, min: f64) -> Input {
    Input::Number {
        unit,
        step,
        min: Some(min),
        max: None,
    }
}
const PERCENT: Input = bounded("%", 1., 0., 100.);

#[derive(Clone)]
struct PathRead {
    id: String,
    address: String,
    node: Node,
}

fn nodes(node: Option<&Node>) -> &[Node] {
    match node.map(Node::kind) {
        Some(NodeKind::Array(nodes)) => nodes,
        _ => &[],
    }
}

fn record<T: Codec>(node: Option<&Node>) -> Option<T> {
    T::decode(node?.to_value()).ok()
}

fn value<T: Codec>(value: &T) -> Value {
    crate::data::wire(&value.encode())
}

fn path_reads(layer: &Node) -> Vec<PathRead> {
    let mut paths = Vec::new();
    for path in nodes(layer.get("d").and_then(|d| d.get("paths"))) {
        if let Some(id) = path.get("id").and_then(node_string) {
            paths.push(PathRead {
                id: id.into(),
                address: format!("g.{id}"),
                node: path.clone(),
            });
        }
    }
    for mask in nodes(layer.get("masks")) {
        if let Some(id) = mask.get("id").and_then(node_string)
            && let Some(path) = mask.get("path")
            && let Some(path_id) = path.get("id").and_then(node_string)
        {
            paths.push(PathRead {
                id: path_id.into(),
                address: format!("mp.{id}"),
                node: path.clone(),
            });
        }
    }
    paths
}

struct PathContext {
    path: PathRead,
    editing: bool,
    layer_start: f64,
    geometry: Option<PathGeometry>,
    channel: Option<Channel>,
}

impl PathContext {
    fn read(
        properties: &Properties,
        model: &mut Inspector,
        layer: &str,
        time: f64,
    ) -> Option<Self> {
        let node = model.layer_node(layer).ok()?;
        let layer_start = member(node, "from").as_f64().unwrap_or_default();
        let paths = path_reads(node);
        let fact = &properties.vector_edit;
        let editing = (fact["layer"].as_str() == Some(layer))
            .then(|| fact["path"].as_str())
            .flatten()
            .and_then(|id| {
                let address = id.strip_suffix(".path").unwrap_or(id);
                paths.iter().find(|p| p.id == id || p.address == address)
            });
        let path = editing
            .or_else(|| {
                let channel = model.published().selection.channel()?;
                paths.iter().find(|p| {
                    channel
                        .strip_prefix(&p.address)
                        .is_some_and(|suffix| suffix.starts_with('.'))
                })
            })
            .or_else(|| paths.iter().find(|p| p.address.starts_with("g.")))?
            .clone();
        let channel: Option<Channel> = record(path.node.get("p").and_then(|p| p.get("path")));
        let geometry = model
            .binding_state(
                &Binding::Property(PropertyId::new(layer, format!("{}.path", path.address))),
                time,
            )
            .ok()
            .and_then(|state| PathGeometry::decode(state.value).ok())
            .or_else(|| match channel.as_ref()?.v.as_ref()? {
                ChannelValue::Path(geometry) => Some(geometry.clone()),
                _ => None,
            });
        Some(Self {
            path,
            editing: editing.is_some(),
            layer_start,
            geometry,
            channel,
        })
    }

    fn selected_points<'a>(&'a self, fact: &Value) -> Vec<(usize, usize, &'a PathPoint)> {
        let Some(geometry) = &self.geometry else {
            return Vec::new();
        };
        let Some(selected) = fact["points"].as_array() else {
            return Vec::new();
        };
        points(geometry)
            .enumerate()
            .filter_map(|(index, (contour, point))| {
                let id = point.id.as_ref()?.as_str()?;
                selected
                    .iter()
                    .any(|p| {
                        p["contour"].as_u64() == Some(contour as u64)
                            && p["id"].as_str() == Some(id)
                    })
                    .then_some((index, contour, point))
            })
            .collect()
    }

    fn point(&self, reference: &str) -> Option<(usize, usize, &PathPoint)> {
        let (contour, id) = reference.split_once('.')?;
        let contour: usize = contour.parse().ok()?;
        points(self.geometry.as_ref()?)
            .enumerate()
            .find_map(|(index, (stored_contour, point))| {
                (stored_contour == contour
                    && point.id.as_ref().and_then(|id| id.as_str()) == Some(id))
                .then_some((index, stored_contour, point))
            })
    }

    fn selected_contour(&self, fact: &Value) -> usize {
        if self.editing {
            self.selected_points(fact)
                .first()
                .map_or(0, |(_, contour, _)| *contour)
        } else {
            0
        }
    }
}

fn matrix(fact: &Value) -> Option<[f64; 6]> {
    fact["matrix"].as_array().and_then(|items| {
        let items: Vec<_> = items.iter().map(Value::as_f64).collect::<Option<_>>()?;
        items.try_into().ok()
    })
}

fn selected_morph<'a>(
    model: &Inspector,
    layer: &str,
    time: f64,
    context: &'a PathContext,
) -> Option<(
    &'a pm_model::schema::Keyframe,
    &'a pm_model::schema::Keyframe,
)> {
    let selection = &model.published().selection;
    path_keys(context.channel.as_ref()?, time, context.layer_start, |id| {
        selection.key_selected(layer, id)
    })
    .morph
}

fn control(input: Input, binding: Value, value: Value, mixed_value: bool) -> Value {
    match input {
        Input::Number {
            unit,
            step,
            min,
            max,
        } => {
            let mut axis = json!({"binding":binding,"value":value,"step":step,"unit":unit,
                "precision":2,"mixed":mixed_value});
            if let Some(min) = min {
                axis["min"] = json!(min);
            }
            if let Some(max) = max {
                axis["max"] = json!(max);
            }
            json!({"kind":"number","axes":[axis]})
        }
        Input::Choice(items) | Input::Segments(items) => {
            let options: Vec<_> = items
                .iter()
                .map(|(id, label)| {
                    if matches!(input, Input::Segments(_)) {
                        json!({"id":id,"label":label})
                    } else {
                        json!({"v":id,"label":label})
                    }
                })
                .collect();
            json!({"kind":if matches!(input, Input::Segments(_)) {"segmented"} else {"choice"},
                "binding":binding,"options":options,"value":value,"mixed":mixed_value})
        }
        Input::Colour => {
            json!({"kind":"colour","binding":binding,"value":value,"mixed":mixed_value})
        }
        Input::Toggle => {
            json!({"kind":"toggle","binding":binding,"value":value,"mixed":mixed_value})
        }
    }
}

fn action(id: &str, label: &str) -> Value {
    json!({"id":id,"label":label})
}

impl Properties {
    pub(super) fn show_vector_easing(
        &mut self,
        model: &mut Inspector,
        caller: Caller,
        address: &str,
        time: f64,
    ) -> Result<Request, String> {
        let layer = self.vector_layer(model)?;
        let context = PathContext::read(self, model, &layer, time).ok_or("Choose a path")?;
        if address.strip_suffix(".path") != Some(context.path.address.as_str()) {
            return Err("The selected path changed".into());
        }
        let channel = context.channel.ok_or("Add keys to edit Path easing")?;
        let ids: Vec<_> = channel
            .kf
            .into_iter()
            .flatten()
            .filter_map(|key| key.i?.as_str().map(str::to_owned))
            .collect();
        if ids.is_empty() {
            return Err("Add keys to edit Path easing".into());
        }
        let selection = &model.published().selection;
        let selected: Vec<_> = ids
            .iter()
            .filter(|id| selection.key_selected(&layer, id))
            .cloned()
            .collect();
        let keys = if selected.is_empty() { ids } else { selected };
        self.commands.push(("panel:show:easing".into(), vec![]));
        Ok(Request::new(
            caller,
            pm_kernel::SelectionCall::Batch(vec![
                pm_kernel::SelectionCall::LayerKeys(
                    keys.into_iter().map(|id| (layer.clone(), id)).collect(),
                ),
                pm_kernel::SelectionCall::Channel(Some(address.into())),
            ])
            .user(),
        ))
    }

    pub(crate) fn vector_selection(&mut self, selection: &Value) {
        let scope = json!([selection["layer"], selection["path"], selection["points"]]);
        if scope != self.vector_point_scope {
            self.vector_point_scope = scope;
            self.vector_point_generation += 1;
            self.handles.retain(|id, _| {
                !id.starts_with("vector-control.point.")
                    && !id.starts_with("vector-control.path-point.")
            });
        }
        self.vector_edit = selection.clone();
    }

    fn vector_section(&self, id: &str, title: &str, rows: Vec<Value>) -> Value {
        json!({"id":id,"title":title,"collapsed":self.collapsed.get(id).copied().unwrap_or(false),"rows":rows})
    }

    fn vector_field(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        time: f64,
        address: &str,
        label: &str,
        input: Input,
        fallback: Value,
    ) -> Result<Value, String> {
        let binding = Binding::Property(PropertyId::new(layer, address));
        let state = model
            .binding_state(&binding, time)
            .ok()
            .filter(|state| !state.value.is_null());
        if state.is_none() && vector_default_patch(address, &fallback).is_some() {
            self.vector_defaults
                .insert(address.into(), fallback.clone());
        }
        let lease = self.lease(model, address, binding)?;
        let (value, mixed_value, animation) =
            state.map_or((fallback.clone(), false, "static"), |state| {
                let value = crate::data::wire(&state.value);
                (
                    if value.is_null() { fallback } else { value },
                    state.mixed,
                    if state.key_at_playhead {
                        "key-at-playhead"
                    } else if state.animated {
                        "animated"
                    } else {
                        "static"
                    },
                )
            });
        let mut control = control(input, lease, value.clone(), mixed_value);
        if matches!(input, Input::Colour) {
            let hex = self.lease(
                model,
                &format!("{address}#hex"),
                Binding::Property(PropertyId::new(layer, address)),
            )?;
            if self.vector_defaults.contains_key(address) {
                self.vector_defaults
                    .insert(format!("{address}#hex"), value.clone());
            }
            control["hexBinding"] = hex;
            control["hex"] = value;
        }
        Ok(
            json!({"id":address,"label":label,"locked":!model.editable(layer),"animation":animation,"control":control,"keyTrailing":true}),
        )
    }

    fn vector_control(
        &mut self,
        id: &str,
        label: &str,
        input: Input,
        value: Value,
        mixed_value: bool,
        locked: bool,
    ) -> Value {
        let id = format!("vector-control.{id}");
        let lease = if id.starts_with("vector-control.point.") {
            self.point_lease(&id)
        } else {
            self.control_lease(&id)
        };
        json!({"id":id,"label":label,"locked":locked,"control":control(input,lease,value,mixed_value)})
    }

    fn point_lease(&mut self, id: &str) -> Value {
        let h = self
            .handles
            .entry(id.into())
            .or_insert_with(|| format!("{}#{id}#{}", self.key, self.vector_point_generation));
        json!({"handle":h,"channels":[id]})
    }

    pub(super) fn vector_sections(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        time: f64,
    ) -> Result<Vec<Value>, String> {
        if model.selected_layers().len() != 1 {
            return Ok(vec![]);
        }
        let node = model.layer_node(layer).map_err(|e| e.to_string())?.clone();
        let data = node.get("d");
        let kind = node.get("type").and_then(node_string).unwrap_or_default();
        let locked = !model.editable(layer);
        let mut sections = Vec::new();
        if let Some(source) = data.and_then(|d| d.get("svgSource"))
            && let Some(path) = source.get("path").and_then(node_string)
            && let Some(file) = std::path::Path::new(path).file_name()
        {
            let mut section = self.vector_section("vector-source", "Source", vec![]);
            section["vectorSource"] = json!({"fileName":file.to_string_lossy(),"changed":self.svg_changed[layer] == true});
            section["vectorActions"] = json!([
                action("update-svg", "Update from file"),
                action("ungroup", "Ungroup")
            ]);
            section["note"] =
                json!("Updating keeps your keyframes. Shapes are matched by their SVG id.");
            sections.push(section);
        }
        let path = PathContext::read(self, model, layer, time);
        let preset = kind == "shape" && data.and_then(|d| d.get("shape")).is_some();
        if let Some(context) = &path {
            if context.editing {
                sections.push(self.vector_points(context, locked, time));
            }
            sections.push(self.vector_path(model, layer, time, context)?);
            if context.path.address.starts_with("g.") {
                sections.extend(self.vector_style(model, layer, time, context)?);
            }
            if let Some(morph) = self.vector_morph(model, layer, time, context) {
                sections.push(morph);
            }
        } else if preset {
            let mut section = self.vector_section("vector-path", "Path", vec![]);
            section["vectorActions"] = json!([action("edit-path", "Edit path")]);
            sections.push(section);
        }
        if kind == "group" || kind == "shape" && (path.is_some() || preset) {
            sections.push(self.vector_animators(
                model,
                layer,
                time,
                kind == "group",
                path.as_ref(),
            )?);
        }
        if node.get("followPath").is_some() {
            let rows = vec![
                self.vector_field(
                    model,
                    layer,
                    time,
                    "followPath.progress",
                    "Progress",
                    PERCENT,
                    json!(0),
                )?,
                self.vector_field(
                    model,
                    layer,
                    time,
                    "followPath.orient",
                    "Orient to path",
                    Input::Toggle,
                    json!(false),
                )?,
            ];
            let mut section = self.vector_section("vector-follow", "Follow path", rows);
            section["vectorActions"] = json!([action("remove-follow", "Remove")]);
            sections.push(section);
        }
        Ok(sections)
    }

    fn vector_points(&mut self, context: &PathContext, locked: bool, time: f64) -> Value {
        let selected = context.selected_points(&self.vector_edit);
        let total = context
            .geometry
            .as_ref()
            .map_or(0, |value| points(value).count());
        let title = match selected.as_slice() {
            [(index, _, _)] => format!("Point {} of {total}  ·  ⇥", index + 1),
            [] => "Point".into(),
            points => format!("{} points selected", points.len()),
        };
        let mut rows = Vec::new();
        if !selected.is_empty() {
            let at_key = context.channel.as_ref().is_some_and(|channel| {
                path_keys(channel, time, context.layer_start, |_| false)
                    .current
                    .is_some()
            });
            rows.push(self.point_position_row(
                at_key,
                locked,
                "vector-point.position",
                "Position",
                "point",
                &selected,
            ));
        }
        if let Some((mirror, is_mixed)) = mixed(
            selected
                .iter()
                .map(|(_, _, p)| p.mirroring.clone().unwrap_or(PointMirroring::None)),
        ) {
            rows.push(self.vector_control(
                "point.mirroring",
                "Mirroring",
                Input::Segments(MIRROR),
                value(&mirror),
                is_mixed,
                locked,
            ));
        }
        if let Some((radius, is_mixed)) = mixed(
            selected
                .iter()
                .map(|(_, _, p)| p.corner_radius.unwrap_or_default()),
        ) {
            rows.push(self.vector_control(
                "point.cornerRadius",
                "Corner radius",
                positive("px", 1., 0.),
                json!(radius),
                is_mixed,
                locked,
            ));
        }
        self.vector_section("vector-point", &title, rows)
    }

    fn point_position_row(
        &mut self,
        at_key: bool,
        locked: bool,
        id: &str,
        label: &str,
        binding: &str,
        selected: &[(usize, usize, &PathPoint)],
    ) -> Value {
        let coordinates = |matrix, axis: usize| {
            mixed(selected.iter().map(|(_, _, point)| {
                composition_point(
                    matrix,
                    [point.x.unwrap_or_default(), point.y.unwrap_or_default()],
                )[axis]
            }))
        };
        let control = if let Some(matrix) = matrix(&self.vector_edit)
            && let (Some((x, mixed_x)), Some((y, mixed_y))) =
                (coordinates(matrix, 0), coordinates(matrix, 1))
        {
            let disabled = path_point(matrix, [x, y]).is_none();
            let axes = [("x", "X", x, mixed_x), ("y", "Y", y, mixed_y)].map(
                |(id, axis, value, mixed)| json!({
                    "axis":axis,"unit":"px","value":value,"step":1,"precision":2,"mixed":mixed,
                    "disabled":disabled,"binding":self.point_lease(&format!("vector-control.{binding}.{id}")),
                }),
            );
            json!({"kind":"number","axes":axes})
        } else {
            json!({"kind":"status","value":"—"})
        };
        json!({
            "id":id,"label":label,"keyTrailing":true,"pointPosition":true,
            "locked":locked,"animation":if at_key {"key-at-playhead"} else {"static"},
            "control":control,
        })
    }

    fn vector_path(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        time: f64,
        context: &PathContext,
    ) -> Result<Value, String> {
        let id = format!("{}.path", context.path.address);
        let locked = !model.editable(layer);
        let keys = context
            .channel
            .as_ref()
            .map(|channel| path_keys(channel, time, context.layer_start, |_| false));
        let total = keys.as_ref().map_or(0, |keys| keys.keys.len());
        let current = keys.as_ref().and_then(|keys| keys.current);
        let value = if let Some(current) = current {
            format!("Keyframe {} of {total}", current + 1)
        } else if total > 0 {
            format!("{total} keyframe{}", if total == 1 { "" } else { "s" })
        } else {
            "No keys".into()
        };
        self.lease(model, &id, Binding::Property(PropertyId::new(layer, &id)))?;
        let mut nav = json!({});
        if let Some(keys) = keys {
            if let Some(time) = keys.previous {
                nav["previous"] = json!(time);
            }
            if let Some(time) = keys.next {
                nav["next"] = json!(time);
            }
        }
        let path_row = json!({"id":id,"label":"Path","locked":locked, "pathNavigation":nav,
            "animation":if current.is_some() {"key-at-playhead"} else if total > 0 {"animated"} else {"static"},
            "control":{"kind":"status","value":value}});
        let ghosts = self.vector_ghosts[layer].as_str().unwrap_or("off");
        let ghosts = self.vector_control(
            "ghosts",
            "Ghosts",
            Input::Segments(GHOSTS),
            json!(ghosts),
            false,
            false,
        );
        let mut section = self.vector_section("vector-path", "Path", vec![path_row, ghosts]);
        let node = model.layer_node(layer).map_err(|e| e.to_string())?;
        let paths: Vec<_> = path_reads(node)
            .into_iter()
            .filter(|p| p.address.starts_with("g."))
            .collect();
        if paths.len() > 1 {
            section["vectorPathChoices"] = json!(paths.iter().enumerate().map(|(index, path)| {
                let label = path.node.get("name").and_then(node_string).filter(|name| !name.is_empty())
                    .map(str::to_owned).unwrap_or_else(|| format!("Path {}", index + 1));
                json!({"id":format!("path:{}", path.address),"label":label,"checked":path.address == context.path.address})
            }).collect::<Vec<_>>());
        }
        let contour = context.selected_contour(&self.vector_edit);
        let closed = context
            .geometry
            .as_ref()
            .and_then(|g| g.contours.as_ref()?.get(contour)?.closed)
            .or_else(|| {
                context
                    .path
                    .node
                    .get("p")?
                    .get("closed")?
                    .get("v")
                    .map(|n| matches!(n.kind(), NodeKind::Bool(true)))
            })
            .unwrap_or(false);
        let mut actions = vec![
            action(
                if closed { "open" } else { "close" },
                if closed { "Open" } else { "Close" },
            ),
            action("reverse", "Reverse"),
        ];
        if context.path.address.starts_with("g.") {
            actions.push(action("outline", "Outline stroke"));
        }
        if !context.editing {
            actions.insert(0, action("edit-path", "Edit path"));
        }
        if context
            .channel
            .as_ref()
            .and_then(|channel| channel.kf.as_ref())
            .is_some_and(|keys| {
                keys.iter()
                    .filter_map(|key| key.i.as_ref().and_then(|id| id.as_str()))
                    .any(|id| model.published().selection.key_selected(layer, id))
            })
        {
            actions.push(action("morph-picker", "Morph to…"));
        }
        if context.editing
            && let Some(geometry) = &context.geometry
        {
            let id = "vector-path-positions";
            let collapsed = self.collapsed.get(id).copied().unwrap_or(true);
            let mut rows = Vec::new();
            if !collapsed {
                for (index, (contour, point)) in points(geometry).enumerate() {
                    let Some(point_id) = point.id.as_ref().and_then(|id| id.as_str()) else {
                        continue;
                    };
                    let reference = format!("{contour}.{point_id}");
                    rows.push(self.point_position_row(
                        current.is_some(),
                        locked,
                        &format!("vector-path.position.{reference}"),
                        &format!("Point {}", index + 1),
                        &format!("path-point.{reference}"),
                        &[(index, contour, point)],
                    ));
                }
            }
            section["vectorDisclosure"] = self.vector_section(id, "Point positions", rows);
            section["vectorDisclosure"]["collapsed"] = json!(collapsed);
        }
        section["vectorActions"] = json!(actions);
        Ok(section)
    }

    fn vector_style(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        time: f64,
        context: &PathContext,
    ) -> Result<Vec<Value>, String> {
        let address = &context.path.address;
        let locked = !model.editable(layer);
        let set = |key: &str| format!("{address}.{key}");
        let filled = model
            .binding_state(
                &Binding::Property(PropertyId::new(layer, set("fillEnabled"))),
                time,
            )
            .ok()
            .and_then(|state| state.value.as_bool())
            .unwrap_or(true);
        let fill_paint: Option<VectorPaint> = record(context.path.node.get("fillPaint"));
        let stroke_paint: Option<VectorPaint> = record(context.path.node.get("strokePaint"));
        let mut fill = self.vector_section("vector-fill", "Fill", vec![]);
        if filled {
            let mut rows =
                self.paint_rows(model, layer, time, address, "fill", fill_paint.as_ref())?;
            rows.push(self.vector_field(
                model,
                layer,
                time,
                &set("fillRule"),
                "Fill rule",
                Input::Choice(&[("nonzero", "Non-zero"), ("evenodd", "Even-odd")]),
                json!("nonzero"),
            )?);
            fill["rows"] = json!(rows);
        }
        if filled {
            fill["vectorActions"] = json!([action("remove-fill", "Remove fill")]);
        }
        let mut rows =
            self.paint_rows(model, layer, time, address, "stroke", stroke_paint.as_ref())?;
        rows.push(self.vector_field(
            model,
            layer,
            time,
            &set("strokeWidth"),
            "Width",
            positive("px", 0.5, 0.),
            json!(0),
        )?);
        for (field, name, input, fallback) in [
            ("align", "Align", Input::Choice(ALIGN), json!("center")),
            ("cap", "Caps", Input::Segments(CAP), json!("butt")),
            ("join", "Join", Input::Choice(JOIN), json!("miter")),
        ] {
            rows.push(self.vector_field(
                model,
                layer,
                time,
                &set(&format!("strokeStyle.{field}")),
                name,
                input,
                fallback,
            )?);
        }
        if rows
            .last()
            .is_some_and(|row| row["control"]["value"] == "miter")
        {
            rows.push(self.vector_field(
                model,
                layer,
                time,
                &set("strokeStyle.miterLimit"),
                "Miter limit",
                positive("", 0.5, 1.),
                json!(10),
            )?);
        }
        let mut stroke = self.vector_section("vector-stroke", "Stroke", rows);
        let dashes: Option<VectorStroke> = record(context.path.node.get("strokeStyle"));
        let dashes = dashes
            .and_then(|style| style.dash_array)
            .unwrap_or_default();
        let mut dash_rows = Vec::new();
        for (index, field, label) in [(0, "dash", "Dash"), (1, "gap", "Gap")] {
            let value = dashes.get(index).copied().unwrap_or_default();
            dash_rows.push(self.vector_control(
                field,
                label,
                positive("px", 1., 0.),
                json!(value),
                false,
                locked,
            ));
        }
        dash_rows.push(self.vector_field(
            model,
            layer,
            time,
            &set("strokeStyle.dashOffset"),
            "Offset",
            num("px", 1.),
            json!(0),
        )?);
        stroke["vectorDisclosure"] =
            self.vector_section("vector-dashes", "Dashes, arrowheads…", dash_rows);
        stroke["vectorDisclosure"]["collapsed"] =
            json!(self.collapsed.get("vector-dashes").copied().unwrap_or(true));
        Ok(vec![fill, stroke])
    }

    fn paint_rows(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        time: f64,
        path: &str,
        paint: &str,
        styled: Option<&VectorPaint>,
    ) -> Result<Vec<Value>, String> {
        let kind = styled
            .and_then(|paint| paint.kind.clone())
            .unwrap_or(VectorPaintKind::Solid);
        let mut rows = Vec::new();
        let paint_address = format!("{path}.{paint}Paint");
        if kind == VectorPaintKind::Solid {
            let address = if styled.is_some() {
                format!("{paint_address}.color")
            } else {
                format!("{path}.{paint}")
            };
            rows.push(self.vector_field(
                model,
                layer,
                time,
                &address,
                "Color",
                Input::Colour,
                json!("#FFFFFF"),
            )?);
        } else {
            if let Some(stops) = styled.and_then(|paint| paint.stops.as_ref()) {
                if let [start, .., end] = stops.as_slice() {
                    let start = start
                        .color
                        .as_ref()
                        .and_then(|value| value.as_str())
                        .unwrap_or("#FFFFFF");
                    let end = end
                        .color
                        .as_ref()
                        .and_then(|value| value.as_str())
                        .unwrap_or("#FFFFFF");
                    rows.push(
                        json!({"id":format!("{paint_address}.preview"),"label":"Gradient",
                        "control":{"kind":"gradient","start":start,"end":end}}),
                    );
                }
                for (index, stop) in stops.iter().enumerate() {
                    let color = stop
                        .color
                        .as_ref()
                        .map_or("#FFFFFF", |value| value.as_str().unwrap_or("#FFFFFF"));
                    rows.push(self.vector_control(
                        &format!("paint.{paint}.stop.{index}"),
                        &format!("Stop {}", index + 1),
                        Input::Colour,
                        json!(color),
                        false,
                        !model.editable(layer),
                    ));
                }
            }
        }
        let opacity = if styled.is_some() {
            format!("{paint_address}.opacity")
        } else {
            format!("{path}.{paint}Opacity")
        };
        rows.push(self.vector_field(
            model,
            layer,
            time,
            &opacity,
            "Opacity",
            PERCENT,
            json!(100),
        )?);
        rows.push(self.vector_control(
            &format!("paint.{paint}.kind"),
            "Paint",
            Input::Choice(PAINT),
            value(&kind),
            false,
            !model.editable(layer),
        ));
        Ok(rows)
    }

    fn vector_morph(
        &mut self,
        model: &Inspector,
        layer: &str,
        time: f64,
        context: &PathContext,
    ) -> Option<Value> {
        let channel = context.channel.as_ref()?;
        let selection = &model.published().selection;
        let (from, to) = path_keys(channel, time, context.layer_start, |id| {
            selection.key_selected(layer, id)
        })
        .morph?;
        let (Some(ChannelValue::Path(from_shape)), Some(ChannelValue::Path(to_shape))) =
            (&from.v, &to.v)
        else {
            return None;
        };
        let settings = from.morph.as_ref().cloned().unwrap_or_default();
        let locked = !model.editable(layer);
        let from_count = points(from_shape).count();
        let to_count = points(to_shape).count();
        let added = from_count.abs_diff(to_count);
        let mut rows = vec![
            json!({"id":"vector-morph.startPoint","label":"Start point",
                "stepper":"morph.startPoint","locked":locked,
                "control":{"kind":"status","value":format!("{:.0}", settings.start_point.unwrap_or_default() + 1.)}}),
            self.vector_control(
                "morph.direction",
                "Direction",
                Input::Segments(DIRECTION),
                value(&settings.direction.unwrap_or(MorphDirection::Clockwise)),
                false,
                locked,
            ),
            self.vector_control(
                "morph.matching",
                "Matching",
                Input::Segments(&[("auto", "Auto"), ("manual", "Manual")]),
                value(&settings.matching.unwrap_or(MorphMatching::Auto)),
                false,
                locked,
            ),
        ];
        if added > 0 && rows[2]["control"]["value"] == "auto" {
            rows[2]["control"]["options"][0]["label"] =
                json!(format!("Auto · added {added} points"));
        }
        let mut section = self.vector_section("vector-morph", "Morph", rows);
        let from_name = model
            .layer_node(layer)
            .ok()
            .and_then(|layer| layer.get("name"))
            .and_then(node_string)
            .unwrap_or("From");
        section["morph"] = json!({
            "from": thumbnail(from_shape, from_name),
            "to": thumbnail(to_shape, "To"),
        });
        Some(section)
    }

    fn vector_animators(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        time: f64,
        group: bool,
        path: Option<&PathContext>,
    ) -> Result<Value, String> {
        let node = model.layer_node(layer).map_err(|e| e.to_string())?;
        let entries = nodes(node.get("d").and_then(|d| d.get("shapeAnimators"))).to_vec();
        let mut cards = Vec::new();
        let mut added = std::collections::HashSet::new();
        for entry in &entries {
            let (Some(id), Some(kind)) = (
                entry.get("id").and_then(node_string),
                entry.get("kind").and_then(node_string),
            ) else {
                continue;
            };
            let Some((_, label)) = ANIMATORS.iter().find(|(key, _)| *key == kind) else {
                continue;
            };
            added.insert(kind);
            let mut rows = Vec::new();
            for (key, label, input, fallback) in animator_parameters(kind) {
                rows.push(self.vector_field(
                    model,
                    layer,
                    time,
                    &format!("sa.{id}.{key}"),
                    label,
                    input,
                    fallback,
                )?);
            }
            if kind == "repeater" {
                let fields = [format!("sa.{id}.fadeStart"), format!("sa.{id}.fadeEnd")];
                let fade_id = format!("sa.{id}.fade");
                let fade_rows = fields
                    .iter()
                    .map(|id| rows.iter().find(|row| row["id"] == *id))
                    .collect::<Option<Vec<_>>>()
                    .ok_or("Repeater fade fields")?;
                let axes: Vec<_> = fade_rows
                    .iter()
                    .map(|row| row["control"]["axes"][0].clone())
                    .collect();
                let animation = if fade_rows
                    .iter()
                    .all(|row| row["animation"] == "key-at-playhead")
                {
                    "key-at-playhead"
                } else if fade_rows.iter().any(|row| row["animation"] != "static") {
                    "animated"
                } else {
                    "static"
                };
                rows.retain(|row| !fields.iter().any(|id| row["id"] == *id));
                self.row_channels.insert(fade_id.clone(), fields.into());
                rows.push(json!({"id":fade_id,"label":"Fade","animation":animation,
                    "locked":!model.editable(layer),"control":{"kind":"number","axes":axes}}));
            }
            cards.push(json!({"id":id,"name":label,"rows":rows,"live":kind=="wiggle","repeater":kind=="repeater"}));
        }
        let mut menu = vec![];
        if !group {
            menu.push(json!({"header":true,"label":"Change the shape"}));
            for (kind, label) in &ANIMATORS[..7] {
                menu.push(animator_item(kind, label, added.contains(kind)));
            }
            menu.push(json!({"separator":true}));
        }
        menu.push(json!({"header":true,"label":"Copy and move"}));
        if group {
            menu.push(json!({"id":"stagger","label":"Stagger children"}));
        } else {
            menu.push(animator_item(
                "repeater",
                "Repeater",
                added.contains("repeater"),
            ));
            if path.is_some() {
                // Resolve the list only on demand so readouts never walk all layers.
                menu.push(json!({"id":"pick-follow","label":"Follow this path…"}));
            }
        }
        let mut section = self.vector_section("vector-animators", "Animators", vec![]);
        section["vectorMenu"] = json!(menu);
        section["vectorAnimators"] = json!(cards);
        if group && self.vector_stagger_open {
            let locked = !model.editable(layer);
            let rows = vec![
                json!({"id":"stagger.frames","label":"Frames","stepper":"stagger.frames","locked":locked,
                    "control":{"kind":"status","value":self.vector_stagger_frames.to_string()}}),
                self.vector_control(
                    "stagger.order",
                    "Order",
                    Input::Segments(STAGGER_ORDER),
                    json!(self.vector_stagger_order),
                    false,
                    locked,
                ),
                json!({"id":"stagger.seed","label":"Seed","stepper":"stagger.seed","locked":locked || self.vector_stagger_order != "random",
                    "control":{"kind":"status","value":self.vector_stagger_seed.to_string()}}),
            ];
            section["vectorDisclosure"] =
                self.vector_section("vector-stagger", "Stagger children", rows);
            section["vectorDisclosure"]["vectorActions"] =
                json!([action("apply-stagger", "Apply stagger")]);
        }
        Ok(section)
    }
}

fn animator_item(kind: &str, label: &str, added: bool) -> Value {
    json!({"id":format!("add:{kind}"),"label":if added {format!("{label}  ·  added")} else {label.into()},
        "checked":added})
}

fn animator_parameters(kind: &str) -> Vec<(&'static str, &'static str, Input, Value)> {
    match kind {
        "trim" => vec![
            ("start", "Start", PERCENT, json!(0)),
            ("end", "End", PERCENT, json!(100)),
            ("offset", "Offset", num("°", 1.), json!(0)),
            (
                "mode",
                "Mode",
                Input::Choice(&[("together", "Together"), ("individually", "Individually")]),
                json!("together"),
            ),
        ],
        "offset" => vec![
            ("amount", "Amount", num("px", 1.), json!(0)),
            ("join", "Join", Input::Choice(JOIN), json!("miter")),
            (
                "miterLimit",
                "Miter limit",
                positive("", 0.5, 1.),
                json!(10),
            ),
        ],
        "wiggle" => vec![
            ("size", "Size", positive("px", 1., 0.), json!(10)),
            ("detail", "Detail", positive("/100 px", 1., 0.), json!(6)),
            ("speed", "Speed", positive("/s", 0.1, 0.), json!(2)),
            ("correlation", "Correlation", PERCENT, json!(0)),
            ("seed", "Seed", positive("", 1., 0.), json!(0)),
        ],
        "roundCorners" => vec![("radius", "Radius", positive("px", 1., 0.), json!(10))],
        "zigZag" => vec![
            ("size", "Size", positive("px", 1., 0.), json!(10)),
            (
                "ridges",
                "Ridges per segment",
                positive("", 1., 1.),
                json!(3),
            ),
            ("smooth", "Smooth", Input::Toggle, json!(false)),
        ],
        "puckerBloat" => vec![("amount", "Amount", bounded("%", 1., -100., 100.), json!(0))],
        "twist" => vec![
            ("angle", "Angle", num("°", 1.), json!(0)),
            ("centerX", "Centre X", num("px", 1.), json!(0)),
            ("centerY", "Centre Y", num("px", 1.), json!(0)),
        ],
        "repeater" => vec![
            ("copies", "Copies", positive("", 1., 1.), json!(3)),
            ("x", "Offset X", num("px", 1.), json!(30)),
            ("y", "Offset Y", num("px", 1.), json!(0)),
            ("rotation", "Offset rotation", num("°", 1.), json!(0)),
            ("scale", "Offset scale", positive("%", 1., 0.), json!(100)),
            ("fadeStart", "Fade start", PERCENT, json!(100)),
            ("fadeEnd", "Fade end", PERCENT, json!(100)),
            ("delayFrames", "Delay", num("fr", 1.), json!(0)),
        ],
        _ => vec![],
    }
}

fn thumbnail(geometry: &PathGeometry, name: &str) -> Value {
    let contours: Vec<_> = geometry
        .contours
        .iter()
        .flatten()
        .map(|contour| {
            let points: Vec<_> = contour
                .points
                .iter()
                .flatten()
                .map(|p| {
                    [
                        p.x.unwrap_or_default(),
                        p.y.unwrap_or_default(),
                        p.in_x.unwrap_or_default(),
                        p.in_y.unwrap_or_default(),
                        p.out_x.unwrap_or_default(),
                        p.out_y.unwrap_or_default(),
                    ]
                })
                .collect();
            json!({"closed":contour.closed.unwrap_or(false),"points":points})
        })
        .collect();
    let encoded = geometry.encode();
    let name = encoded
        .get("name")
        .and_then(pm_model::Value::as_str)
        .unwrap_or(name);
    json!({"name":name,"points":points(geometry).count(),"contours":contours})
}

fn transaction(model: &Inspector, caller: Caller, command: impl Into<Command>) -> Request {
    Request::new(
        caller,
        Call::Transact {
            label: None,
            expected_revision: Some(model.revision()),
            body: WriteBody::Commands(vec![command.into()]),
        },
    )
    .with_document(model.document_id())
}

fn vector_default_patch(address: &str, proposed: &Value) -> Option<(String, VectorStylePatch)> {
    let address = address.strip_suffix("#hex").unwrap_or(address);
    let (id, field) = address.strip_prefix("g.")?.split_once('.')?;
    let decode = || crate::data::model(proposed).ok();
    let mut patch = VectorStylePatch::default();
    if let Some(field) = field.strip_prefix("strokeStyle.") {
        let mut style = VectorStroke::default();
        match field {
            "cap" => style.cap = Some(Prop::Static(proposed.as_str()?.into())),
            "join" => style.join = Some(Prop::Static(proposed.as_str()?.into())),
            "align" => style.align = Some(Prop::Static(proposed.as_str()?.into())),
            "dashOffset" => style.dash_offset = Some(Prop::Static(proposed.as_f64()?)),
            "miterLimit" => style.miter_limit = Some(Prop::Static(proposed.as_f64()?)),
            _ => return None,
        }
        patch.stroke_style = Some(style);
    } else if field == "fillRule" {
        patch.fill_rule = Some(pm_model::schema::VectorFillRule::decode(decode()?).ok()?);
    } else if let Some((record, field)) = field.split_once('.') {
        let mut paint = VectorPaint::default();
        match field {
            "color" => paint.color = Some(Prop::Static(proposed.as_str()?.into())),
            "opacity" => paint.opacity = Some(Prop::Static(proposed.as_f64()?)),
            _ => return None,
        }
        match record {
            "fillPaint" => patch.fill_paint = Some(paint),
            "strokePaint" => patch.stroke_paint = Some(paint),
            _ => return None,
        }
    } else {
        return None;
    }
    Some((id.into(), patch))
}

impl Properties {
    pub(super) fn key_legacy_vector_path(
        &self,
        model: &mut Inspector,
        caller: Caller,
        address: &str,
        time: f64,
    ) -> Result<Option<Request>, String> {
        let Some(layer_id) = model.primary().map(str::to_owned) else {
            return Ok(None);
        };
        let Some(context) = PathContext::read(self, model, &layer_id, time) else {
            return Ok(None);
        };
        if context.channel.is_some() || address.strip_suffix(".path") != Some(&context.path.address)
        {
            return Ok(None);
        }
        self.vector_layer(model)?;
        Ok(Some(transaction(
            model,
            caller,
            VectorCommand::EditPath {
                layer_id,
                path_id: context.path.id,
                time,
                edit: PathEdit::Key,
            },
        )))
    }

    pub(super) fn write_vector_default(
        &self,
        model: &Inspector,
        caller: Caller,
        address: &str,
        value: pm_model::Value,
        time: f64,
    ) -> Result<Request, String> {
        let layer_id = self.vector_layer(model)?;
        let (path, patch) = vector_default_patch(address, &crate::data::wire(&value))
            .ok_or("Invalid vector style value")?;
        Ok(transaction(
            model,
            caller,
            VectorCommand::SetStyle {
                layer_id,
                path_id: Some(path),
                time,
                patch,
            },
        ))
    }

    pub(super) fn key_vector_default(
        &self,
        model: &Inspector,
        caller: Caller,
        address: &str,
        default: &Value,
        time: f64,
    ) -> Result<Request, String> {
        let layer_id = self.vector_layer(model)?;
        let (path, patch) =
            vector_default_patch(address, default).ok_or("Invalid vector style field")?;
        let commands = vec![
            VectorCommand::SetStyle {
                layer_id: layer_id.clone(),
                path_id: Some(path),
                time,
                patch,
            }
            .into(),
            pm_kernel::KeyframeCommand::Add {
                layer_id,
                channel: address.into(),
                time,
                key_id: pm_kernel::new_id("kf"),
                value: Some(crate::data::model(default)?),
            }
            .into(),
        ];
        Ok(Request::new(
            caller,
            Call::Transact {
                label: Some("Add Keyframe".into()),
                expected_revision: Some(model.revision()),
                body: WriteBody::Commands(commands),
            },
        )
        .with_document(model.document_id()))
    }

    pub(super) fn key_vector_points(
        &self,
        model: &mut Inspector,
        caller: Caller,
        time: f64,
        point: Option<&str>,
    ) -> Result<Request, String> {
        let layer_id = self.vector_layer(model)?;
        let context = PathContext::read(self, model, &layer_id, time).ok_or("Choose a path")?;
        let empty = if let Some(point) = point {
            context.point(point).is_none()
        } else {
            context.selected_points(&self.vector_edit).is_empty()
        };
        if !context.editing || empty || !model.editable(&layer_id) {
            return Err("Select editable points to key their position".into());
        }
        Ok(transaction(
            model,
            caller,
            VectorCommand::EditPath {
                layer_id,
                path_id: context.path.id,
                time,
                edit: PathEdit::Key,
            },
        ))
    }

    pub(super) fn vector_layer(&self, model: &Inspector) -> Result<String, String> {
        let [layer] = model.selected_layers() else {
            return Err("Select one layer".into());
        };
        if self.selection != model.selected_layers()
            || self.document != Some(model.document_id())
            || model.published().selection.layers() != model.selected_layers()
        {
            return Err("The layer selection changed".into());
        }
        Ok(layer.clone())
    }

    pub(super) fn vector_intent(
        &mut self,
        model: &mut Inspector,
        caller: Caller,
        intent: &Value,
        time: f64,
    ) -> Result<Option<Request>, String> {
        let layer_id = self.vector_layer(model)?;
        let action = intent["action"].as_str().ok_or("Choose a vector action")?;
        let value = &intent["value"];
        if action == "seek" {
            let time = value.as_f64().ok_or("Invalid Path key time")?;
            self.commands
                .push(("vector.seek".into(), vec![json!(time)]));
            return Ok(None);
        }
        if !model.editable(&layer_id) {
            return Err("Unlock the layer before editing the path".into());
        }
        let node = model
            .layer_node(&layer_id)
            .map_err(|e| e.to_string())?
            .clone();
        let kind = node.get("type").and_then(node_string).unwrap_or_default();
        let is_group = kind == "group";
        if action == "update-svg"
            && is_group
            && node.get("d").and_then(|d| d.get("svgSource")).is_some()
        {
            self.commands
                .push(("vector.updateSvg".into(), vec![json!(layer_id)]));
            return Ok(None);
        }
        if action == "ungroup" && is_group {
            return Ok(Some(transaction(
                model,
                caller,
                pm_kernel::GroupCommand::Ungroup {
                    group_ids: vec![layer_id],
                    time,
                },
            )));
        }
        if action == "menu" && value == "stagger" && is_group {
            self.vector_stagger_open = true;
            self.collapsed.insert("vector-stagger".into(), false);
            return Ok(None);
        }
        if action == "menu" && value == "pick-follow" && kind == "shape" {
            let root = model.published().snapshot.root().ok_or("Open a project")?;
            let loc = pm_kernel::model::find_layer(root, &layer_id).ok_or("Choose a shape path")?;
            let mut rows = vec![json!({"header":true,"label":"Choose a layer to follow"})];
            rows.extend(
                pm_kernel::model::list_layers(root, loc.comp_id.as_deref())
                    .into_iter()
                    .filter(|layer| {
                        layer.id != layer_id
                            && !layer.effectively_locked
                            && !matches!(
                                layer.kind.as_str(),
                                "audio" | "group" | "camera" | "light"
                            )
                    })
                    .map(|layer| json!({"id":format!("follow:{}", layer.id),"label":layer.name})),
            );
            if rows.len() == 1 {
                rows.push(json!({"disabled":true,"label":"No available layers"}));
            }
            self.vector_picker = Some(rows);
            return Ok(None);
        }
        if action == "menu"
            && let Some(address) = value.as_str().and_then(|value| value.strip_prefix("path:"))
        {
            if !path_reads(&node).iter().any(|path| path.address == address) {
                return Err("The selected path was removed".into());
            }
            return Ok(Some(Request::new(
                caller,
                pm_kernel::SelectionCall::Channel(Some(format!("{address}.path"))).user(),
            )));
        }
        if let Some((field, amount)) = action.strip_prefix("stagger.").zip(value.as_i64()) {
            if is_group && self.vector_stagger_open {
                match field {
                    "frames" => {
                        self.vector_stagger_frames = self
                            .vector_stagger_frames
                            .saturating_add(amount.clamp(-10, 10) as i32)
                    }
                    "seed" => {
                        self.vector_stagger_seed = self
                            .vector_stagger_seed
                            .saturating_add_signed(amount.clamp(-10, 10))
                    }
                    _ => return Err("Unknown Stagger option".into()),
                }
                return Ok(None);
            }
        }
        if action == "apply-stagger" && is_group && self.vector_stagger_open {
            let order = match self.vector_stagger_order.as_str() {
                "center" => StaggerOrder::FromCenter,
                "random" => StaggerOrder::Random {
                    seed: self.vector_stagger_seed,
                },
                _ => StaggerOrder::Layer,
            };
            return Ok(Some(transaction(
                model,
                caller,
                VectorCommand::StaggerChildren {
                    layer_id,
                    frames: self.vector_stagger_frames,
                    order,
                },
            )));
        }
        if action == "remove-follow" && node.get("followPath").is_some() {
            return Ok(Some(transaction(
                model,
                caller,
                VectorCommand::SetFollow {
                    layer_id,
                    binding: None,
                },
            )));
        }
        let path = PathContext::read(self, model, &layer_id, time);
        if action == "edit-path" && kind == "shape" && path.is_none() {
            self.commands.push(("vector.enter".into(), vec![]));
            return Ok(None);
        }
        let command = match action {
            "morph.startPoint" => {
                let context = path.ok_or("Choose a path")?;
                let (from, to) = selected_morph(model, &layer_id, time, &context)
                    .ok_or("Select a morph pair")?;
                let Some(ChannelValue::Path(shape)) = to.v.as_ref() else {
                    return Err("Invalid morph geometry".into());
                };
                let count = points(shape).count().max(1) as f64;
                let mut morph = from.morph.clone().unwrap_or_default();
                let step = value.as_i64().ok_or("Choose a step")?.clamp(-10, 10) as f64;
                morph.start_point =
                    Some((morph.start_point.unwrap_or_default() + step).rem_euclid(count));
                VectorCommand::EditPath {
                    layer_id,
                    path_id: context.path.id.clone(),
                    time: context.layer_start + from.t.unwrap_or_default(),
                    edit: PathEdit::SetMorph { morph },
                }
            }
            "menu" => {
                let choice = value.as_str().ok_or("Choose an animator")?;
                if let Some(new_kind) = choice.strip_prefix("add:")
                    && kind == "shape"
                {
                    let kind = ShapeAnimatorKind::decode(new_kind.into())
                        .map_err(|_| "Unknown animator")?;
                    VectorCommand::AddAnimator {
                        layer_id,
                        animator: ShapeAnimator {
                            id: Some(pm_kernel::new_id("sa").into()),
                            kind: Some(kind),
                            ..Default::default()
                        },
                    }
                } else if let Some(follower) = choice.strip_prefix("follow:") {
                    let path = path
                        .filter(|p| p.path.address.starts_with("g."))
                        .ok_or("Choose a shape path")?;
                    VectorCommand::SetFollow {
                        layer_id: follower.into(),
                        binding: Some(FollowPath {
                            layer_id: Some(layer_id.into()),
                            path_id: Some(path.path.id.into()),
                            progress: Some(Prop::Static(0.)),
                            orient: Some(Prop::Static(false)),
                            ..Default::default()
                        }),
                    }
                } else {
                    return Err("Unknown animator choice".into());
                }
            }
            "remove-animator" => VectorCommand::RemoveAnimator {
                layer_id,
                animator_id: value.as_str().ok_or("Choose an animator")?.into(),
            },
            "reorder-animator" => VectorCommand::ReorderAnimator {
                layer_id,
                animator_id: value["id"].as_str().ok_or("Choose an animator")?.into(),
                index: value["to"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or("Invalid stack position")?,
            },
            "edit-path" | "morph-picker" => {
                let context = path.ok_or("Choose a path")?;
                let name = if action == "edit-path" {
                    "vector.enter"
                } else {
                    "vector.morphMenu"
                };
                self.commands
                    .push((name.into(), vec![json!(context.path.id)]));
                return Ok(None);
            }
            "add-fill" | "remove-fill" => {
                let context = path.ok_or("Choose a path")?;
                VectorCommand::SetStyle {
                    layer_id,
                    path_id: Some(context.path.id),
                    time,
                    patch: VectorStylePatch {
                        fill_enabled: Some(action == "add-fill"),
                        ..Default::default()
                    },
                }
            }
            "close" | "open" | "reverse" | "outline" => {
                let context = path.ok_or("Choose a path")?;
                let edit = match action {
                    "close" | "open" => PathEdit::SetClosed {
                        contour: context.selected_contour(&self.vector_edit),
                        closed: action == "close",
                    },
                    "reverse" => PathEdit::Reverse,
                    _ => PathEdit::OutlineStroke,
                };
                VectorCommand::EditPath {
                    layer_id,
                    path_id: context.path.id,
                    time,
                    edit,
                }
            }
            _ => return Err("Unknown vector action".into()),
        };
        Ok(Some(transaction(model, caller, command)))
    }

    pub(super) fn vector_view_value(
        &mut self,
        model: &Inspector,
        row: &str,
        value: &Value,
    ) -> Result<Option<Option<Request>>, String> {
        match row {
            "vector-control.ghosts" => {
                let layer = self.vector_layer(model)?;
                let mode = value
                    .as_str()
                    .filter(|mode| GHOSTS.iter().any(|(id, _)| id == mode))
                    .ok_or("Unknown ghost mode")?;
                self.commands
                    .push(("vector.setGhosts".into(), vec![json!(layer), json!(mode)]));
            }
            "vector-control.stagger.order" => {
                self.vector_layer(model)?;
                self.vector_stagger_order = value
                    .as_str()
                    .filter(|order| STAGGER_ORDER.iter().any(|(id, _)| id == order))
                    .ok_or("Unknown stagger order")?
                    .into();
            }
            _ => return Ok(None),
        }
        Ok(Some(None))
    }

    pub(super) fn vector_write(
        &self,
        model: &mut Inspector,
        caller: Caller,
        control: &str,
        proposed: pm_model::Value,
        time: f64,
    ) -> Result<Request, String> {
        let layer_id = self.vector_layer(model)?;
        if !model.editable(&layer_id) {
            return Err("Unlock the layer before editing the path".into());
        }
        let context = PathContext::read(self, model, &layer_id, time).ok_or("Choose a path")?;
        let path_id = context.path.id.clone();
        let number = || {
            proposed
                .as_f64()
                .filter(|v| v.is_finite())
                .ok_or("Enter a number")
        };
        let direct = control
            .strip_prefix("path-point.")
            .and_then(|row| row.rsplit_once('.'));
        let point_field = control
            .strip_prefix("point.")
            .map(|field| (None, field))
            .or_else(|| direct.map(|(reference, field)| (Some(reference), field)));
        let command = if let Some((reference, field)) = point_field {
            if !context.editing {
                return Err("Enter Edit points first".into());
            }
            let selected = match reference {
                Some(reference) => context.point(reference).into_iter().collect(),
                None => context.selected_points(&self.vector_edit),
            };
            let matrix = matrix(&self.vector_edit);
            let mut edits = Vec::new();
            for (_, contour, point) in selected {
                let point_id = point
                    .id
                    .as_ref()
                    .and_then(|id| id.as_str())
                    .ok_or("Invalid point")?
                    .to_owned();
                let mut patch = PathPoint::default();
                match field {
                    "x" | "y" => {
                        let matrix = matrix.ok_or("The point position is not available yet")?;
                        let mut composition = composition_point(
                            matrix,
                            [point.x.unwrap_or_default(), point.y.unwrap_or_default()],
                        );
                        composition[usize::from(field == "y")] = number()?;
                        let [x, y] = path_point(matrix, composition)
                            .ok_or("The path transform cannot be inverted")?;
                        patch.x = Some(x);
                        patch.y = Some(y);
                    }
                    "mirroring" => {
                        patch.mirroring = Some(
                            PointMirroring::decode(proposed.clone())
                                .map_err(|_| "Invalid mirror mode")?,
                        )
                    }
                    "cornerRadius" => patch.corner_radius = Some(number()?.max(0.)),
                    _ => return Err("Unknown point property".into()),
                }
                edits.push(PointEdit {
                    contour,
                    point_id,
                    patch,
                });
            }
            if edits.is_empty() {
                return Err("Select one or more points".into());
            }
            VectorCommand::EditPath {
                layer_id,
                path_id,
                time,
                edit: PathEdit::EditPoints(edits),
            }
        } else if let Some(field) = control.strip_prefix("morph.") {
            let channel = context.channel.as_ref().ok_or("Select a morph key")?;
            let selection = &model.published().selection;
            let (from, _) = path_keys(channel, time, context.layer_start, |id| {
                selection.key_selected(&layer_id, id)
            })
            .morph
            .ok_or("Select a morph pair")?;
            let mut morph = from.morph.clone().unwrap_or_default();
            match field {
                "direction" => {
                    morph.direction =
                        Some(MorphDirection::decode(proposed).map_err(|_| "Invalid direction")?)
                }
                "matching" => {
                    morph.matching =
                        Some(MorphMatching::decode(proposed).map_err(|_| "Invalid matching")?)
                }
                _ => return Err("Unknown morph property".into()),
            }
            VectorCommand::EditPath {
                layer_id,
                path_id,
                time: context.layer_start + from.t.unwrap_or_default(),
                edit: PathEdit::SetMorph { morph },
            }
        } else if matches!(control, "dash" | "gap") {
            let mut dashes = record::<VectorStroke>(context.path.node.get("strokeStyle"))
                .and_then(|style| style.dash_array)
                .unwrap_or_default();
            if dashes.len() < 2 {
                dashes.resize(2, 0.);
            }
            dashes[usize::from(control == "gap")] = number()?.max(0.);
            let patch = VectorStylePatch {
                stroke_style: Some(VectorStroke {
                    dash_array: Some(dashes),
                    ..Default::default()
                }),
                ..Default::default()
            };
            VectorCommand::SetStyle {
                layer_id,
                path_id: Some(path_id),
                time,
                patch,
            }
        } else if let Some((paint, field)) = control
            .strip_prefix("paint.")
            .and_then(|field| field.split_once('.'))
        {
            let storage = match paint {
                "fill" => "fillPaint",
                "stroke" => "strokePaint",
                _ => return Err("Unknown paint".into()),
            };
            let old = record::<VectorPaint>(context.path.node.get(storage));
            let patch = if field == "kind" {
                let kind = VectorPaintKind::decode(proposed).map_err(|_| "Unknown paint style")?;
                let color_address = format!(
                    "{}.{}",
                    context.path.address,
                    if old.is_some() {
                        if paint == "fill" {
                            "fillPaint.color"
                        } else {
                            "strokePaint.color"
                        }
                    } else {
                        paint
                    }
                );
                let previous = model
                    .binding_state(
                        &Binding::Property(PropertyId::new(&layer_id, color_address)),
                        time,
                    )
                    .ok()
                    .and_then(|state| state.value.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "#FFFFFF".into());
                default_paint(old.as_ref(), kind, &previous, context.geometry.as_ref())
            } else if let Some(index) = field
                .strip_prefix("stop.")
                .and_then(|index| index.parse::<usize>().ok())
            {
                let mut stops = old
                    .and_then(|paint| paint.stops)
                    .ok_or("Choose a gradient")?;
                let color = proposed.as_str().ok_or("Enter a colour")?;
                stops
                    .get_mut(index)
                    .ok_or("This gradient stop was removed")?
                    .color = Some(color.into());
                VectorPaint {
                    stops: Some(stops),
                    ..Default::default()
                }
            } else {
                return Err("Unknown colour control".into());
            };
            let patch = if paint == "fill" {
                VectorStylePatch {
                    fill_paint: Some(patch),
                    ..Default::default()
                }
            } else {
                VectorStylePatch {
                    stroke_paint: Some(patch),
                    ..Default::default()
                }
            };
            VectorCommand::SetStyle {
                layer_id,
                path_id: Some(path_id),
                time,
                patch,
            }
        } else {
            return Err("Unknown vector binding".into());
        };
        Ok(transaction(model, caller, command))
    }
}

fn default_paint(
    old: Option<&VectorPaint>,
    kind: VectorPaintKind,
    color: &str,
    geometry: Option<&PathGeometry>,
) -> VectorPaint {
    let mut paint = VectorPaint {
        kind: Some(kind.clone()),
        ..Default::default()
    };
    if kind == VectorPaintKind::Solid {
        let color = old
            .and_then(|p| p.stops.as_ref()?.first()?.color.as_ref())
            .cloned()
            .unwrap_or_else(|| color.into());
        paint.color = Some(Prop::Static(color));
    } else if old
        .and_then(|p| p.stops.as_ref())
        .is_none_or(|stops| stops.len() < 2)
    {
        let stops = [(0., color), (1., "#000000")].map(|(position, color)| GradientStop {
            position: Some(position),
            color: Some(color.into()),
            opacity: Some(100.),
            ..Default::default()
        });
        paint.stops = Some(stops.into());
    }
    if kind != VectorPaintKind::Solid {
        let mut min = [0., 0.];
        let mut max = [100., 100.];
        if let Some(geometry) = geometry {
            let mut iter =
                points(geometry).map(|(_, p)| [p.x.unwrap_or_default(), p.y.unwrap_or_default()]);
            if let Some(start) = iter.next() {
                min = start;
                max = start;
                for xy in iter {
                    for axis in 0..2 {
                        min[axis] = min[axis].min(xy[axis]);
                        max[axis] = max[axis].max(xy[axis]);
                    }
                }
            }
        }
        let y = (min[1] + max[1]) / 2.;
        let (x1, y1) = if kind == VectorPaintKind::Radial {
            ((min[0] + max[0]) / 2., y)
        } else {
            (min[0], y)
        };
        if old.and_then(|p| p.kind.as_ref()) != Some(&kind) {
            paint.x1 = Some(Prop::Static(x1));
            paint.y1 = Some(Prop::Static(y1));
        }
        if kind == VectorPaintKind::Radial && old.is_none_or(|p| p.radius.is_none()) {
            paint.radius = Some(Prop::Static(
                ((max[0] - min[0]).max(max[1] - min[1]) / 2.).max(1.),
            ));
        } else if kind == VectorPaintKind::Linear && old.is_none_or(|p| p.x2.is_none()) {
            paint.x2 = Some(Prop::Static(max[0].max(min[0] + 1.)));
            paint.y2 = Some(Prop::Static(y));
        }
    }
    paint
}
