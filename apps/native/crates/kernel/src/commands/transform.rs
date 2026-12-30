//! Transform shortcuts that are not a single property write: nudges, anchor
//! centering, align and distribute, and placing a layer in the frame.
//!
//! Ports the arrow-key nudge (`extensions/keymap-default/keymap.ts`),
//! Center Anchor (Cmd+Option+Home, double-click on the Pan Behind tool) and
//! the alignment strip. Native alignment uses projected anchors; the frozen
//! Electron strip and pm_edit::align retain their original bounds semantics.

use super::properties::{self, SetProperty};
use super::{Cx, values};
use crate::error::CommandError;

/// Alignment edge or center (`pm_edit::align::Mode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignMode {
    Left,
    HorizontalCenter,
    Right,
    Top,
    VerticalCenter,
    Bottom,
}

impl AlignMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Left => "Align Left",
            Self::HorizontalCenter => "Align Horizontal Centres",
            Self::Right => "Align Right",
            Self::Top => "Align Top",
            Self::VerticalCenter => "Align Vertical Centres",
            Self::Bottom => "Align Bottom",
        }
    }
}

/// How Distribute spaces the layer anchors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spread {
    /// Anchors at equal steps along the mode's axis.
    Position(AlignMode),
    /// Equal spacing between anchors along the selected axis.
    HorizontalSpace,
    VerticalSpace,
}

impl Spread {
    pub fn label(self) -> &'static str {
        match self {
            Self::Position(m) => match m {
                AlignMode::Left | AlignMode::HorizontalCenter | AlignMode::Right => {
                    "Distribute Horizontally"
                }
                _ => "Distribute Vertically",
            },
            Self::HorizontalSpace => "Distribute Horizontally",
            Self::VerticalSpace => "Distribute Vertically",
        }
    }
}

/// How a layer is placed in the composition frame: its whole box visible
/// (Fit), the frame covered (Fill), or its size kept (Centre). Each centres
/// the box; Fit and Fill also scale it uniformly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameFit {
    Fit,
    Fill,
    Centre,
}

impl FrameFit {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fit => "Fit to Frame",
            Self::Fill => "Fill Frame",
            Self::Centre => "Centre in Frame",
        }
    }
    pub fn from_word(word: &str) -> Option<Self> {
        match word {
            "fit" | "frame" => Some(Self::Fit),
            "fill" => Some(Self::Fill),
            "centre" | "center" => Some(Self::Centre),
            _ => None,
        }
    }
    /// The uniform factor that takes a `w`×`h` box to the frame.
    pub fn factor(self, w: f64, h: f64, frame: (f64, f64)) -> f64 {
        let (fx, fy) = (frame.0 / w, frame.1 / h);
        match self {
            Self::Fit => fx.min(fy),
            Self::Fill => fx.max(fy),
            Self::Centre => 1.0,
        }
    }
}

/// One coordinate in the layer's local anchor point grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorAlignment {
    Start,
    Center,
    End,
}

impl AnchorAlignment {
    fn coordinate(self, start: f64, end: f64) -> f64 {
        match self {
            Self::Start => start,
            Self::Center => (start + end) / 2.,
            Self::End => end,
        }
    }
}

