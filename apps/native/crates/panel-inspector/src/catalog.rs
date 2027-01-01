//! Semantic field availability from the shipped panel. No labels, ordering
//! contracts for native layout, widget selection, or visual defaults are added.
use crate::input::NumericSpec;
use crate::view::{node_array, node_text, text};
use crate::{Binding, Inspector, InspectorError, PropertyId};
#[derive(Clone, Debug, PartialEq)]
pub enum FieldType {
    Number(NumericSpec),
    Boolean,
    Text,
    Choice,
    Color,
    Fill,
    Font,
    Opaque,
}
/// One parameter of a contributed layer type (`api.layers.register`), stored
/// as the animatable `x.<key>` channel in the layer's `d.params`, as main's
/// `ExtensionLayerParams` shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerParam {
    pub key: String,
    pub label: String,
    pub kind: FieldType,
    /// Its options as the definition gives them (a parameter with options is a
    /// choice whatever its type, as on main).
    pub options: Vec<crate::Value>,
    /// What Reset returns it to: `def`, or for a number with `defaultFrom`
    /// the layer's width or height times `factor` (main's `effectParameterDefault`).
    pub default: Option<crate::Value>,
    pub default_from: Option<(bool, f64)>,
}
/// Inspector row metadata for a layer/content field (`None` for fields that
/// are exposed structurally without a generic property row, e.g. `content.asset`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldRow {
    pub id: &'static str,
    pub label: &'static str,
    pub unit: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FieldDescriptor {
    pub binding: Binding,
    pub kind: FieldType,
    pub animatable: bool,
    pub row: Option<FieldRow>,
}

fn content_row(kind: &str, field: &str) -> Option<FieldRow> {
    let (id, label, unit) = match field {
        "text" => ("content.text", "Text", ""),
        "font" => ("content.font", "Font", ""),
        "weight" => ("content.weight", "Weight", ""),
        "italic" => ("content.italic", "Italic", ""),
        "align" => ("content.align", "Align", ""),
        "size" => ("content.size", "Size", "px"),
        "tracking" => ("content.tracking", "Tracking", "px"),
        "leading" => ("content.leading", "Leading", ""),
        "color" => (
            "content.color",
            if kind == "text" || kind == "audio" {
                "Color"
            } else {
                "Fill"
            },
            "",
        ),
        "w" => ("content.w", "Width", "px"),
        "h" => ("content.h", "Height", "px"),
        "shape" => ("content.shape", "Shape", ""),
        "radius" => ("content.radius", "Corner Radius", "px"),
        "radiusTL" => ("content.radiusTL", "Top Left", "px"),
        "radiusTR" => ("content.radiusTR", "Top Right", "px"),
        "radiusBL" => ("content.radiusBL", "Bottom Left", "px"),
        "radiusBR" => ("content.radiusBR", "Bottom Right", "px"),
        "smoothing" => ("content.smoothing", "Corner Smoothing", "%"),
        "independentCorners" => ("content.independentCorners", "Independent Corners", ""),
        "stroke" => ("content.stroke", "Stroke", "px"),
        "strokeColor" => ("content.strokeColor", "Stroke Color", ""),
        "points" => ("content.points", "Points", ""),
        "fit" => ("content.fit", "Fit in Box", ""),
        "trim" => ("content.trim", "Trim Start", "s"),
        "speed" => ("content.speed", "Speed", ""),
        "timeRemap" => ("content.timeRemap", "Time Remap", ""),
        "sourceTime" => ("content.sourceTime", "Source Time", "s"),
        "gain" => ("content.gain", "Gain", ""),
        "fadeIn" => ("content.fadeIn", "Fade In", "s"),
        "fadeOut" => ("content.fadeOut", "Fade Out", "s"),
        "audioMuted" => ("content.audioMuted", "Mute Audio", ""),
        "audioGain" => ("content.audioGain", "Gain", ""),
        _ => return None,
    };
    Some(FieldRow { id, label, unit })
}

fn layer_row(field: &str) -> Option<FieldRow> {
    let (id, label) = match field {
        "parent" => ("layer.parent", "Parent"),
        "matteSource" => ("layer.matteSource", "Track Matte"),
        "threeD" => ("layer.threeD", "3D"),
        "continuousRaster" => ("layer.continuousRaster", "Rasterize"),
        "solo" => ("layer.solo", "Solo"),
        "visible" => ("layer.visible", "Visible"),
        "color" => ("layer.color", "Label Color"),
        _ => return None,
    };
    Some(FieldRow { id, label, unit: "" })
}

