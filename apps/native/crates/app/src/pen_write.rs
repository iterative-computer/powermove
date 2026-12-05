//! Typed vector transactions, including the undo record for a point that
//! finishes an open drawing when the first point is clicked.
use super::{Mirroring, PointChange, Vertex};
use pm_kernel::{
    Ack, ActorHistoryMark, Call, Caller, Command, HistoryCall, KernelHandle, PropertyCommand,
    Reply, Request, SelectionCall, WriteBody,
    commands::{
        properties::SetProperty,
        vector::{PathEdit, PointEdit, VectorCommand, VectorStylePatch},
    },
};
use pm_model::{
    Value,
    schema::{Codec, PathPoint, PointMirroring, Prop, VectorPaint, VectorPaintKind, VectorStroke},
};

pub(super) fn set(layer: &str, channel: String, value: Value, time: f64) -> Command {
    let mut set = SetProperty::new(layer, channel, value, time);
    set.preserve_hand_edits = false;
    set.mark_intent = true;
    PropertyCommand::Set(set).into()
}

impl Vertex {
    pub(super) fn model(&self) -> PathPoint {
        PathPoint {
            id: Some(self.id.as_str().into()),
            x: Some(self.x),
            y: Some(self.y),
            in_x: Some(self.in_x),
            in_y: Some(self.in_y),
            out_x: Some(self.out_x),
            out_y: Some(self.out_y),
            mirroring: Some(match self.mirroring {
                Mirroring::None => PointMirroring::None,
                Mirroring::Angle => PointMirroring::Angle,
                Mirroring::AngleAndLength => PointMirroring::AngleAndLength,
            }),
            ..PathPoint::default()
        }
    }
}

pub(super) fn path_edit(layer: &str, path: &str, time: f64, edit: PathEdit) -> Command {
    VectorCommand::EditPath {
        layer_id: layer.into(),
        path_id: path.into(),
        time,
        edit,
    }
    .into()
}

pub(super) fn point_edits(layer: &str, edits: &[PointChange], time: f64) -> Vec<Command> {
    let Some(first) = edits.first() else {
        return vec![];
    };
    let points = edits
        .iter()
        .map(|edit| PointEdit {
            contour: edit.contour,
            point_id: edit.point.id.clone(),
            patch: PathPoint {
                id: None,
                ..edit.point.model()
            },
        })
        .collect();
    vec![path_edit(
        layer,
        &first.path,
        time,
        PathEdit::EditPoints(points),
    )]
}

pub(super) fn default_stroke() -> VectorStylePatch {
    VectorStylePatch {
        stroke_style: Some(VectorStroke {
            cap: Some(Prop::Static("round".into())),
            join: Some(Prop::Static("round".into())),
            ..VectorStroke::default()
        }),
        stroke_width: Some(6.),
        fill_enabled: Some(false),
        ..VectorStylePatch::default()
    }
}

pub(super) fn stroke_from_defaults(
    defaults: &pm_kernel::state::PenToolDefaults,
) -> VectorStylePatch {
    let has_stroke = defaults.stroke != "none" && !defaults.stroke.is_empty();
    let has_fill = defaults.fill != "none" && !defaults.fill.is_empty();
    VectorStylePatch {
        stroke_style: Some(VectorStroke {
            cap: Some(Prop::Static("round".into())),
            join: Some(Prop::Static("round".into())),
            ..VectorStroke::default()
        }),
        stroke_width: Some(if has_stroke {
            defaults.stroke_width
        } else {
            0.0
        }),
        stroke_paint: has_stroke.then(|| VectorPaint {
            kind: Some(VectorPaintKind::Solid),
            color: Some(Prop::Static(defaults.stroke.as_str().into())),
            ..VectorPaint::default()
        }),
        fill_enabled: Some(has_fill),
        fill_paint: has_fill.then(|| VectorPaint {
            kind: Some(VectorPaintKind::Solid),
            color: Some(Prop::Static(defaults.fill.as_str().into())),
            ..VectorPaint::default()
        }),
        ..VectorStylePatch::default()
    }
}