/// Transform commands. Locked layers are skipped.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum TransformCommand {
    /// Arrow keys (`nudgeSelection`): a screen-space move of (dx, dy) (one
    /// unit, ten with Shift) mapped into each layer's parent space, keyed at
    /// `time` when position is animated. Locked and audio layers are
    /// skipped. Label "Nudge".
    Nudge {
        layer_ids: Vec<String>,
        dx: f64,
        dy: f64,
        time: f64,
    },
    /// Center Anchor Point in layer content without moving the picture
    /// (`centerAnchor`). Locked layers and layers without bounds are
    /// skipped. Label "Center Anchor Point".
    CenterAnchor { layer_ids: Vec<String>, time: f64 },
    /// Vertically center Anchor Point (`anchor.y`) in layer content without
    /// moving the picture or changing `anchor.x` (e.g. keeping text alignment).
    CenterAnchorVertical { layer_ids: Vec<String>, time: f64 },
    /// Set the anchor on the layer's XY bounds, retaining its depth.
    SetAnchor {
        layer_ids: Vec<String>,
        x: AnchorAlignment,
        y: AnchorAlignment,
        time: f64,
    },
    /// Align the selected layers' projected anchor extent to the composition
    /// frame (preserving relative spacing across multi-layer selections).
    /// Position writes form one undo step.
    Align {
        layer_ids: Vec<String>,
        mode: AlignMode,
        time: f64,
    },
    /// Distribute: at least three editable layers;
    /// the outermost anchors stay.
    Distribute {
        layer_ids: Vec<String>,
        spread: Spread,
        time: f64,
    },
    /// Place each layer's box in the composition frame ([`FrameFit`]):
    /// scale (uniform, its flips kept) and position change, rotation and
    /// anchor stay. Audio, camera, light and adjustment layers are skipped.
    Frame {
        layer_ids: Vec<String>,
        fit: FrameFit,
        time: f64,
    },
}

impl TransformCommand {
    pub fn label(&self) -> String {
        match self {
            TransformCommand::Nudge { .. } => "Nudge",
            TransformCommand::CenterAnchor { .. }
            | TransformCommand::CenterAnchorVertical { .. } => "Center Anchor Point",
            TransformCommand::SetAnchor { .. } => "Set Anchor Point",
            TransformCommand::Align { mode, .. } => mode.label(),
            TransformCommand::Distribute { spread, .. } => spread.label(),
            TransformCommand::Frame { fit, .. } => fit.label(),
        }
        .to_owned()
    }

    pub(super) fn plan(&self, cx: &mut Cx<'_>) -> Result<(), CommandError> {
        use AnchorAlignment::Center;
        match self {
            TransformCommand::Nudge {
                layer_ids,
                dx,
                dy,
                time,
            } => nudge(cx, layer_ids, *dx, *dy, *time),
            TransformCommand::CenterAnchor { layer_ids, time } => {
                set_anchor(cx, layer_ids, *time, Some(Center), Center, true)
            }
            TransformCommand::CenterAnchorVertical { layer_ids, time } => {
                set_anchor(cx, layer_ids, *time, None, Center, false)
            }
            TransformCommand::SetAnchor { layer_ids, x, y, time } => {
                set_anchor(cx, layer_ids, *time, Some(*x), *y, false)
            }
            TransformCommand::Align {
                layer_ids,
                mode,
                time,
            } => align(cx, layer_ids, Some(kernel_mode(*mode)), None, *time),
            TransformCommand::Distribute {
                layer_ids,
                spread,
                time,
            } => {
                let spread = match spread {
                    Spread::Position(m) => pm_edit::align::Spread::Position(kernel_mode(*m)),
                    Spread::HorizontalSpace => pm_edit::align::Spread::HorizontalSpace,
                    Spread::VerticalSpace => pm_edit::align::Spread::VerticalSpace,
                };
                align(cx, layer_ids, None, Some(spread), *time)
            }
            TransformCommand::Frame {
                layer_ids,
                fit,
                time,
            } => frame(cx, layer_ids, *fit, *time),
        }
    }
}

