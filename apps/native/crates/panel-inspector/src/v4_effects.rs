//! Thin worker adapter for the built-in v4 Effect Controls panel.
//!
//! The application registers `panel.effect-controls` and the evaluated channel
//! `panel:layer-effects`. It supplies the real Caller, time, registry display
//! metadata and published Inspector. `plan` never submits or waits. For a request,
//! the host must await the actual kernel result, sync, and call `acknowledge` only
//! after success. No document copy, synchronous JS, or platform UI is owned here.
use crate::view::{array, number, object, text};
use crate::{Binding, EffectSelection, Inspector, InspectorError, PropertyAction, PropertyId};
use pm_kernel::{Call, Caller, Command, EffectCommand, Reply, Request, WriteBody};
use pm_model::Value;
use std::collections::HashMap;
use std::ops::Range;

/// Runtime registry display metadata, carried unchanged (not guessed from ids).
#[derive(Clone, Debug, Default)]
pub struct Presentation {
    pub layer_type_labels: HashMap<String, String>,
    pub parameters: HashMap<(String, String), ParameterPresentation>,
    /// Each definition's layout hints (`ui`), by definition id.
    pub ui: HashMap<String, serde_json::Value>,
}
#[derive(Clone, Debug)]
pub struct ParameterPresentation {
    pub label: String,
    pub control: String,
    pub step: Option<f64>,
    pub unit: Option<String>,
    pub precision: Option<usize>,
    pub options: Vec<Value>,
    /// The definition says it is rarely used (under More), when it says.
    pub advanced: Option<bool>,
}
#[derive(Clone, Default)]
struct FlatRow {
    id: String,
    effect: usize,
    parameter: Option<(PropertyId, String, Option<crate::ParamDefinition>)>,
    action: Option<crate::effect_definitions::ColorAction>,
    /// Parameters shown as one summary row (a colour wheel's master and
    /// channels, a curve's points): its key, its label, and its members.
    group: Option<(String, String, Vec<Member>)>,
    /// An effect's More disclosure: how many it holds, whether it is open,
    /// and whether any of them differs from its default.
    more: Option<(usize, bool, bool)>,
    /// Room under a point row for its pad, two rows tall (the list's rows
    /// are one height): a row with nothing in it.
    spacer: bool,
}
type Member = (PropertyId, String, Option<crate::ParamDefinition>);