pub(super) fn apply_pen_defaults(
    published: &pm_kernel::Published,
    commands: &mut Vec<Command>,
    allow_close: bool,
) {
    let defaults = pm_kernel::state::tool_defaults_from_ui(&published.ui_state).pen;
    let has_new_path = commands.iter().any(|c| {
        matches!(
            c,
            Command::Mask(pm_kernel::commands::masks::MaskCommand::AddPath { .. })
        )
    });
    if has_new_path {
        for cmd in commands.iter_mut() {
            if let Command::Vector(VectorCommand::SetStyle { patch, .. }) = cmd {
                *patch = stroke_from_defaults(&defaults);
            }
        }
    }
    if allow_close && defaults.closed {
        let mut target: Option<(String, String, usize, f64, usize)> = None;
        let mut already_closed = false;
        for cmd in commands.iter() {
            if let Command::Vector(VectorCommand::EditPath {
                layer_id,
                path_id,
                time,
                edit,
            }) = cmd
            {
                match edit {
                    PathEdit::Append { contour, .. } => {
                        let entry = target.get_or_insert_with(|| {
                            (layer_id.clone(), path_id.clone(), *contour, *time, 0)
                        });
                        if entry.0 == *layer_id && entry.1 == *path_id && entry.2 == *contour {
                            entry.4 += 1;
                        }
                    }
                    PathEdit::SetClosed { closed: true, .. } => {
                        already_closed = true;
                    }
                    _ => {}
                }
            }
        }
        if !already_closed
            && let Some((layer_id, path_id, contour, time, count)) = target
            && count >= 2
        {
            commands.push(path_edit(
                &layer_id,
                &path_id,
                time,
                PathEdit::SetClosed {
                    contour,
                    closed: true,
                },
            ));
        }
    }
}

fn constant_prop<T: Codec>(prop: Option<Prop<T>>) -> Option<Prop<T>> {
    match prop? {
        Prop::Static(value) => Some(Prop::Static(value)),
        Prop::Animated(channel) => T::decode(channel.v?.encode()).ok().map(Prop::Static),
    }
}

pub(super) fn last_stroke(
    published: &pm_kernel::Published,
    layer: &str,
    path: &str,
) -> Option<VectorStylePatch> {
    let root = published.snapshot.root()?;
    let layer = pm_kernel::model::layer_at(root, &pm_kernel::model::find_layer(root, layer)?)?;
    let value = layer.to_value();
    let node = value
        .get("d")?
        .get("paths")?
        .as_array()?
        .iter()
        .find(|p| p.get("id").and_then(Value::as_str) == Some(path))?;
    let constant = |field| node.get("p")?.get(field)?.get("v");
    let style = node
        .get("strokeStyle")
        .or_else(|| value.get("d")?.get("strokeStyle"))
        .cloned()
        .and_then(|v| VectorStroke::decode(v).ok());
    let stroke_paint = node
        .get("strokePaint")
        .or_else(|| value.get("d")?.get("strokePaint"))
        .cloned()
        .and_then(|v| VectorPaint::decode(v).ok())
        .or_else(|| {
            Some(VectorPaint {
                kind: Some(VectorPaintKind::Solid),
                color: Some(Prop::Static(constant("stroke")?.as_str()?.into())),
                opacity: constant("strokeOpacity")
                    .and_then(Value::as_f64)
                    .map(Prop::Static),
                ..VectorPaint::default()
            })
        });
    let mut stroke = default_stroke();
    stroke.stroke_style = style
        .map(|mut style| {
            style.cap = constant_prop(style.cap);
            style.join = constant_prop(style.join);
            style.miter_limit = constant_prop(style.miter_limit);
            style.align = constant_prop(style.align);
            style.dash_offset = constant_prop(style.dash_offset);
            style
        })
        .or(stroke.stroke_style);
    stroke.stroke_paint = stroke_paint.map(|mut paint| {
        paint.color = constant_prop(paint.color);
        paint.opacity = constant_prop(paint.opacity);
        paint.x1 = constant_prop(paint.x1);
        paint.y1 = constant_prop(paint.y1);
        paint.x2 = constant_prop(paint.x2);
        paint.y2 = constant_prop(paint.y2);
        paint.radius = constant_prop(paint.radius);
        paint.focal_x = constant_prop(paint.focal_x);
        paint.focal_y = constant_prop(paint.focal_y);
        paint
    });
    stroke.stroke_width = constant("strokeWidth")
        .and_then(Value::as_f64)
        .or(stroke.stroke_width);
    Some(stroke)
}

pub(in crate::gizmo) struct VectorWrite {
    pub(super) label: &'static str,
    pub(super) commands: Vec<Command>,
    pub(super) select: Option<String>,
    pub(super) revision: u64,
    pub(super) history: VectorHistory,
}

pub(super) enum VectorHistory {
    Separate,
    DrawPoint,
    FinishPath(Option<PointHistory>),
}

#[derive(Clone)]
pub(in crate::gizmo) struct PointHistory {
    mark: ActorHistoryMark,
    revision: u64,
    applied: usize,
}