/// [`TransformCommand::Frame`]: the box's centre lands on the frame's, and
/// Fit or Fill scale the box (as drawn, through any parent) to the frame.
fn frame(
    cx: &mut Cx<'_>,
    layer_ids: &[String],
    fit: FrameFit,
    time: f64,
) -> Result<(), CommandError> {
    use pm_eval::transform::apply;
    let time = values::finite(time, "time")?;
    for id in layer_ids {
        let loc = cx.find(id)?;
        if cx.check_lock(&loc, id).is_err() {
            continue;
        }
        let node = cx.layer_node(&loc)?;
        let kind = node.get("type").and_then(crate::model::str_of);
        if matches!(kind, Some("audio" | "camera" | "light" | "adjustment")) {
            continue;
        }
        let source = contained_source(cx, node);
        let mut measure = cx.measure(kind == Some("text"))?;
        let mut host = cx.bounds_host(node);
        let index = loc.index;
        let placed = cx.kernel(loc.comp_id.as_deref(), |edit| {
            edit.read(|s| {
                let l = &s.layers()[index];
                if s.is_3d_layer(l)? {
                    return Ok(None);
                }
                let Some(b) = s.bounds(l, time, &mut *measure, &mut *host)? else {
                    return Ok(None);
                };
                let parent = s.transform_parent_matrix(l, time, None)?;
                let local = s.local_matrix(l, time)?;
                let sx = s.channel(l, "scale.x", time)?.to_number();
                let sy = s.channel(l, "scale.y", time)?.to_number();
                let ax = s.channel(l, "anchor.x", time)?.to_number();
                let ay = s.channel(l, "anchor.y", time)?.to_number();
                let px = s.channel(l, "position.x", time)?.to_number();
                let py = s.channel(l, "position.y", time)?.to_number();
                Ok(Some((b, parent, local, [sx, sy, px, py], ax, ay, s.comp_size())))
            })
        })?;
        cx.check_fonts()?;
        let Some((b, parent, local, now, ax, ay, size)) = placed else {
            continue;
        };
        let [sx, sy, ..] = now;
        let (mut b, mut w, mut h) = ([b.x0, b.y0, b.x1, b.y1], b.x1 - b.x0, b.y1 - b.y0);
        // A picture contained in a box of another shape: what shows is the
        // picture, so that is what goes in the frame.
        if let Some((sw, sh)) = source.filter(|(sw, sh)| *sw > 0.0 && *sh > 0.0) {
            let k = (w / sw).min(h / sh);
            let (cx_, cy_) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
            (w, h) = (sw * k, sh * k);
            b = [cx_ - w / 2.0, cy_ - h / 2.0, cx_ + w / 2.0, cy_ + h / 2.0];
        }
        let det = parent[0] * parent[3] - parent[1] * parent[2];
        if !(w > 0.0 && h > 0.0 && sx != 0.0 && sy != 0.0 && det.abs() > 1e-12) {
            continue;
        }
        // The box as drawn now: each axis's length through the layer's and
        // its parents' linear parts.
        let linear = |m: &[f64; 6], v: (f64, f64)| (m[0] * v.0 + m[2] * v.1, m[1] * v.0 + m[3] * v.1);
        let length = |v: (f64, f64)| {
            let (x, y) = linear(&parent, linear(&local, v));
            x.hypot(y)
        };
        // Drawn length per unit of scale on each axis: one scale for both
        // keeps the picture's aspect (a stretched layer comes back unstretched).
        let (ux, uy) = (
            length((w, 0.0)) / sx.abs(),
            length((0.0, h)) / sy.abs(),
        );
        let (nx, ny) = match fit {
            FrameFit::Centre => (sx, sy),
            _ => {
                let s = fit.factor(ux, uy, size);
                (s.copysign(sx), s.copysign(sy))
            }
        };
        let (kx, ky) = (nx / sx, ny / sy);
        // The box centre, from the anchor, through the new local linear part.
        let offset = (((b[0] + b[2]) / 2.0 - ax) * kx, ((b[1] + b[3]) / 2.0 - ay) * ky);
        let (ox, oy) = linear(&local, offset);
        let inv = {
            let [a, bb, c, d, e, f] = parent;
            [d / det, -bb / det, -c / det, a / det, (c * f - d * e) / det, (bb * e - a * f) / det]
        };
        let (cx_, cy_) = apply(&inv, size.0 / 2.0, size.1 / 2.0);
        let writes = [
            ("scale.x", nx),
            ("scale.y", ny),
            ("position.x", cx_ - ox),
            ("position.y", cy_ - oy),
        ];
        for ((channel, value), old) in writes.into_iter().zip(now) {
            // Already there: no write, so a placed layer takes no undo step.
            if !value.is_finite() || (round(value) - old).abs() < 1e-6 {
                continue;
            }
            let mut c = SetProperty::new(id.clone(), channel, round(value), time);
            c.preserve_hand_edits = false;
            c.mark_intent = true;
            properties::set_property(cx, &c)?;
        }
    }
    Ok(())
}