/// The summary a grade instrument's parameters fold into in Effect Controls
/// (the Color panel draws the instrument itself): a wheel's master and red,
/// green and blue, a curve's point count and points.
fn grade_group(definition: &str, key: &str) -> Option<(&'static str, &'static str)> {
    match definition {
        pm_fx_defs::grade::WHEELS => pm_fx_defs::grade::WHEEL_NAMES
            .iter()
            .find(|(wheel, _, _, _)| {
                key.strip_prefix(wheel)
                    .is_some_and(|c| pm_fx_defs::grade::CURVE_CHANNELS.contains(&c))
            })
            .map(|&(wheel, label, _, _)| (wheel, label)),
        pm_fx_defs::grade::CURVES => {
            let point = key == "count"
                || key
                    .strip_prefix(['x', 'y'])
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            point.then_some(("curve", "Curve"))
        }
        _ => None,
    }
}
#[derive(Default)]
pub struct EffectsPanel {
    pub presentation: Presentation,
    /// Effect Controls: a grade instrument's parameters fold into summary
    /// rows (the Color panel, which asks for every row, leaves this off).
    pub fold_grades: bool,
    group_points: bool,
    add_to_selection: bool,
    range: Range<usize>,
    cache_key: Option<(u64, u64, String, Vec<bool>)>,
    cached_definitions: HashMap<String, crate::EffectDefinition>,
    cached_definition_generation: u64,
    flat: Vec<FlatRow>,
}
/// The parameter `id` names. Only an installed effect parameter in this
/// target is addressable.
fn effect_property(
    model: &Inspector,
    layer: &str,
    effects: &[String],
    id: &str,
) -> Result<PropertyId, InspectorError> {
    let address = pm_model::json::parse(id).map_err(|_| InspectorError::InvalidInput)?;
    let property = PropertyId::from_value(&address)?;
    let allowed = effects.iter().any(|fx| {
        model
            .effect_parameters(layer, fx)
            .is_ok_and(|p| p.iter().any(|(p, _)| p == &property))
    });
    if property.layer != layer || !allowed {
        return Err(InspectorError::InvalidInput);
    }
    Ok(property)
}
fn read_stops(value: &Value) -> Option<Vec<pm_fx_defs::handles::Stop>> {
    let raw = serde_json::from_str(&pm_model::json::to_canonical_string(value)).ok()?;
    pm_fx_defs::handles::validate_stops(&raw).ok()
}
fn write_stops(stops: &[pm_fx_defs::handles::Stop]) -> Result<Value, InspectorError> {
    let raw = serde_json::to_string(stops).map_err(|_| InspectorError::InvalidInput)?;
    pm_model::json::parse(&raw).map_err(|_| InspectorError::InvalidInput)
}
/// A document plan's selection must not be installed before kernel success.
#[derive(Debug)]
pub struct Plan {
    pub request: Option<Request>,
    pub selection: Option<EffectSelection>,
    layer: String,
    document: u64,
}
impl Plan {
    fn pin_document(mut self) -> Self {
        if let Some(request) = &mut self.request {
            request.expected_document = Some(self.document);
        }
        self
    }
}
impl EffectsPanel {
    /// Folds grade instruments into summary rows (Effect Controls).
    pub fn folding_grades(mut self, fold: bool) -> Self {
        self.fold_grades = fold;
        self
    }
    /// Properties keeps the authored order and groups only point pairs.
    pub fn grouping_points(mut self, enabled: bool) -> Self {
        self.group_points = enabled;
        self
    }
    pub fn adding_to_selection(mut self, enabled: bool) -> Self {
        self.add_to_selection = enabled;
        self
    }
    pub fn new(presentation: Presentation, range: Range<usize>) -> Self {
        Self {
            presentation,
            range,
            ..Self::default()
        }
    }
    fn rebuild(
        &mut self,
        model: &Inspector,
        layer: &str,
        fx: &[Value],
    ) -> Result<(), InspectorError> {
        let mut open = fx
            .iter()
            .map(|f| model.effect_disclosure(layer, text(f, "id")))
            .collect::<Result<Vec<_>, _>>()?;
        open.extend(fx.iter().map(|f| model.more_open(layer, text(f, "id"))));
        let key = (
            model.published.snapshot.doc_id,
            model.revision(),
            layer.to_owned(),
            open.clone(),
        );
        if self.cache_key.as_ref() == Some(&key)
            && self.cached_definitions == model.definitions
            && self.cached_definition_generation == model.definition_generation
        {
            return Ok(());
        }
        let anchor = self
            .cache_key
            .as_ref()
            .filter(|old| old.0 == key.0 && old.2 == key.2)
            .and_then(|_| self.flat.get(self.range.start))
            .map(|row| row.id.clone());
        let length = self.range.end.saturating_sub(self.range.start);
        self.flat.clear();
        for (index, effect) in fx.iter().enumerate() {
            self.flat.push(FlatRow {
                more: None,
                spacer: false,
                id: format!("effect:{}", text(effect, "id")),
                effect: index,
                parameter: None,
                action: None,
                group: None,
            });
            if !open[index] {
                continue;
            }
            let id = text(effect, "id");
            for action in model.color_actions(effect)? {
                let mut action_id = format!("action:{id}:{}", action.index);
                while fx.iter().any(|f| text(f, "id") == action_id) {
                    action_id.push('#');
                }
                self.flat.push(FlatRow {
                    more: None,
                    spacer: false,
                    id: action_id,
                    effect: index,
                    parameter: None,
                    action: Some(action),
                    group: None,
                });
            }
            match model.effect_parameters(layer, id) {
                Ok(params) => {
                    let definition = text(effect, "type");
                    // Effect Controls lays an effect out as v1 did; a grade
                    // instrument folds into its summaries instead.
                    if self.group_points
                        || self.fold_grades
                            && !params
                                .iter()
                                .any(|(_, p)| grade_group(definition, &p.key).is_some())
                    {
                        let rows = self.lay_out(model, effect, index, layer, params);
                        self.flat.extend(rows);
                        continue;
                    }
                    for (property, param) in params {
                        let key = param.key.clone();
                        let group = self
                            .fold_grades
                            .then(|| grade_group(definition, &key))
                            .flatten();
                        let Some((group, label)) = group else {
                            self.flat.push(FlatRow {
                                more: None,
                                spacer: false,
                                id: pm_model::json::to_canonical_string(&property.value()),
                                effect: index,
                                parameter: Some((property, key, Some(param))),
                                action: None,
                                group: None,
                            });
                            continue;
                        };
                        // Members join the summary row where the first one was.
                        let row_id = format!("summary:{id}:{group}");
                        match self.flat.iter_mut().rev().find(|r| r.id == row_id) {
                            Some(row) => {
                                if let Some((.., members)) = &mut row.group {
                                    members.push((property, key, Some(param)));
                                }
                            }
                            None => self.flat.push(FlatRow {
                                more: None,
                                spacer: false,
                                id: row_id,
                                effect: index,
                                parameter: None,
                                action: None,
                                group: Some((
                                    group.into(),
                                    label.into(),
                                    vec![(property, key, Some(param))],
                                )),
                            }),
                        }
                    }
                }
                Err(InspectorError::MissingDefinition(_)) => {
                    if let Some(params) = effect.get("p").and_then(Value::as_object) {
                        self.flat.extend(params.iter().map(|(key, _)| {
                            FlatRow {
                                more: None,
                                spacer: false,
                                id: pm_model::json::to_canonical_string(
                                    &PropertyId::new(
                                        layer,
                                        format!("{id}.{}", key.to_string_lossy()),
                                    )
                                    .value(),
                                ),
                                effect: index,
                                action: None,
                                group: None,
                                parameter: Some((
                                    PropertyId::new(
                                        layer,
                                        format!("{id}.{}", key.to_string_lossy()),
                                    ),
                                    key.to_string_lossy(),
                                    None,
                                )),
                            }
                        }));
                    }
                }
                Err(error) => return Err(error),
            }
        }
        if let Some(index) = anchor.and_then(|id| self.flat.iter().position(|row| row.id == id)) {
            self.range = index..index.saturating_add(length);
        }
        // Empty/native zero-height viewports can publish 0..0. Never let that
        // stale window reserve list height while publishing no effect rows.
        if !self.flat.is_empty() && (self.range.is_empty() || self.range.start >= self.flat.len()) {
            self.range = 0..96;
        }
        self.cached_definitions = model.definitions.clone();
        self.cached_definition_generation = model.definition_generation;
        self.cache_key = Some(key);
        Ok(())
    }
    /// An effect's rows as v1 laid them out (`param_layout`): its gradient
    /// bar (then its Linear/Radial row) and points first, then its rows,
    /// Amount and Mix last, then More with the rarely used ones.
    fn lay_out(
        &self,
        model: &Inspector,
        effect: &Value,
        index: usize,
        layer: &str,
        mut params: Vec<(PropertyId, crate::ParamDefinition)>,
    ) -> Vec<FlatRow> {
        use crate::param_layout::{self, Widget};
        let (id, definition) = (text(effect, "id"), text(effect, "type"));
        let display = |key: &str| {
            model.saved_parameter_presentation(effect, key).or_else(|| {
                self.presentation
                    .parameters
                    .get(&(definition.into(), key.into()))
                    .cloned()
            })
        };
        let ui = model
            .saved_parameter_ui(effect)
            .or_else(|| self.presentation.ui.get(definition).cloned());
        // What the effect does not read as it is set has no row. A keyed
        // choice may turn to any of its values, so it hides nothing.
        let unused = param_layout::unused(ui.as_ref(), |key| {
            let stored = effect.get("p")?.get(key)?;
            let still = stored.get("expr").is_none_or(|e| !matches!(e, Value::String(_)))
                && array(stored.get("kf")).is_empty();
            still.then(|| stored.get("v")?.as_f64()).flatten()
        });
        params.retain(|(_, p)| !unused.contains(&p.key));
        let info: Vec<param_layout::Param> = params
            .iter()
            .map(|(_, p)| {
                let d = display(&p.key);
                param_layout::Param {
                    key: p.key.clone(),
                    label: d
                        .as_ref()
                        .map(|d| d.label.clone())
                        .unwrap_or_else(|| pm_surface::humanize(&p.key)),
                    kind: p.kind.clone(),
                    min: p.min,
                    max: p.max,
                    advanced: d.and_then(|d| d.advanced),
                }
            })
            .collect();
        let layout = param_layout::layout(&info, ui.as_ref());
        let member = |key: &str| -> Option<Member> {
            params
                .iter()
                .find(|(_, p)| p.key == key)
                .map(|(property, p)| (property.clone(), p.key.clone(), Some(p.clone())))
        };
        let row = |m: Member| FlatRow {
            id: pm_model::json::to_canonical_string(&m.0.value()),
            effect: index,
            parameter: Some(m),
            ..FlatRow::default()
        };
        let group = |kind: &str, row_id: String, label: &str, keys: &[&str]| {
            let members: Vec<Member> = keys.iter().filter_map(|k| member(k)).collect();
            FlatRow {
                id: row_id,
                effect: index,
                group: Some((kind.into(), label.into(), members)),
                ..FlatRow::default()
            }
        };
        let widget = |w: &Widget, rows: &mut Vec<FlatRow>| match w {
            Widget::Ramp {
                start,
                end,
                midpoint,
                mode,
            } => {
                // The bar's colours, and its midpoint (a diamond on it).
                let mut keys = vec![start.as_str(), end.as_str()];
                keys.extend(midpoint.as_deref());
                rows.push(group("ramp", format!("ramp:{id}"), "Gradient", &keys));
                rows.extend(mode.as_deref().and_then(member).map(row));
            }
            Widget::Stops { stops, blend } => {
                // Its heading, bar and stop, three rows tall.
                let mut keys = vec![stops.as_str()];
                keys.extend(blend.as_deref());
                let label = display(stops).map(|d| d.label).unwrap_or_else(|| "Colors".into());
                rows.push(group("stops", format!("stops:{id}:{stops}"), &label, &keys));
                rows.extend((0..2).map(|n| FlatRow {
                    id: format!("stops:{id}:{stops}:room{n}"),
                    effect: index,
                    spacer: true,
                    ..FlatRow::default()
                }));
                rows.extend(blend.as_deref().and_then(member).map(row));
            }
            Widget::Point { x, y, label, .. } => {
                rows.push(group(
                    "point",
                    format!("point:{id}:{x}"),
                    label,
                    &[x.as_str(), y.as_str()],
                ));
                rows.push(FlatRow {
                    id: format!("point:{id}:{x}:pad"),
                    effect: index,
                    spacer: true,
                    ..FlatRow::default()
                });
            }
        };
        let mut rows = vec![];
        if self.group_points {
            // Keep unrelated parameters where they were. Replace a point's
            // X with its control and omit the separate Y field.
            for (_, param) in &params {
                let point = layout.widgets.iter().find(|w| match w {
                    Widget::Point { x, y, .. } => *x == param.key || *y == param.key,
                    Widget::Stops { stops, blend } => {
                        *stops == param.key || blend.as_deref() == Some(param.key.as_str())
                    }
                    Widget::Ramp { .. } => false,
                });
                match point {
                    Some(w @ (Widget::Point { x: key, .. } | Widget::Stops { stops: key, .. }))
                        if *key == param.key =>
                    {
                        widget(w, &mut rows)
                    }
                    None => rows.extend(member(&param.key).map(row)),
                    _ => {}
                }
            }
            return rows;
        }
        let hidden_point = |w: &Widget| matches!(w, Widget::Point { advanced: true, .. });
        for w in layout.widgets.iter().filter(|w| !hidden_point(w)) {
            widget(w, &mut rows);
        }
        rows.extend(
            layout
                .primary
                .iter()
                .filter_map(|k| member(k.as_str()))
                .map(row),
        );
        let tucked: Vec<&Widget> = layout.widgets.iter().filter(|w| hidden_point(w)).collect();
        let count = layout.more.len() + tucked.len();
        if count > 0 {
            // A tucked parameter that is not at its default (or is keyed)
            // marks the closed group, as v1's did.
            let keys = layout
                .more
                .iter()
                .map(String::as_str)
                .chain(tucked.iter().flat_map(|w| match w {
                    Widget::Point { x, y, .. } => vec![x.as_str(), y.as_str()],
                    Widget::Ramp { .. } | Widget::Stops { .. } => vec![],
                }));
            let changed = keys.into_iter().any(|key| {
                let stored = effect.get("p").and_then(|p| p.get(key));
                let keyed = stored
                    .and_then(|s| s.get("kf"))
                    .and_then(Value::as_array)
                    .is_some_and(|k| !k.is_empty());
                let default = params
                    .iter()
                    .find(|(_, p)| p.key == key)
                    .map(|(_, p)| &p.default);
                keyed
                    || stored
                        .and_then(|s| s.get("v"))
                        .zip(default)
                        .is_some_and(|(v, d)| v != d)
            });
            let open = model.more_open(layer, id);
            rows.push(FlatRow {
                id: format!("more:{id}"),
                effect: index,
                more: Some((count, open, changed)),
                ..FlatRow::default()
            });
            if open {
                for w in tucked {
                    widget(w, &mut rows);
                }
                rows.extend(
                    layout
                        .more
                        .iter()
                        .filter_map(|k| member(k.as_str()))
                        .map(row),
                );
            }
        }
        rows
    }
    /// One parameter as a row shows it: its value at `time`, its keys, and
    /// how its control reads (step, unit, precision, options, bounds).
    fn parameter_value(
        &self,
        model: &mut Inspector,
        effect: &Value,
        member: &Member,
        time: f64,
        layer: &str,
        id: &str,
    ) -> Result<Value, InspectorError> {
        let (property, key, param) = member;
        let saved_display = model.saved_parameter_presentation(effect, key);
        let display = saved_display.as_ref().or_else(|| {
            self.presentation
                .parameters
                .get(&(text(effect, "type").into(), key.clone()))
        });
        let raw = effect
            .get("p")
            .and_then(|p| p.get(key))
            .cloned()
            .unwrap_or(Value::Null);
        let state = if param.is_some() {
            Some(model.binding_state(&Binding::Property(property.clone()), time)?)
        } else {
            None
        };
        let mut p = object([
            (
                "id",
                pm_model::json::to_canonical_string(&property.value()).into(),
            ),
            ("effect", id.into()),
            ("key", key.clone().into()),
            (
                "label",
                display
                    .map(|d| d.label.clone())
                    .unwrap_or_else(|| pm_surface::humanize(key))
                    .into(),
            ),
            (
                "binding",
                format!(
                    "effect-parameter:{}:{}",
                    model.document_id(),
                    pm_model::json::to_canonical_string(&property.value())
                )
                .into(),
            ),
            (
                "value",
                state
                    .as_ref()
                    .map(|s| s.value.clone())
                    .unwrap_or(raw.clone()),
            ),
            (
                "control",
                if param.is_none() {
                    "opaque"
                } else {
                    display.map(|d| d.control.as_str()).unwrap_or("opaque")
                }
                .into(),
            ),
            (
                "animated",
                state.as_ref().is_some_and(|s| s.animated).into(),
            ),
            (
                "keyAtPlayhead",
                state.as_ref().is_some_and(|s| s.key_at_playhead).into(),
            ),
            ("mixed", state.as_ref().is_some_and(|s| s.mixed).into()),
            (
                "readonly",
                (param.is_none()
                    || !model.editable(layer)
                    || (display.is_none_or(|d| d.control == "opaque") && !param.as_ref().is_some_and(|p|p.kind=="gradientStops")))
                .into(),
            ),
        ]);
        let fields = p.as_object_mut().expect("parameter");
        if param.as_ref().is_some_and(|p|p.kind=="gradientStops") {
            let value=state.as_ref().map(|s|&s.value).unwrap_or_else(||raw.get("v").unwrap_or(&raw));
            let count=value.as_array().map_or(0,|s|s.len());
            fields.insert("display",format!("{count} colors").into());
        }
        // Without a definition the stored data is kept whole in `value`;
        // `display` is what the row shows: the value at rest, or
        // Animated when keyed.
        if state.is_none() {
            let keyed = raw
                .get("kf")
                .and_then(Value::as_array)
                .is_some_and(|k| !k.is_empty());
            let display = match raw.get("v") {
                Some(_) if keyed => Some(Value::String("Animated".into())),
                Some(v) => Some(v.clone()),
                None => None,
            };
            if let Some(display) = display {
                fields.insert("display", display);
            }
        }
        if let Some(d) = display {
            if let Some(step) = d.step {
                fields.insert("step", step.into());
            }
            if let Some(unit) = &d.unit {
                fields.insert("unit", unit.clone().into());
            }
            if let Some(precision) = d.precision {
                fields.insert("precision", (precision as f64).into());
            }
            if !d.options.is_empty() {
                fields.insert("options", Value::Array(d.options.clone()));
            }
        }
        if let Some(d) = param {
            if let Some(min) = d.min {
                fields.insert("min", min.into());
            }
            if let Some(max) = d.max {
                fields.insert("max", max.into());
            }
        }
        Ok(p)
    }
    /// Values are evaluated only for the requested flattened header/parameter window.
    pub fn project(&mut self, model: &mut Inspector, time: f64) -> Result<Value, InspectorError> {
        if !time.is_finite() {
            return Err(InspectorError::InvalidInput);
        }
        let layer = model.primary().map(str::to_owned);
        let mut out = object([
            ("version", 1.into()),
            ("target", "NoSelection".into()),
            ("layer", Value::Null),
            ("name", "".into()),
            ("typeLabel", "".into()),
            ("locked", false.into()),
            ("revision", (model.revision() as f64).into()),
            (
                "documentId",
                (model.published.snapshot.doc_id as f64).into(),
            ),
            ("count", 0.into()),
            ("effectCount", 0.into()),
            ("selectedCount", 0.into()),
            ("range", Value::Array(vec![0.into(), 0.into()])),
            ("rows", Value::Array(vec![])),
            ("focus", Value::Null),
            ("focusLabel", Value::Null),
            ("clipboardCount", (model.clipboard.len() as f64).into()),
        ]);
        let Some(layer) = layer else {
            return Ok(out);
        };
        let layer_node = model.layer_node(&layer)?;
        let kind = crate::view::node_text(layer_node, "type");
        let supported = !["audio", "camera"].contains(&kind);
        let map = out.as_object_mut().expect("object");
        map.insert(
            "target",
            if supported { "Layer" } else { "Unsupported" }.into(),
        );
        map.insert("layer", layer.clone().into());
        map.insert("name", crate::view::node_text(layer_node, "name").into());
        map.insert(
            "typeLabel",
            self.presentation
                .layer_type_labels
                .get(kind)
                .cloned()
                .unwrap_or_default()
                .into(),
        );
        map.insert("locked", (!model.editable(&layer)).into());
        if !supported {
            return Ok(out);
        }
        let effects = layer_node.get("fx").map(pm_model::Node::to_value);
        let fx = array(effects.as_ref());
        self.rebuild(model, &layer, fx)?;
        let start = self.range.start.min(self.flat.len());
        let end = self.range.end.max(start).min(self.flat.len());
        let selected = model.effects.layer.as_deref() == Some(&layer);
        map.insert("count", (self.flat.len() as f64).into());
        map.insert("effectCount", (fx.len() as f64).into());
        map.insert(
            "selectedCount",
            (if selected { model.effects.ids.len() } else { 0 } as f64).into(),
        );
        map.insert(
            "range",
            Value::Array(vec![(start as f64).into(), (end as f64).into()]),
        );
        map.insert(
            "focus",
            if selected {
                model.effects.focus.clone().map_or(Value::Null, Value::from)
            } else {
                Value::Null
            },
        );
        let focus_label = if selected {
            model
                .effects
                .focus
                .as_ref()
                .and_then(|id| fx.iter().find(|f| text(f, "id") == id))
                .map(|f| model.effect_display_name(f))
        } else {
            None
        };
        map.insert("focusLabel", focus_label.map_or(Value::Null, Value::from));
        let mut rows = Vec::with_capacity(end - start);
        for entry in &self.flat[start..end] {
            let effect = &fx[entry.effect];
            let id = text(effect, "id");
            let definition = model.saved_effect_definition(effect);
            let label = model.effect_display_name(effect);
            let enabled = enabled(model, &layer, effect, time)?;
            if let Some(action) = &entry.action {
                rows.push(object([
                    ("kind", "action".into()),
                    ("id", entry.id.clone().into()),
                    ("effect", id.into()),
                    ("index", (action.index as f64).into()),
                    ("label", action.label.clone().into()),
                    ("readonly", (!model.editable(&layer)).into()),
                ]));
                continue;
            }
            if entry.spacer {
                rows.push(object([
                    ("kind", "spacer".into()),
                    ("id", entry.id.clone().into()),
                    ("effect", id.into()),
                ]));
                continue;
            }
            if let Some((count, open, changed)) = entry.more {
                rows.push(object([
                    ("kind", "more".into()),
                    ("id", entry.id.clone().into()),
                    ("effect", id.into()),
                    ("count", (count as f64).into()),
                    ("open", open.into()),
                    ("changed", changed.into()),
                    ("effectLabel", label.into()),
                    ("enabled", enabled.into()),
                ]));
                continue;
            }
            if let Some((group, title, members)) = &entry.group {
                let mut parameters = Vec::with_capacity(members.len());
                for member in members {
                    parameters.push(self.parameter_value(model, effect, member, time, &layer, id)?);
                }
                // A gradient bar and a point are their own rows; a grade
                // instrument sums up.
                let kind = match group.as_str() {
                    "ramp" | "point" | "stops" => group.as_str(),
                    _ => "summary",
                };
                // Stored stops that are no ramp (a damaged file, an expression
                // of something else) stay a plain row, which can be reset.
                let broken = |p: &Value| p.get("value").and_then(read_stops).is_none();
                if kind == "stops" && parameters.first().is_some_and(broken) {
                    let mut parameter = parameters.swap_remove(0);
                    let fields = parameter.as_object_mut().expect("a parameter");
                    fields.insert("display", "Not a color ramp".into());
                    rows.push(object([
                        ("kind", "parameter".into()),
                        ("id", entry.id.clone().into()),
                        ("parameter", parameter),
                        ("effectLabel", label.into()),
                        ("enabled", enabled.into()),
                    ]));
                    continue;
                }
                let mut shown = object([
                    ("kind", kind.into()),
                    ("id", entry.id.clone().into()),
                    ("effect", id.into()),
                    ("group", group.clone().into()),
                    ("label", title.clone().into()),
                    ("parameters", Value::Array(parameters)),
                    ("effectLabel", label.into()),
                    ("enabled", enabled.into()),
                ]);
                if kind == "stops" {
                    let presets = pm_fx_defs::ramp::PRESETS.iter().map(|(name, _)| Value::from(*name));
                    let fields = shown.as_object_mut().expect("a row");
                    fields.insert("presets", Value::Array(presets.collect()));
                }
                rows.push(shown);
                continue;
            }
            if let Some(member @ (property, _, _)) = &entry.parameter {
                let p = self.parameter_value(model, effect, member, time, &layer, id)?;
                rows.push(object([
                    ("kind", "parameter".into()),
                    (
                        "id",
                        format!(
                            "parameter:{}",
                            pm_model::json::to_canonical_string(&property.value())
                        )
                        .into(),
                    ),
                    ("parameter", p),
                    ("effectLabel", label.into()),
                    ("enabled", enabled.into()),
                ]));
            } else {
                rows.push(object([
                    ("kind", "effect".into()),
                    ("id", id.into()),
                    ("definition", text(effect, "type").into()),
                    ("grade", model.is_grade(effect).into()),
                    ("label", label.into()),
                    ("enabled", enabled.into()),
                    ("expanded", model.effect_disclosure(&layer, id)?.into()),
                    ("missing", definition.is_none().into()),
                    (
                        "selected",
                        (selected && model.effects.ids.iter().any(|s| s == id)).into(),
                    ),
                    ("ordinal", (entry.effect as f64).into()),
                    ("effectCount", (fx.len() as f64).into()),
                ]));
            }
        }
        map.insert("rows", Value::Array(rows));
        Ok(out)
    }
    /// Resolve one semantic intent. The host validates project/realm/generation
    /// and request-id dedupe before entering this adapter.
    pub fn plan(
        &mut self,
        model: &mut Inspector,
        caller: Caller,
        args: &Value,
        time: f64,
    ) -> Result<Plan, InspectorError> {
        if !time.is_finite()
            || number(args, "revision", -1.0) != model.revision() as f64
            || number(args, "documentId", -1.0) != model.published.snapshot.doc_id as f64
        {
            return Err(InspectorError::InvalidInput);
        }
        let layer = model.primary().unwrap_or_default().to_owned();
        if text(args, "layer") != layer {
            return Err(InspectorError::InvalidInput);
        }
        let intent = args.get("intent").ok_or(InspectorError::InvalidInput)?;
        let action = text(intent, "type");
        let mut plan = Plan {
            request: None,
            selection: None,
            layer: layer.clone(),
            document: model.published.snapshot.doc_id,
        };
        if action == "range" {
            let range = array(intent.get("range"));
            if range.len() != 2 {
                return Err(InspectorError::InvalidInput);
            }
            let start = ordinal(&range[0])?;
            let end = ordinal(&range[1])?;
            if end < start {
                return Err(InspectorError::InvalidInput);
            }
            self.range = start..end;
            return Ok(plan.pin_document());
        }
        if action == "clear" {
            model.effects.clear();
            return Ok(plan.pin_document());
        }
        if !model.editable(&layer)
            || ["audio", "camera"].contains(&text(&model.layer(&layer)?, "type"))
        {
            return Err(InspectorError::InvalidInput);
        }
        let id = text(intent, "id");
        let ids = model.effect_ids(&layer)?;
        let direction = || -> Result<i32, InspectorError> {
            match number(intent, "direction", 0.0) {
                -1.0 => Ok(-1),
                1.0 => Ok(1),
                _ => Err(InspectorError::InvalidInput),
            }
        };
        let label;
        match action {
            "select" => {
                model.select_effect(
                    &layer,
                    id,
                    crate::input::Modifiers {
                        meta: intent.get("meta").and_then(Value::as_bool) == Some(true),
                        ctrl: intent.get("ctrl").and_then(Value::as_bool) == Some(true),
                        shift: intent.get("shift").and_then(Value::as_bool) == Some(true),
                        ..Default::default()
                    },
                )?;
                return Ok(plan.pin_document());
            }
            "navigate" => {
                let focused = model
                    .effects
                    .focus
                    .clone()
                    .or_else(|| ids.first().cloned())
                    .ok_or(InspectorError::EmptyEdit)?;
                model.effects.layer = Some(layer.clone());
                model.effects.navigate(
                    &ids,
                    &focused,
                    direction()?,
                    intent.get("shift").and_then(Value::as_bool) == Some(true),
                )?;
                return Ok(plan.pin_document());
            }
            "disclose" if id.starts_with("more:") => {
                let open = intent
                    .get("open")
                    .and_then(Value::as_bool)
                    .ok_or(InspectorError::InvalidInput)?;
                model.set_more_open(&layer, &id["more:".len()..], open)?;
                return Ok(plan.pin_document());
            }
            "disclose" => {
                model.set_effect_disclosure(
                    &layer,
                    id,
                    intent
                        .get("open")
                        .and_then(Value::as_bool)
                        .ok_or(InspectorError::InvalidInput)?,
                )?;
                return Ok(plan.pin_document());
            }
            "copy" => {
                model.copy_effects(&layer, id)?;
                return Ok(plan.pin_document());
            }
            "toggle" => {
                let effect = model.effect(&layer, id)?;
                let enabled = enabled(model, &layer, &effect, time)?;
                plan.request = Some(model.toggle_effect(caller, &layer, id, time)?);
                label = if enabled {
                    "Disable Effect"
                } else {
                    "Enable Effect"
                }
                .to_owned();
            }
            "duplicate" => {
                model.effect(&layer, id)?;
                plan.request = Some(model.commands(
                    caller,
                    vec![EffectCommand::Duplicate {
                    layer_id: layer.clone(),
                    effect_ids: vec![id.to_owned()],
                    new_ids: vec![pm_kernel::new_id("f")],
                }.into()],
                )?);
                label = "Duplicate Effect".into();
            }
            "remove" | "remove-selection" => {
                let id = if action == "remove-selection" {
                    let Some(selected) = model.effects.ids.first().filter(|_| {
                        model.effects.layer.as_deref() == Some(&layer)
                    }) else {
                        return Ok(plan.pin_document());
                    };
                    selected
                } else {
                    id
                };
                let (r, s) = model.delete_effects(caller, &layer, id)?;
                let count = if let Call::Transact {
                    body: WriteBody::Commands(commands),
                    ..
                } = &r.call
                {
                    commands.len()
                } else {
                    0
                };
                label = if count > 1 {
                    "Remove Effects"
                } else {
                    "Remove Effect"
                }
                .to_owned();
                plan.request = Some(r);
                plan.selection = Some(s);
            }
            "paste" => {
                let (r, s) = model.paste_effects(caller, &layer)?;
                label = if s.ids.len() > 1 {
                    "Paste Effects"
                } else {
                    "Paste Effect"
                }
                .to_owned();
                plan.request = Some(r);
                plan.selection = Some(s);
            }
            "reorder" => {
                let index = ids
                    .iter()
                    .position(|s| s == id)
                    .ok_or_else(|| InspectorError::MissingEffect(id.into()))?;
                let next = (index as i64 + i64::from(direction()?)).clamp(0, ids.len() as i64 - 1)
                    as usize;
                plan.request = Some(model.reorder_effect(caller, &layer, id, next)?);
                label = "Reorder Effect".into();
            }
            "drop" => {
                plan.request = Some(model.drop_effect(
                    caller,
                    &layer,
                    id,
                    ordinal(intent.get("slot").ok_or(InspectorError::InvalidInput)?)?,
                )?);
                label = "Reorder Effect".into();
            }
            "action" => {
                let effect = model.effect(&layer, id)?;
                let index = ordinal(intent.get("index").ok_or(InspectorError::InvalidInput)?)?;
                let action = model
                    .color_actions(&effect)?
                    .into_iter()
                    .find(|a| a.index == index)
                    .ok_or(InspectorError::InvalidInput)?;
                let bindings = action
                    .keys
                    .iter()
                    .map(|key| PropertyId::new(&layer, format!("{id}.{key}")))
                    .collect::<Vec<_>>();
                let first = model
                    .binding_state(&Binding::Property(bindings[0].clone()), time)?
                    .value;
                let second = model
                    .binding_state(&Binding::Property(bindings[1].clone()), time)?
                    .value;
                let commands = bindings
                    .into_iter()
                    .zip([second, first])
                    .map(|(id, value)| {
                        let mut c = pm_kernel::commands::properties::SetProperty::new(
                            id.layer, id.path, value, time,
                        );
                        c.preserve_hand_edits = false;
                        pm_kernel::Command::Property(
                            pm_kernel::commands::properties::PropertyCommand::Set(c),
                        )
                    })
                    .collect();
                plan.request = Some(model.commands(caller, commands)?);
                label = action.label;
            }
            "reset" => {
                let effect = model.effect(&layer, id)?;
                let definition = model.saved_effect_definition(&effect).ok_or_else(|| {
                    InspectorError::MissingDefinition(text(&effect, "type").into())
                })?;
                let definition = model.contextual_effect_definition(&layer, definition, time)?;
                let commands: Vec<Command> = definition
                    .params
                    .iter()
                    .filter(|p| effect.get("p").and_then(|v| v.get(&p.key)).is_some())
                    .map(|p| {
                        // AE-style effect Reset: the default keyed at the playhead,
                        // existing animation kept. The parameter row's Reset clears it.
                        let mut c = pm_kernel::commands::properties::SetProperty::new(
                            &layer,
                            format!("{id}.{}", p.key),
                            p.default.clone(),
                            time,
                        );
                        c.preserve_hand_edits = false;
                        pm_kernel::Command::Property(
                            pm_kernel::commands::properties::PropertyCommand::Set(c),
                        )
                    })
                    .collect();
                if !commands.is_empty() {
                    plan.request = Some(model.commands(caller, commands)?);
                }
                label = format!("Reset {}", definition.label);
            }
            "add" => {
                let kind = text(intent, "definition");
                let definition = model
                    .definitions
                    .get(kind)
                    .ok_or_else(|| InspectorError::MissingDefinition(kind.into()))?;
                label = format!("Add {}", definition.label);
                let mut request = model.add_effect_at(caller, &layer, kind, time)?;
                if let Call::Transact {
                    body: WriteBody::Commands(commands),
                    ..
                } = &mut request.call
                {
                    for command in commands {
                        if let Command::Effect(EffectCommand::Add(add)) = command {
                            if let Some(slot) = intent.get("slot") {
                                add.index = Some(ordinal(slot)?.min(ids.len()));
                            }
                            // Values the new effect starts with, in the same
                            // Undo step (a curve made on its channel): plain
                            // values of the definition's own parameters only.
                            if let Some(initial) = intent.get("parameters") {
                                let initial =
                                    initial.as_object().ok_or(InspectorError::InvalidInput)?;
                                for (key, value) in initial.iter() {
                                    let param = add
                                        .definition
                                        .params
                                        .iter()
                                        .find(|p| *p.key == *key.to_string())
                                        .ok_or(InspectorError::InvalidInput)?;
                                    let fits = match value.as_f64() {
                                        Some(n) => {
                                            n.is_finite()
                                                && param.min.is_none_or(|m| n >= m)
                                                && param.max.is_none_or(|m| n <= m)
                                        }
                                        None => {
                                            value.as_bool().is_some() || value.as_str().is_some()
                                        }
                                    };
                                    if !fits {
                                        return Err(InspectorError::InvalidInput);
                                    }
                                    add.parameters.insert(key.clone(), value.clone());
                                }
                            }
                            plan.selection = Some(EffectSelection {
                                layer: Some(layer.clone()),
                                ids: vec![add.effect_id.clone()],
                                anchor: Some(add.effect_id.clone()),
                                focus: Some(add.effect_id.clone()),
                            });
                        }
                    }
                }
                if self.add_to_selection {
                    let others = model.selected_layers().to_vec();
                    for target in others {
                        if target == layer
                            || !model.editable(&target)
                            || matches!(text(&model.layer(&target)?, "type"), "audio" | "camera")
                        {
                            continue;
                        }
                        let extra = model.add_effect_at(caller, &target, kind, time)?;
                        if let (
                            Call::Transact {
                                body: WriteBody::Commands(all),
                                ..
                            },
                            Call::Transact {
                                body: WriteBody::Commands(batch),
                                ..
                            },
                        ) = (&mut request.call, extra.call)
                        {
                            all.extend(batch);
                        }
                    }
                }
                plan.request = Some(request);
            }
            "stops" => {
                let property = effect_property(model, &layer, &ids, id)?;
                let value = model.binding_state(&Binding::Property(property.clone()), time)?.value;
                let mut stops = read_stops(&value).ok_or(InspectorError::InvalidInput)?;
                label = match text(intent, "action") {
                    "reverse" => {
                        pm_fx_defs::ramp::reverse(&mut stops);
                        "Reverse Colors".to_owned()
                    }
                    "distribute" => {
                        pm_fx_defs::ramp::distribute(&mut stops);
                        "Space Colors Evenly".to_owned()
                    }
                    "remove" => {
                        let index = ordinal(intent.get("index").ok_or(InspectorError::InvalidInput)?)?;
                        if !pm_fx_defs::handles::delete_stop(&mut stops, index) {
                            return Err(InspectorError::InvalidInput);
                        }
                        "Remove Color".to_owned()
                    }
                    "preset" => {
                        let name = text(intent, "preset");
                        stops = pm_fx_defs::ramp::preset(name).ok_or(InspectorError::InvalidInput)?;
                        format!("{name} Colors")
                    }
                    _ => return Err(InspectorError::InvalidInput),
                };
                let mut set = pm_kernel::commands::properties::SetProperty::new(
                    property.layer,
                    property.path,
                    write_stops(&stops)?,
                    time,
                );
                set.preserve_hand_edits = false;
                plan.request = Some(model.commands(
                    caller,
                    vec![Command::Property(
                        pm_kernel::commands::properties::PropertyCommand::Set(set),
                    )],
                )?);
            }
            "parameter" => {
                let property = effect_property(model, &layer, &ids, id)?;
                let removing_animation = text(intent, "action") == "stopwatch";
                if removing_animation
                    && !model
                        .binding_state(&Binding::Property(property.clone()), time)?
                        .animated
                {
                    return Ok(plan.pin_document());
                }
                let action = match text(intent, "action") {
                    "diamond" => PropertyAction::Diamond,
                    "stopwatch" => PropertyAction::Stopwatch,
                    // v1 B367: keys and expression removed, then the static default.
                    "reset" => {
                        // The same saved-version, layer-sized default as the effect Reset.
                        let (fx, key) = property
                            .path
                            .split_once('.')
                            .ok_or(InspectorError::InvalidInput)?;
                        let effect = model.effect(&layer, fx)?;
                        let definition =
                            model.saved_effect_definition(&effect).ok_or_else(|| {
                                InspectorError::MissingDefinition(text(&effect, "type").into())
                            })?;
                        let definition =
                            model.contextual_effect_definition(&layer, definition, time)?;
                        let default = definition
                            .params
                            .into_iter()
                            .find(|p| p.key == key)
                            .map(|p| p.default);
                        PropertyAction::Reset(default)
                    }
                    _ => return Err(InspectorError::InvalidInput),
                };
                plan.request = Some(model.property_action(caller, &[property], action, time)?);
                label = match text(intent, "action") {
                    // Keep the kernel's exact action-specific undo name for diamond
                    // add/remove, rather than labelling a removal as an addition.
                    "diamond" => return Ok(plan.pin_document()),
                    "reset" => "Reset".into(),
                    _ => "Remove Animation".into(),
                };
            }
            _ => return Err(InspectorError::InvalidInput),
        }
        if let Some(Request {
            call:
                Call::Transact {
                    label: request_label,
                    ..
                },
            ..
        }) = &mut plan.request
        {
            *request_label = Some(label);
        }
        Ok(plan.pin_document())
    }
    pub fn acknowledge(
        &mut self,
        model: &mut Inspector,
        plan: Plan,
        ack: &pm_kernel::Ack,
    ) -> Result<(), InspectorError> {
        if matches!(ack.reply, Reply::Throw(_))
            || model.revision() != ack.revision
            || model.published.snapshot.doc_id != plan.document
        {
            return Err(InspectorError::InvalidInput);
        }
        if model.primary() == Some(&plan.layer)
            && let Some(selection) = plan.selection
        {
            let focus = selection.focus.clone();
            model.effects = selection;
            if self.range.end != usize::MAX {
                let layer = model.layer(&plan.layer)?;
                self.rebuild(model, &plan.layer, array(layer.get("fx")))?;
                if let Some(index) = focus.and_then(|id| {
                    self.flat
                        .iter()
                        .position(|r| r.id == format!("effect:{id}"))
                }) {
                    if index < self.range.start || index >= self.range.end {
                        self.range = index..index.saturating_add(96);
                    }
                }
            }
        }
        Ok(())
    }
}
fn ordinal(value: &Value) -> Result<usize, InspectorError> {
    let number = value.as_f64().ok_or(InspectorError::InvalidInput)?;
    if !number.is_finite()
        || number < 0.0
        || number.fract() != 0.0
        || number > (1u64 << 53) as f64 - 1.0
    {
        return Err(InspectorError::InvalidInput);
    }
    usize::try_from(number as u64).map_err(|_| InspectorError::InvalidInput)
}

fn enabled(
    model: &mut Inspector,
    layer: &str,
    effect: &Value,
    time: f64,
) -> Result<bool, InspectorError> {
    if effect.get("on").is_none() {
        return Ok(true);
    }
    Ok(model
        .binding_state(
            &Binding::Property(PropertyId::new(
                layer,
                format!("{}.$enabled", text(effect, "id")),
            )),
            time,
        )?
        .value
        .as_bool()
        != Some(false))
}
