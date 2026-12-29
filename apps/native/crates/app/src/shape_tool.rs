//! The Shape tool (Q): a drag in the viewer draws a rectangle, rounded
//! rectangle, ellipse, polygon or star (viewer.ts `startShape`/`createShape`).
//! With an unlocked, maskable layer selected a rectangle or ellipse becomes a
//! mask on it; otherwise a new shape layer.
use pm_kernel::{
    Command, LayerCommand, PropertyCommand, Published, QueryMirror,
    commands::{
        layers::AddLayer,
        masks::{MaskCommand, MaskShape},
        properties::SetProperty,
    },
    new_id,
};
use pm_model::{Map, Value};

/// A drawn box in composition pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeBox {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}
impl ShapeBox {
    /// `shapeBoxFromDrag`: Shift draws a square, Option draws from the centre.
    pub fn from_drag(start: [f64; 2], pointer: [f64; 2], from_center: bool, square: bool) -> Self {
        let (mut dx, mut dy) = (pointer[0] - start[0], pointer[1] - start[1]);
        if square {
            let size = dx.abs().max(dy.abs());
            dx = size.copysign(if dx < 0. { -1. } else { 1. });
            dy = size.copysign(if dy < 0. { -1. } else { 1. });
        }
        let near = if from_center {
            [start[0] - dx, start[1] - dy]
        } else {
            start
        };
        let far = [start[0] + dx, start[1] + dy];
        Self {
            x0: near[0].min(far[0]),
            y0: near[1].min(far[1]),
            x1: near[0].max(far[0]),
            y1: near[1].max(far[1]),
        }
    }
    pub fn w(&self) -> f64 {
        self.x1 - self.x0
    }
    pub fn h(&self) -> f64 {
        self.y1 - self.y0
    }
    /// The outline an ellipse drawn in this box follows.
    pub fn ellipse(&self, steps: usize) -> Vec<[f64; 2]> {
        let (cx, cy) = ((self.x0 + self.x1) / 2., (self.y0 + self.y1) / 2.);
        (0..steps)
            .map(|i| {
                let a = i as f64 / steps as f64 * std::f64::consts::TAU;
                [cx + self.w() / 2. * a.cos(), cy + self.h() / 2. * a.sin()]
            })
            .collect()
    }
    pub fn corners(&self) -> [[f64; 2]; 4] {
        [
            [self.x0, self.y0],
            [self.x1, self.y0],
            [self.x1, self.y1],
            [self.x0, self.y1],
        ]
    }
}
/// What the drawn box writes: the undo label, the commands and the layer to
/// select afterwards (a new shape layer; a mask keeps the selection).
pub struct ShapePlan {
    pub label: &'static str,
    pub commands: Vec<Command>,
    pub select: Option<String>,
}
pub fn ellipse_outline(shape: ShapeBox, steps: usize) -> Vec<[f64; 2]> {
    shape.ellipse(steps)
}
/// `None` for a box too small to draw (under half a pixel either way).
pub fn plan(published: &Published, shape: ShapeBox, time: f64, variant: &str) -> Option<ShapePlan> {
    if shape.w() < 0.5 || shape.h() < 0.5 {
        return None;
    }
    let defaults = pm_kernel::state::tool_defaults_from_ui(&published.ui_state).shape;
    let active_variant = if variant.is_empty() {
        defaults.variant.as_str()
    } else {
        variant
    };
    let (kind, name, label, radius) = match active_variant {
        "rounded" => ("rect", "Rounded", "Draw rounded", defaults.corner_radius),
        "ellipse" => ("ellipse", "Ellipse", "Draw ellipse", 0.),
        "polygon" => ("polygon", "Polygon", "Draw polygon", 0.),
        "star" => ("star", "Star", "Draw star", 0.),
        "line" => ("line", "Line", "Draw line", 0.),
        _ => ("rect", "Rect", "Draw rect", defaults.corner_radius),
    };
    // A selected layer takes the box as a mask (After Effects' Shape tools
    // over a selected layer); with none selected it is a new shape layer.
    let mask = match active_variant {
        "ellipse" => Some(MaskShape::Ellipse),
        "rect" | "rounded" | "" => Some(MaskShape::Rect),
        _ => None,
    };
    if let Some(plan) = mask.and_then(|m| mask_plan(published, shape, time, m)) {
        return Some(plan);
    }
    let id = new_id("L");
    let mut content = Map::new();
    content.insert("shape", Value::from(kind));
    // The shape is the drawn size at Scale 100%, as After Effects draws it:
    // a stroke keeps its width and corners stay round. v1 drew a 100 px
    // shape scaled to the drawn size; its projects open unchanged (a shape
    // is its own w and h times its Scale either way).
    content.insert("w", Value::Number(shape.w()));
    content.insert("h", Value::Number(shape.h()));
    content.insert("radius", Value::Number(radius));
    content.insert(
        "color",
        Value::from(if defaults.fill == "none" {
            "#00000000"
        } else {
            defaults.fill.as_str()
        }),
    );
    content.insert(
        "strokeColor",
        Value::from(if defaults.stroke == "none" {
            "#00000000"
        } else {
            defaults.stroke.as_str()
        }),
    );
    content.insert(
        "stroke",
        Value::Number(if defaults.stroke == "none" {
            0.0
        } else {
            defaults.stroke_width
        }),
    );
    content.insert("points", Value::Number(f64::from(defaults.sides)));
    let mut properties = Map::new();
    properties.insert("position.x", Value::Number((shape.x0 + shape.x1) / 2.));
    properties.insert("position.y", Value::Number((shape.y0 + shape.y1) / 2.));
    let place = crate::layer_commands::place_on_top(published, "shape", time, None);
    let add = AddLayer {
        id: id.clone(),
        layer_type: "shape".into(),
        comp: None,
        name: Some(name.into()),
        from: None,
        duration: None,
        content,
        properties,
        color: None,
        index: place.map(|(_, at)| at),
        parent: None,
        blend: None,
        motion_blur: None,
        visible: None,
        shy: None,
        collapsed: None,
        track: place.map(|(track, _)| track),
        time,
    };
    let mut commands: Vec<Command> = vec![LayerCommand::Add(Box::new(add)).into()];
    commands.extend(pm_panel_timeline::into_open_group(published, std::slice::from_ref(&id), time));
    Some(ShapePlan {
        label,
        commands,
        select: Some(id),
    })
}
/// The first selected layer takes the box as a mask when it can hold one.
fn mask_plan(
    published: &Published,
    shape: ShapeBox,
    time: f64,
    kind: MaskShape,
) -> Option<ShapePlan> {
    let layer = published.selection.layers().first()?.clone();
    let root = published.snapshot.root()?;
    let info = pm_kernel::model::list_layers(root, None)
        .into_iter()
        .find(|l| l.id == layer)?;
    // Shape layers too (v1 drew a new layer over them); layers with no
    // pixels of their own take no mask.
    if info.effectively_locked
        || matches!(info.kind.as_str(), "audio" | "null" | "camera" | "light")
    {
        return None;
    }
    let world = QueryMirror::new(published)
        .queries()
        .world_matrix(None, &layer, time)
        .ok()?;
    let first = crate::gizmo::inverse_point(&world, [shape.x0, shape.y0])?;
    let second = crate::gizmo::inverse_point(&world, [shape.x1, shape.y1])?;
    let mask = new_id("M");
    let mut commands: Vec<Command> = vec![
        MaskCommand::Add {
            layer_id: layer.clone(),
            mask_id: mask.clone(),
            shape: kind,
        }
        .into(),
    ];
    for (field, value) in [
        ("x", (first[0] + second[0]) / 2.),
        ("y", (first[1] + second[1]) / 2.),
        ("w", (second[0] - first[0]).abs()),
        ("h", (second[1] - first[1]).abs()),
        ("feather", 0.),
    ] {
        let mut set = SetProperty::new(
            &layer,
            format!("m.{mask}.{field}"),
            Value::Number(value),
            time,
        );
        set.preserve_hand_edits = false;
        commands.push(PropertyCommand::Set(set).into());
    }
    Some(ShapePlan {
        label: "Draw mask",
        commands,
        select: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_kernel::{KernelActor, KernelConfig, OpenSource, state::{StateOp, StateTransaction, UiState, merge_tool_defaults}};

    #[test]
    fn shape_tool_plan_consumes_ui_tool_defaults() {
        let project = pm_model::json::parse(
            r##"{"id":"P","compId":"C","name":"S","w":1920,"h":1080,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[]}"##,
        )
        .unwrap();
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        kernel.open("P", OpenSource::Untitled(project)).wait().unwrap().unwrap();
        let mut ui = UiState::default();
        merge_tool_defaults(
            &mut ui.tool,
            "shape",
            &pm_model::json::parse(
                r##"{"variant":"polygon","fill":"#FF5500","stroke":"#00AAFF","strokeWidth":5.0,"cornerRadius":18.0,"sides":7}"##,
            )
            .unwrap(),
        )
        .unwrap();
        kernel
            .state_transaction(StateTransaction {
                expected_revision: None,
                ops: vec![StateOp::Ui {
                    project: "P".into(),
                    next: ui,
                }],
            })
            .wait()
            .unwrap()
            .unwrap();
        let published = kernel.published("P").unwrap();
        let plan = plan(
            &published,
            ShapeBox {
                x0: 10.,
                y0: 20.,
                x1: 110.,
                y1: 120.,
            },
            0.,
            "",
        )
        .unwrap();
        let Command::Layer(LayerCommand::Add(add)) = &plan.commands[0] else {
            panic!("expected AddLayer");
        };
        assert_eq!(add.content.get("shape").and_then(Value::as_str), Some("polygon"));
        assert_eq!(add.content.get("color").and_then(Value::as_str), Some("#FF5500"));
        assert_eq!(add.content.get("strokeColor").and_then(Value::as_str), Some("#00AAFF"));
        assert_eq!(add.content.get("stroke").and_then(Value::as_f64), Some(5.0));
        assert_eq!(add.content.get("points").and_then(Value::as_f64), Some(7.0));
        actor.shutdown();
    }
}