/// An image or video layer's source size when its picture is contained
/// (`fit: contain`) in its box, from its media record.
fn contained_source(cx: &Cx<'_>, layer: &pm_model::Node) -> Option<(f64, f64)> {
    use crate::model::{number_of, str_of};
    let kind = layer.get("type").and_then(str_of)?;
    let d = layer.get("d")?;
    let fit = d.get("fit").map(|f| f.get("v").unwrap_or(f)).and_then(str_of);
    if !matches!(kind, "image" | "video") || fit != Some("contain") {
        return None;
    }
    let asset = d.get("asset").and_then(str_of)?;
    let record = cx.lookup(&["assets".into(), asset.into()])?;
    Some((record.get("w").and_then(number_of)?, record.get("h").and_then(number_of)?))
}

/// Six decimals: exact enough to land on the frame, short enough to read.
fn round(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

/// `nudgeSelection(PM, dx, dy)`: a world-space nudge mapped into each
/// layer's parent space (`worldNudgeToLocal`), keyed when animated.
fn nudge(
    cx: &mut Cx<'_>,
    layer_ids: &[String],
    dx: f64,
    dy: f64,
    time: f64,
) -> Result<(), CommandError> {
    let time = values::finite(time, "time")?;
    for id in layer_ids {
        let loc = cx.find(id)?;
        if cx.check_lock(&loc, id).is_err() {
            continue;
        }
        let (_, layer) = cx.layer(id)?;
        if values::text(&layer, "type") == Some("audio") {
            continue;
        }
        let index = loc.index;
        let matrix = cx.kernel(loc.comp_id.as_deref(), |edit| {
            edit.read(|s| {
                let l = &s.layers()[index];
                s.transform_parent_matrix(l, time, None)
            })
        })?;
        let det = matrix[0] * matrix[3] - matrix[1] * matrix[2];
        let (lx, ly) = if !det.is_finite() || det.abs() < 1e-9 {
            (0.0, 0.0)
        } else {
            (
                (dx * matrix[3] - dy * matrix[2]) / det,
                (dy * matrix[0] - dx * matrix[1]) / det,
            )
        };
        for (channel, d) in [("position.x", lx), ("position.y", ly)] {
            if d == 0.0 {
                continue;
            }
            let (_, now) = cx.layer(id)?;
            let Some(prop) = now.get("p").and_then(|p| p.get(channel)) else {
                continue;
            };
            let local = super::track::local_time(&now, time);
            let current =
                super::track::js_number(&super::keyframes::value_at(prop, local, channel));
            let mut c = SetProperty::new(id.clone(), channel, current + d, time);
            c.preserve_hand_edits = false;
            properties::set_property(cx, &c)?;
        }
    }
    Ok(())
}

fn kernel_mode(m: AlignMode) -> pm_edit::align::Mode {
    use pm_edit::align::Mode;
    match m {
        AlignMode::Left => Mode::Left,
        AlignMode::HorizontalCenter => Mode::HCenter,
        AlignMode::Right => Mode::Right,
        AlignMode::Top => Mode::Top,
        AlignMode::VerticalCenter => Mode::VCenter,
        AlignMode::Bottom => Mode::Bottom,
    }
}

/// Move the anchor within the layer's bounds and compensate position through
/// the local transform so the artwork stays put, including under a parent.
fn set_anchor(
    cx: &mut Cx<'_>,
    layer_ids: &[String],
    time: f64,
    horizontal: Option<AnchorAlignment>,
    vertical: AnchorAlignment,
    center_depth: bool,
) -> Result<(), CommandError> {
    let time = values::finite(time, "time")?;
    for id in layer_ids {
        let loc = cx.find(id)?;
        if cx.check_lock(&loc, id).is_err() {
            continue;
        }
        let is_text = cx
            .layer_node(&loc)?
            .get("type")
            .and_then(crate::model::str_of)
            == Some("text");
        let mut measure = cx.measure(is_text)?;
        let mut host = cx.bounds_host(cx.layer_node(&loc)?);
        let index = loc.index;
        let placement = cx.kernel(loc.comp_id.as_deref(), |edit| {
            edit.read(|s| {
                let l = &s.layers()[index];
                let Some(b) = s.bounds(l, time, &mut *measure, &mut *host)? else {
                    return Ok(None);
                };
                let cur_ax = s.channel(l, "anchor.x", time)?.to_number();
                let cur_ay = s.channel(l, "anchor.y", time)?.to_number();
                let next_x = horizontal.map_or(cur_ax, |a| a.coordinate(b.x0, b.x1));
                let next_y = vertical.coordinate(b.y0, b.y1);
                let dx = next_x - cur_ax;
                let dy = next_y - cur_ay;
                let x = s.channel(l, "position.x", time)?.to_number();
                let y = s.channel(l, "position.y", time)?.to_number();
                let mut out = Vec::with_capacity(6);
                if horizontal.is_some() {
                    out.push(("anchor.x", next_x));
                }
                out.push(("anchor.y", next_y));
                if pm_eval::node::truthy(pm_eval::node::member(Some(l), "threeD")) {
                    let cur_az = s.value3d(l, "anchor.z", time, 0.0)?;
                    let next_z = if center_depth {
                        b.z.map_or(cur_az, |(z0, z1)| (z0 + z1) / 2.0)
                    } else {
                        cur_az
                    };
                    let dz = next_z - cur_az;
                    let m = s.local3d(l, time)?;
                    let z = s.value3d(l, "position.z", time, 0.0)?;
                    if center_depth {
                        out.push(("anchor.z", next_z));
                    }
                    out.push(("position.x", x + m[0] * dx + m[4] * dy + m[8] * dz));
                    out.push(("position.y", y + m[1] * dx + m[5] * dy + m[9] * dz));
                    out.push(("position.z", z + m[2] * dx + m[6] * dy + m[10] * dz));
                    Ok(Some(out))
                } else {
                    let m = s.local_matrix(l, time)?;
                    out.push(("position.x", x + m[0] * dx + m[2] * dy));
                    out.push(("position.y", y + m[1] * dx + m[3] * dy));
                    Ok(Some(out))
                }
            })
        })?;
        cx.check_fonts()?;
        let Some(values) = placement else { continue };
        for (channel, value) in values {
            let mut c = SetProperty::new(id.clone(), channel, value, time);
            c.preserve_hand_edits = false;
            c.mark_intent = true;
            properties::set_property(cx, &c)?;
        }
    }
    Ok(())
}

/// Position coordinates mapped to composition pixels, including enclosing
/// groups, parenting and perspective. The layer's own anchor cancels its own
/// transform at this point, so its position is the point to project.
fn position_plane<'d>(
    s: &mut pm_eval::Scope<'_, 'd>,
    layer: &'d pm_model::Node,
    time: f64,
) -> pm_eval::JsResult<pm_eval::space3d::Mat3> {
    if s.is_3d_layer(layer)? {
        s.plane_matrix(layer, time, true)
    } else {
        let m = s.transform_parent_matrix(layer, time, None)?;
        Ok([m[0], m[1], 0.0, m[2], m[3], 0.0, m[4], m[5], 1.0])
    }
}

