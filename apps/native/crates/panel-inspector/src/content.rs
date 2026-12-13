//! Nonvisual content behaviors. Services supply font/media facts; Linux tests
//! supply synthetic facts. Inspection never writes data.
use crate::view::{number, object, text};
use crate::{Binding, Inspector, InspectorError, PropertyId};
use pm_kernel::commands::properties::{KeyMode, SetProperty};
use pm_kernel::{Caller, ContentCommand, PropertyCommand, Request, TimingCommand};
use pm_model::{Map, Value};

#[derive(Clone, Debug, PartialEq)]
pub struct FontAxis {
    pub tag: String,
    pub default: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
}
impl FontAxis {
    fn valid_range(&self) -> bool {
        self.default.is_finite()
            && self.min.is_none_or(f64::is_finite)
            && self.max.is_none_or(f64::is_finite)
            && !matches!((self.min, self.max), (Some(min), Some(max)) if min > max)
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct FontFace {
    pub weight: f64,
    pub italic: bool,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FontFacts {
    pub axes: Vec<FontAxis>,
    pub faces: Vec<FontFace>,
    pub readable: bool,
}
/// Platform font enumeration/inspection is outside this model.
pub trait FontProvider {
    fn inspect(&self, family: &str, refresh: bool) -> Result<FontFacts, InspectorError>;
}
#[derive(Clone, Debug, PartialEq)]
pub struct AxisState {
    pub axis: FontAxis,
    pub value: Value,
    pub saved: bool,
}
pub use pm_kernel::commands::timing::RetimeMode as RemapMode;

pub fn nearest_face(faces: &[FontFace], weight: f64, italic: bool) -> Option<&FontFace> {
    let same_slope = faces.iter().any(|f| f.italic == italic);
    faces
        .iter()
        .filter(|f| !same_slope || f.italic == italic)
        .min_by(|a, b| {
            (a.weight - weight)
                .abs()
                .total_cmp(&(b.weight - weight).abs())
        })
}
pub fn valid_axis_tag(tag: &str) -> bool {
    tag.len() == 4 && tag.bytes().all(|b| (0x20..=0x7e).contains(&b))
}
pub fn smoothing_detent(value: f64) -> Result<f64, InspectorError> {
    if !value.is_finite() {
        return Err(InspectorError::InvalidInput);
    }
    Ok(if (value - 60.0).abs() <= 2.0 {
        60.0
    } else {
        value.clamp(0.0, 100.0)
    })
}
/// Cycle-safe tag behavior, including the shipped maximum nesting depth.
pub fn precomp_carries_audio(comp: &str, comps: &Value) -> bool {
    let comps = pm_model::Node::from_value(comps.clone(), 0);
    precomp_node_carries_audio(comp, Some(&comps))
}

pub(crate) fn precomp_node_carries_audio(comp: &str, comps: Option<&pm_model::Node>) -> bool {
    use crate::view::{node_array, node_text};
    use pm_model::{Node, NodeKind};

    fn visit(id: &str, comps: &Node, depth: usize, ancestors: &mut Vec<String>) -> bool {
        if id.is_empty() || depth > 8 || ancestors.iter().any(|ancestor| ancestor == id) {
            return false;
        }
        let Some(comp) = comps.get(id) else {
            return false;
        };
        ancestors.push(id.into());
        let audio = node_array(comp.get("layers")).iter().any(|layer| {
            let Some(d) = layer.get("d") else {
                return false;
            };
            match node_text(layer, "type") {
                "audio" => !node_text(d, "asset").is_empty(),
                "video" => {
                    matches!(
                        d.get("embeddedAudio").map(Node::kind),
                        Some(NodeKind::Bool(true))
                    ) && !node_text(d, "asset").is_empty()
                }
                "precomp" => visit(node_text(d, "comp"), comps, depth + 1, ancestors),
                _ => false,
            }
        });
        ancestors.pop();
        audio
    }

    comps.is_some_and(|comps| visit(comp, comps, 0, &mut Vec::new()))
}
pub(crate) fn axis_channel(value: Value) -> Value {
    object([
        ("v", value),
        ("kf", Value::Array(vec![])),
        ("expr", Value::Null),
    ])
}

impl Inspector {
    /// Resolve the preset per layer. An explicit axis wins over the face
    /// weight, but a saved axis from another family must not take over a
    /// static font or hide an existing animation on the face weight.
    pub fn bind_text_weights(
        &mut self,
        mut inspect: impl FnMut(&str) -> Option<FontAxis>,
    ) -> Result<(), InspectorError> {
        self.weight_axes.clear();
        for layer in &self.selected {
            let source = self.layer_node(layer)?;
            let Some(d) = source.get("d") else { continue };
            if crate::view::node_text(source, "type") != "text" {
                continue;
            }
            if d.get("fontAxis.wght").is_none()
                && let Some(weight) = d.get("weight")
                && (!crate::view::node_array(weight.get("kf")).is_empty()
                    || pm_eval::node::truthy(weight.get("expr")))
            {
                continue;
            }
            if let Some(axis) = inspect(crate::view::node_text(d, "font")) {
                if axis.tag != "wght" || !axis.valid_range() {
                    return Err(InspectorError::InvalidInput);
                }
                self.weight_axes.insert(layer.clone(), axis);
            }
        }
        Ok(())
    }

    pub fn weight_axis(&self, layer: &str) -> Option<&FontAxis> {
        self.weight_axes.get(layer)
    }
    pub(crate) fn needs_weight_axis(&self, layer: &str) -> Result<bool, InspectorError> {
        Ok(self.weight_axis(layer).is_some()
            && self
                .layer_node(layer)?
                .get("d")
                .and_then(|d| d.get("fontAxis.wght"))
                .is_none())
    }

    pub fn weight_path(&self, layer: &str) -> &'static str {
        if self.weight_axis(layer).is_some() {
            "c.fontAxis.wght"
        } else {
            "c.weight"
        }
    }

    pub(crate) fn initial_weight(
        &mut self,
        layer: &str,
        axis: &FontAxis,
        time: f64,
    ) -> Result<Value, InspectorError> {
        let value = match self.evaluate(&PropertyId::new(layer, "c.weight"), time) {
            Ok(value) => value.as_f64().filter(|w| *w != 0.0),
            Err(InspectorError::MissingProperty(_)) => None,
            Err(error) => return Err(error),
        };
        Ok(Value::Number(value.unwrap_or(axis.default).clamp(
            axis.min.unwrap_or(f64::NEG_INFINITY),
            axis.max.unwrap_or(f64::INFINITY),
        )))
    }

    pub fn set_content_patch(
        &mut self,
        caller: Caller,
        layer: &str,
        patch: &Map,
        time: f64,
    ) -> Result<Request, InspectorError> {
        let bindings = patch
            .keys()
            .map(|k| Binding::Content {
                layer: layer.into(),
                field: k.to_string_lossy(),
            })
            .collect::<Vec<_>>();
        let values = patch.values().cloned().collect::<Vec<_>>();
        self.set_many(caller, &bindings, &values, time)
    }
    pub fn independent_corners(
        &mut self,
        caller: Caller,
        layer: &str,
        on: bool,
        time: f64,
    ) -> Result<Request, InspectorError> {
        if text(&self.layer(layer)?, "type") != "shape" {
            return Err(InspectorError::InvalidInput);
        }
        let mut patch = Map::new();
        patch.insert("independentCorners", on.into());
        if on {
            let radius = self
                .binding_state(
                    &Binding::Content {
                        layer: layer.into(),
                        field: "radius".into(),
                    },
                    time,
                )?
                .value
                .as_f64()
                .unwrap_or(0.0);
            for field in ["radiusTL", "radiusTR", "radiusBL", "radiusBR"] {
                patch.insert(field, radius.into());
            }
        }
        // Seeding is absolute even when a selection includes different radii.
        let mut commands = Vec::new();
        let primary = self.layer(layer)?;
        let selected = if self.primary() == Some(layer) {
            self.selected.clone()
        } else {
            vec![layer.into()]
        };
        for target in selected {
            if self.editable(&target)
                && text(&self.layer(&target)?, "type") == text(&primary, "type")
            {
                commands.push(
                    ContentCommand::Set {
                        layer_id: target,
                        patch: patch.clone(),
                        time,
                    }
                    .into(),
                );
            }
        }
        self.transaction(caller, commands)
    }
    pub fn font_axes(
        &mut self,
        layer: &str,
        facts: &FontFacts,
        time: f64,
    ) -> Result<Vec<AxisState>, InspectorError> {
        if facts.axes.iter().any(|a| !a.valid_range()) {
            return Err(InspectorError::InvalidInput);
        }
        let source = self.layer(layer)?;
        if text(&source, "type") != "text" {
            return Err(InspectorError::InvalidInput);
        }
        let mut axes = facts
            .axes
            .iter()
            .filter(|a| valid_axis_tag(&a.tag))
            .cloned()
            .map(|a| (a, false))
            .collect::<Vec<_>>();
        if let Some(d) = source.get("d").and_then(Value::as_object) {
            for (key, prop) in d.iter() {
                let key = key.to_string_lossy();
                if let Some(tag) = key.strip_prefix("fontAxis.")
                    && valid_axis_tag(tag)
                    && prop.get("kf").is_some()
                    && !axes.iter().any(|(a, _)| a.tag == tag)
                {
                    axes.push((
                        FontAxis {
                            tag: tag.into(),
                            default: number(prop, "v", 0.0),
                            min: None,
                            max: None,
                        },
                        true,
                    ));
                }
            }
        }
        let mut out = Vec::new();
        for (axis, saved) in axes {
            let field = format!("fontAxis.{}", axis.tag);
            let value = if source.get("d").and_then(|d| d.get(&field)).is_some() {
                self.evaluate(&PropertyId::new(layer, format!("c.{field}")), time)?
            } else if axis.tag == "wght" {
                self.initial_weight(layer, &axis, time)?
            } else {
                Value::Number(axis.default)
            };
            out.push(AxisState { axis, value, saved });
        }
        Ok(out)
    }
    pub fn set_axis(
        &mut self,
        caller: Caller,
        layer: &str,
        axis: &FontAxis,
        value: f64,
        time: f64,
        keyframe: bool,
    ) -> Result<Request, InspectorError> {
        if !valid_axis_tag(&axis.tag) || !value.is_finite() || !time.is_finite() {
            return Err(InspectorError::InvalidInput);
        }
        let field = format!("fontAxis.{}", axis.tag);
        let source = self.layer(layer)?;
        if text(&source, "type") != "text" {
            return Err(InspectorError::InvalidInput);
        }
        let binding = Binding::Content {
            layer: layer.into(),
            field: field.clone(),
        };
        let targets = self.binding_targets(&binding)?;
        let mut commands = Vec::new();
        for target in targets {
            let id = target.layer_id().expect("content");
            if self
                .layer(id)?
                .get("d")
                .and_then(|d| d.get(&field))
                .is_none()
            {
                let mut patch = Map::new();
                patch.insert(field.as_str(), axis_channel(axis.default.into()));
                commands.push(
                    ContentCommand::Set {
                        layer_id: id.into(),
                        patch,
                        time,
                    }
                    .into(),
                );
            }
            let mut c = SetProperty::new(id, format!("c.{field}"), value, time);
            c.mode = if keyframe {
                KeyMode::Keyframe
            } else {
                KeyMode::Auto
            };
            c.preserve_hand_edits = false;
            commands.push(PropertyCommand::Set(c).into());
        }
        self.transaction(caller, commands)
    }
    /// Import happens asynchronously in the host. Accept only a registered
    /// asset of the requested kind; cancellation calls no model mutation.
    pub fn imported_source(
        &mut self,
        caller: Caller,
        layer: &str,
        kind: &str,
        asset: &str,
        time: f64,
    ) -> Result<Request, InspectorError> {
        if !["image", "video"].contains(&kind) || text(&self.layer(layer)?, "type") != kind {
            return Err(InspectorError::InvalidInput);
        }
        let root = self
            .published
            .snapshot
            .root()
            .ok_or(InspectorError::InvalidInput)?;
        let actual = root
            .get("assets")
            .and_then(|a| a.get(asset))
            .map(|a| a.to_value())
            .ok_or(InspectorError::InvalidInput)?;
        if text(&actual, "kind") != kind {
            return Err(InspectorError::InvalidInput);
        }
        self.set(
            caller,
            Binding::Content {
                layer: layer.into(),
                field: "asset".into(),
            },
            asset.into(),
            time,
        )
    }
    /// The Time buttons (`retiming.ts`): one kernel step, as the menu and
    /// the agent run it.
    pub fn remap(
        &mut self,
        caller: Caller,
        layer: &str,
        mode: RemapMode,
        time: f64,
    ) -> Result<Request, InspectorError> {
        let source = self.layer(layer)?;
        if !["video", "precomp"].contains(&text(&source, "type")) || !time.is_finite() {
            return Err(InspectorError::InvalidInput);
        }
        self.transaction(
            caller,
            vec![
                TimingCommand::Retime {
                    layer_ids: vec![layer.into()],
                    mode,
                    time,
                }
                .into(),
            ],
        )
    }
}