pub(in crate::gizmo) async fn write_vector(
    kernel: &KernelHandle,
    project: &str,
    mut edit: VectorWrite,
) -> (Result<Ack, String>, Option<PointHistory>) {
    if let Some(published) = kernel.published(project) {
        apply_pen_defaults(
            &published,
            &mut edit.commands,
            !matches!(edit.history, VectorHistory::DrawPoint),
        );
    }
    let request = |call| kernel.call(project, Request::new(Caller::native(), call));
    let squash = match &edit.history {
        VectorHistory::DrawPoint => request(Call::History(HistoryCall::Mark))
            .await
            .and_then(Result::ok)
            .and_then(|ack| match ack.reply {
                Reply::Mark(mark) => Some(mark),
                _ => None,
            }),
        VectorHistory::FinishPath(Some(previous)) => kernel
            .published(project)
            .filter(|p| p.revision() == previous.revision && p.history.applied == previous.applied)
            .map(|_| previous.mark.clone()),
        _ => None,
    };
    let selection = edit.select.map_or_else(
        || SelectionCall::Batch(vec![]),
        |id| SelectionCall::Layers {
            ids: vec![id],
            add: false,
        },
    );
    let call = Call::TransactWithSelection {
        label: Some(edit.label.into()),
        body: WriteBody::Commands(edit.commands),
        expected_revision: Some(edit.revision),
        selection,
    };
    let result = request(call)
        .await
        .ok_or_else(|| "Kernel closed".to_owned())
        .and_then(|r| r.map_err(|e| e.to_string()));
    let history = if let (Some(mark), Ok(ack)) = (squash, &result)
        && let Reply::Applied {
            revision,
            changed: true,
        } = &ack.reply
    {
        let revision = *revision;
        match edit.history {
            VectorHistory::DrawPoint => kernel
                .published(project)
                .filter(|p| {
                    p.revision() == revision && p.history.undo_label.as_deref() == Some(edit.label)
                })
                .map(|p| PointHistory {
                    mark,
                    revision,
                    applied: p.history.applied,
                }),
            VectorHistory::FinishPath(_) => {
                // Close belongs to the most recent point, provided another
                // document edit or navigation did not intervene.
                let _ = request(Call::History(HistoryCall::Squash {
                    mark,
                    label: "Draw path vertex".into(),
                    expected_revision: revision,
                }))
                .await;
                None
            }
            VectorHistory::Separate => None,
        }
    } else {
        None
    };
    (result, history)
}

pub(super) fn path_name(p: &pm_kernel::Published) -> String {
    let used = p
        .snapshot
        .root()
        .map(|root| pm_kernel::model::layer_names(root, None))
        .unwrap_or_default();
    let highest = used
        .iter()
        .filter_map(|(_, name)| name.strip_prefix("Path ")?.parse::<u64>().ok())
        .max();
    format!("Path {}", highest.unwrap_or(0).saturating_add(1))
}

#[cfg(test)]
mod tests {
    use super::{Prop, default_stroke};

    #[test]
    fn vector_pen_default_stroke_is_round_without_a_fill() {
        let stroke = default_stroke();
        assert_eq!(stroke.stroke_width, Some(6.));
        assert_eq!(stroke.fill_enabled, Some(false));
        let style = stroke.stroke_style.unwrap();
        let round = Some(Prop::Static("round".into()));
        assert_eq!(style.cap, round);
        assert_eq!(style.join, round);
    }

    #[test]
    fn stroke_from_defaults_applies_pen_tool_defaults() {
        let mut defaults = pm_kernel::state::PenToolDefaults::default();
        defaults.stroke = "#112233".into();
        defaults.stroke_width = 9.5;
        defaults.fill = "#AABBCC".into();
        defaults.closed = true;
        let patch = super::stroke_from_defaults(&defaults);
        assert_eq!(patch.stroke_width, Some(9.5));
        assert_eq!(patch.fill_enabled, Some(true));
        assert_eq!(
            patch.stroke_paint.unwrap().color,
            Some(Prop::Static("#112233".into()))
        );
        assert_eq!(
            patch.fill_paint.unwrap().color,
            Some(Prop::Static("#AABBCC".into()))
        );

        let none_fill = pm_kernel::state::PenToolDefaults {
            fill: "none".into(),
            stroke: "none".into(),
            ..defaults
        };
        let patch = super::stroke_from_defaults(&none_fill);
        assert_eq!(patch.stroke_width, Some(0.0));
        assert_eq!(patch.fill_enabled, Some(false));
        assert!(patch.stroke_paint.is_none());
        assert!(patch.fill_paint.is_none());
    }
}