fn layer_property_row(field: &str) -> Option<FieldRow> {
    let (id, label) = match field {
        "blend" => ("layer.blend", "Blend Mode"),
        "mblur" => ("layer.mblur", "Motion Blur"),
        "matteMode" => ("layer.matteMode", "Matte Mode"),
        _ => return None,
    };
    Some(FieldRow { id, label, unit: "" })
}
impl Inspector {
    pub fn fields(&self) -> Result<Vec<FieldDescriptor>, InspectorError> {
        let mut out = Vec::new();
        if self.composition_mode() {
            for (field, step, min) in [
                ("width", 2.0, Some(16.0)),
                ("height", 2.0, Some(16.0)),
                ("duration", 0.5, None),
                ("fps", 1.0, None),
            ] {
                out.push(FieldDescriptor {
                    binding: Binding::Composition(field.into()),
                    kind: FieldType::Number(NumericSpec {
                        step,
                        min,
                        ..Default::default()
                    }),
                    animatable: false,
                    row: None,
                });
            }
            out.push(FieldDescriptor {
                binding: Binding::Composition("backgroundFill".into()),
                kind: FieldType::Fill,
                animatable: false,
                row: None,
            });
            let params = self.composition_field("params");
            if let Some(params) = params.as_object() {
                for (name, param) in params.iter() {
                    if text(param, "label").is_empty() && text(param, "name").is_empty() {
                        continue;
                    }
                    let kind = match text(param, "control") {
                        "color" => FieldType::Color,
                        "toggle" => FieldType::Boolean,
                        "select" => FieldType::Choice,
                        _ => FieldType::Number(NumericSpec {
                            step: match (
                                param.get("min").and_then(|v| v.as_f64()),
                                param.get("max").and_then(|v| v.as_f64()),
                            ) {
                                (Some(a), Some(b)) if a != b => (b - a) / 200.0,
                                _ => 0.01,
                            },
                            min: param.get("min").and_then(|v| v.as_f64()),
                            max: param.get("max").and_then(|v| v.as_f64()),
                            ..Default::default()
                        }),
                    };
                    out.push(FieldDescriptor {
                        binding: Binding::SceneParameter(name.to_string_lossy()),
                        kind,
                        animatable: false,
                        row: None,
                    });
                }
            }
            return Ok(out);
        }
        self.fields_for_layer(self.primary().expect("selected"))
    }
    /// Timeline rows may show an unselected layer. Metadata must describe that
    /// row, without changing the user's selection to inspect it.
    pub fn fields_for_layer(&self, id: &str) -> Result<Vec<FieldDescriptor>, InspectorError> {
        let mut out = Vec::new();
        let layer = self.layer_node(id)?;
        let kind = node_text(layer, "type");
        let d = layer.get("d");
        let mut content = |field: &str, field_kind: FieldType| {
            let animatable = pm_eval::address::can_animate_content(layer, field.as_bytes());
            out.push(FieldDescriptor {
                binding: Binding::Content {
                    layer: id.into(),
                    field: field.into(),
                },
                kind: field_kind,
                animatable,
                row: content_row(kind, field),
            });
        };
        let number = |step, min, max| {
            FieldType::Number(NumericSpec {
                step,
                min,
                max,
                ..Default::default()
            })
        };
        // Time remapping (`RetimingSection.svelte`): shown once a video or
        // pre-comp layer has a source time channel.
        let remapped = d.is_some_and(|d| d.get("sourceTime").is_some());
        match kind {
            "text" => {
                for (field, kind) in [
                    ("text", FieldType::Text),
                    ("font", FieldType::Font),
                    ("weight", FieldType::Choice),
                    ("italic", FieldType::Boolean),
                    ("size", number(1.0, Some(4.0), None)),
                    ("tracking", number(0.5, None, None)),
                    ("leading", number(0.02, None, None)),
                    ("align", FieldType::Choice),
                    ("color", FieldType::Color),
                    ("stroke", number(0.5, Some(0.0), None)),
                    ("strokeColor", FieldType::Color),
                ] {
                    content(field, kind);
                }
            }
            "solid" | "shape" | "null"
                if d.is_none_or(|d| node_array(d.get("paths")).is_empty()) =>
            {
                content("color", FieldType::Color);
                if kind == "shape" {
                    content("shape", FieldType::Choice);
                }
                content("w", number(1.0, Some(1.0), None));
                content("h", number(1.0, Some(1.0), None));
                if kind == "shape" {
                    if d.is_some_and(|d| node_text(d, "shape") == "rect") {
                        content("independentCorners", FieldType::Boolean);
                        content("smoothing", number(1.0, Some(0.0), Some(100.0)));
                        if d.and_then(|d| d.get("independentCorners"))
                            .is_some_and(|v| matches!(v.kind(), pm_model::NodeKind::Bool(true)))
                        {
                            for key in ["radiusTL", "radiusTR", "radiusBL", "radiusBR"] {
                                content(key, number(1.0, Some(0.0), None));
                            }
                        } else {
                            content("radius", number(1.0, Some(0.0), None));
                        }
                    }
                    content("stroke", number(0.5, Some(0.0), None));
                    content("strokeColor", FieldType::Color);
                    if d.is_some_and(|d| ["polygon", "star"].contains(&node_text(d, "shape"))) {
                        content("points", number(1.0, Some(3.0), Some(24.0)));
                    }
                }
            }
            "image" | "video" => {
                content("asset", FieldType::Choice);
                content("fit", FieldType::Choice);
                content("w", number(1.0, Some(1.0), None));
                content("h", number(1.0, Some(1.0), None));
                if kind == "video" {
                    content("trim", number(0.05, None, None));
                    content("speed", number(0.05, Some(0.05), None));
                    if d.and_then(|d| d.get("embeddedAudio"))
                        .is_some_and(|v| matches!(v.kind(), pm_model::NodeKind::Bool(true)))
                    {
                        content("audioMuted", FieldType::Boolean);
                        content("audioGain", number(0.05, Some(0.0), Some(4.0)));
                    }
                    if remapped {
                        content("timeRemap", FieldType::Boolean);
                        content("sourceTime", number(0.01, Some(0.0), None));
                    }
                }
            }
            "audio" => {
                for (field, step, min, max) in [
                    ("trim", 0.05, Some(0.0), None),
                    ("gain", 0.05, Some(0.0), Some(4.0)),
                    (
                        "fadeIn",
                        0.05,
                        Some(0.0),
                        layer.get("dur").and_then(|v| v.to_value().as_f64()),
                    ),
                    (
                        "fadeOut",
                        0.05,
                        Some(0.0),
                        layer.get("dur").and_then(|v| v.to_value().as_f64()),
                    ),
                ] {
                    content(field, number(step, min, max));
                }
            }
            "shader" | "extension" => {
                content("w", number(1.0, Some(1.0), None));
                content("h", number(1.0, Some(1.0), None));
                let definition = d.map(|d| node_text(d, "definition")).unwrap_or("");
                for param in self.layer_types.get(definition).into_iter().flatten() {
                    out.push(FieldDescriptor {
                        binding: Binding::Property(PropertyId::new(id, format!("x.{}", param.key))),
                        kind: param.kind.clone(),
                        animatable: true,
                        row: None,
                    });
                }
            }
            "precomp" => {
                let comps = self.published.snapshot.root().and_then(|r| r.get("comps"));
                if crate::content::precomp_node_carries_audio(
                    d.map(|d| node_text(d, "comp")).unwrap_or(""),
                    comps,
                ) {
                    content("audioMuted", FieldType::Boolean);
                    content("audioGain", number(0.05, Some(0.0), Some(4.0)));
                }
                if remapped {
                    content("timeRemap", FieldType::Boolean);
                    content("sourceTime", number(0.01, Some(0.0), None));
                }
            }
            _ => {}
        }
        // Trim Paths on each pen path's stroke (v1's Structured section):
        // Start and End in percent of the path, Offset in degrees.
        for path in node_array(d.and_then(|d| d.get("paths"))) {
            let pid = node_text(path, "id");
            if pid.is_empty() {
                continue;
            }
            for (param, kind) in [
                ("trimStart", number(1.0, Some(0.0), Some(100.0))),
                ("trimEnd", number(1.0, Some(0.0), Some(100.0))),
                ("trimOffset", number(1.0, None, None)),
            ] {
                if !pm_eval::node::is_property(path.get("p").and_then(|p| p.get(param))) {
                    continue;
                }
                out.push(FieldDescriptor {
                    binding: Binding::Property(PropertyId::new(id, format!("g.{pid}.{param}"))),
                    kind,
                    animatable: true,
                    row: None,
                });
            }
        }
        if kind != "audio" {
            if let Some(pm_model::NodeKind::Object(properties)) =
                layer.get("p").map(pm_model::Node::kind)
            {
                for (key, _) in properties.iter() {
                    out.push(FieldDescriptor {
                        binding: Binding::Property(PropertyId::new(id, key.to_string_lossy())),
                        kind: FieldType::Opaque,
                        animatable: true,
                        row: None,
                    });
                }
            }
            for (field, kind) in [
                ("blend", FieldType::Choice),
                ("mblur", FieldType::Boolean),
                ("matteMode", FieldType::Choice),
            ] {
                out.push(FieldDescriptor {
                    binding: Binding::Property(PropertyId::new(id, format!("l.{field}"))),
                    kind,
                    animatable: true,
                    row: layer_property_row(field),
                });
            }
            for (field, kind) in [
                ("parent", FieldType::Choice),
                ("matteSource", FieldType::Choice),
                ("scaleLinked", FieldType::Boolean),
                ("threeD", FieldType::Boolean),
            ] {
                out.push(FieldDescriptor {
                    binding: Binding::Layer {
                        layer: id.into(),
                        field: field.into(),
                    },
                    kind,
                    animatable: false,
                    row: layer_row(field),
                });
            }
        }
        if kind == "precomp" {
            out.push(FieldDescriptor {
                binding: Binding::Layer {
                    layer: id.into(),
                    field: "continuousRaster".into(),
                },
                kind: FieldType::Boolean,
                animatable: false,
                row: layer_row("continuousRaster"),
            });
        }
        for (field, kind) in [
            ("solo", FieldType::Boolean),
            ("visible", FieldType::Boolean),
            ("color", FieldType::Color),
        ] {
            out.push(FieldDescriptor {
                binding: Binding::Layer {
                    layer: id.into(),
                    field: field.into(),
                },
                kind,
                animatable: false,
                row: layer_row(field),
            });
        }
        Ok(out)
    }
}