fn align(
    cx: &mut Cx<'_>,
    layer_ids: &[String],
    mode: Option<pm_edit::align::Mode>,
    spread: Option<pm_edit::align::Spread>,
    time: f64,
) -> Result<(), CommandError> {
    use pm_edit::align::{Mode, Spread};
    use pm_eval::space3d::{inverse_plane, project_point};
    let time = values::finite(time, "time")?;
    let Some(first) = layer_ids.first() else {
        return Ok(());
    };
    let comp = cx.find(first)?.comp_id;
    let mut indexes = Vec::new();
    for id in layer_ids {
        let loc = cx.find(id)?;
        if loc.comp_id == comp && cx.check_lock(&loc, id).is_ok() && !indexes.contains(&loc.index) {
            indexes.push(loc.index);
        }
    }
    let ids = cx.layer_ids(comp.as_deref());
    let (mut points, size) = cx.kernel(comp.as_deref(), |edit| {
        edit.read(|s| {
            let mut points = Vec::new();
            for &i in &indexes {
                let l = &s.layers()[i];
                if pm_eval::node::is_str(pm_eval::node::member(Some(l), "type"), "audio") {
                    continue;
                }
                let m = position_plane(s, l, time)?;
                if inverse_plane(&m).is_none() {
                    continue;
                }
                let x = s.value3d(l, "position.x", time, 0.0)?;
                let y = s.value3d(l, "position.y", time, 0.0)?;
                let (x, y) = project_point(&m, x, y);
                if !x.is_finite() || !y.is_finite() {
                    continue;
                }
                // Ancestors must be written first. Re-evaluate the child's plane
                // afterwards so selecting both never applies the parent's move twice.
                let mut ancestors = Vec::new();
                let mut pending = s.group_ancestors(l)?;
                pending.extend(s.parent_by_id(l));
                while let Some(p) = pending.pop() {
                    let Some(j) = s.layers().iter().position(|n| std::ptr::eq(n, p)) else {
                        continue;
                    };
                    if ancestors.contains(&j) {
                        continue;
                    }
                    ancestors.push(j);
                    pending.extend(s.group_ancestors(p)?);
                    pending.extend(s.parent_by_id(p));
                }
                points.push((i, x, y, ancestors.len()));
            }
            Ok((points, s.comp_size()))
        })
    })?;
    if points.is_empty() {
        return Ok(());
    }
    let horizontal = match (mode, spread) {
        (Some(m), _) | (_, Some(Spread::Position(m))) => {
            matches!(m, Mode::Left | Mode::HCenter | Mode::Right)
        }
        (_, Some(Spread::HorizontalSpace)) => true,
        _ => false,
    };
    let coordinate = |p: &(usize, f64, f64, usize)| if horizontal { p.1 } else { p.2 };
    let lo = points.iter().map(&coordinate).fold(f64::INFINITY, f64::min);
    let hi = points
        .iter()
        .map(&coordinate)
        .fold(f64::NEG_INFINITY, f64::max);
    let mut targets = Vec::new();
    if let Some(mode) = mode {
        let extent = if horizontal { size.0 } else { size.1 };
        let delta = match mode {
            Mode::Left | Mode::Top => 0.0 - lo,
            Mode::Right | Mode::Bottom => extent - hi,
            _ => extent / 2.0 - (lo + hi) / 2.0,
        };
        for &(i, x, y, depth) in &points {
            targets.push((
                i,
                if horizontal { x + delta } else { x },
                if horizontal { y } else { y + delta },
                depth,
            ));
        }
    } else {
        if points.len() < 3 {
            return Ok(());
        }
        points.sort_by(|a, b| coordinate(a).total_cmp(&coordinate(b)));
        for (k, &(i, x, y, depth)) in points.iter().enumerate() {
            let target = lo + (hi - lo) * k as f64 / (points.len() - 1) as f64;
            targets.push((
                i,
                if horizontal { target } else { x },
                if horizontal { y } else { target },
                depth,
            ));
        }
    }
    targets.sort_by_key(|p| p.3);
    for (i, x, y, _) in targets {
        let next = cx.kernel(comp.as_deref(), |edit| {
            edit.read(|s| {
                let l = &s.layers()[i];
                let m = position_plane(s, l, time)?;
                let Some(inv) = inverse_plane(&m) else {
                    return Ok(None);
                };
                let (x, y) = project_point(&inv, x, y);
                let old_x = s.value3d(l, "position.x", time, 0.0)?;
                let old_y = s.value3d(l, "position.y", time, 0.0)?;
                Ok(Some((x, y, old_x, old_y)))
            })
        })?;
        let Some((x, y, old_x, old_y)) = next else {
            continue;
        };
        for (channel, value, old) in [("position.x", x, old_x), ("position.y", y, old_y)] {
            if !value.is_finite() || (value - old).abs() < 1e-9 {
                continue;
            }
            let mut c = SetProperty::new(ids[i].clone(), channel, value, time);
            c.preserve_hand_edits = false;
            properties::set_property(cx, &c)?;
        }
    }
    Ok(())
}
