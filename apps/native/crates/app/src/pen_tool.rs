//! Vector canvas input. Model reads run off the main thread and the kernel
//! receives one transaction per completed pointer gesture.
use super::{GizmoSurface, Job, Tool, inverse_point, transform};
use gpui::{prelude::*, *};
use pm_kernel::{
    Command, LayerCommand, MaskCommand,
    commands::{
        layers::AddLayer,
        vector::{PathEdit, VectorCommand},
    },
    new_id,
};
use pm_model::{
    Map, Value,
    schema::{MorphDirection, MorphPointPair, PathGeometry, PathMorph},
};
use std::collections::HashSet;

#[path = "pen_geometry.rs"]
mod geometry;
use geometry::{
    Mirroring, SegmentHit, add, angle_snap, length, local_delta, point_hit, segment_hit, sub,
};

#[path = "pen_read.rs"]
mod read;
use read::{path_contours, read_pen, snap_points};

#[path = "pen_write.rs"]
mod write;
pub(super) use write::{PointHistory, VectorWrite, write_vector};
use write::{VectorHistory, default_stroke, last_stroke, path_edit, path_name, point_edits, set};

#[path = "pen_overlay.rs"]
mod overlay;

/// Layers a path can mask (shape layers hold paths themselves).
const MASKABLE: [&str; 6] = ["shape", "text", "solid", "image", "video", "precomp"];
/// Grab radius around vertices and tangent ends, display points.
const REACH: f64 = 8.;

/// Pointer input the Pen holds until a read that includes its own last
/// press has landed: a press acts on the path as that press left it, never
/// on an older read (four quick clicks drew one vertex, and a press replayed
/// after its release left a tangent following the pointer).
pub enum PenInput {
    Down(MouseDownEvent, [f64; 2], f64),
    Move(MouseMoveEvent, [f64; 2], bool),
    Up(bool),
    Finish { edit: bool },
    Key(PointKey),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Vertex {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub in_x: f64,
    pub in_y: f64,
    pub out_x: f64,
    pub out_y: f64,
    mirroring: Mirroring,
    generated: bool,
}
/// One editable path: a shape layer's (`g.<id>`) or a mask's (`mp.<id>`).
#[derive(Clone, Debug)]
pub struct Target {
    pub prefix: String,
    pub path: String,
    /// Path space → composition.
    pub matrix: [f64; 6],
    pub closed: bool,
    pub vertices: Vec<Vertex>,
    contour: usize,
}
#[derive(Clone, Debug)]
pub struct PenPose {
    pub layer: String,
    pub kind: String,
    name: String,
    preset: bool,
    /// Locked layers (or inside locked groups) take no path edits.
    pub locked: bool,
    /// Layer space → composition, for a new path's first vertex.
    pub world: [f64; 6],
    pub targets: Vec<Target>,
    animation: Vec<PathAnimation>,
}
#[derive(Clone, Debug)]
struct PathAnimation {
    path: String,
    keys: Vec<PathKey>,
}

#[derive(Clone, Debug)]
struct PathKey {
    id: String,
    time: f64,
    contours: Vec<Target>,
    geometry: PathGeometry,
    morph: Option<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Point,
    In,
    Out,
}
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub target: usize,
    pub index: usize,
    pub side: Side,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SelectedPoint {
    contour: usize,
    id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Selection {
    layer: String,
    path: String,
    points: Vec<SelectedPoint>,
}

impl Selection {
    fn new(layer: &str, path: &str) -> Self {
        Self {
            layer: layer.into(),
            path: path.into(),
            points: vec![],
        }
    }

    fn ids(&self, target: &Target) -> HashSet<&str> {
        if self.path != target.path {
            return HashSet::new();
        }
        self.points
            .iter()
            .filter(|p| p.contour == target.contour)
            .map(|p| p.id.as_str())
            .collect()
    }

    fn pick(&mut self, point: SelectedPoint, extend: bool) {
        if !extend {
            self.points = vec![point];
        } else if let Some(index) = self.points.iter().position(|p| *p == point) {
            self.points.remove(index);
        } else {
            self.points.push(point);
        }
    }
}

impl Target {
    fn point_ref(&self, index: usize) -> SelectedPoint {
        SelectedPoint {
            contour: self.contour,
            id: self.vertices[index].id.clone(),
        }
    }
}

#[derive(Clone)]
pub(super) struct Drawing {
    layer: String,
    path: String,
    contour: usize,
    prepend: bool,
    center_anchor: bool,
}

impl Drawing {
    fn extends(&self, layer: &str, target: &Target) -> bool {
        !target.closed
            && self.layer == layer
            && self.path == target.path
            && self.contour == target.contour
    }

    fn endpoint(&self, target: &Target, start: bool) -> usize {
        if self.prepend == start {
            target.vertices.len().saturating_sub(1)
        } else {
            0
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Ghosts {
    #[default]
    Off,
    Previous,
    Both,
}

impl Ghosts {
    pub(crate) fn from_name(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "previous" => Some(Self::Previous),
            "both" => Some(Self::Both),
            _ => None,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Previous => "previous",
            Self::Both => "both",
        }
    }
    fn next(self) -> Self {
        match self {
            Self::Off => Self::Previous,
            Self::Previous => Self::Both,
            Self::Both => Self::Off,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum PointKey {
    All,
    Step(i64),
    Nudge([f64; 2]),
    Delete,
    Key,
    Jump(i64),
    Ghosts,
    Undo,
}

#[derive(Clone, Copy)]
enum Hover {
    Point(Hit),
    Segment(SegmentHit),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum PenCursor {
    Pen,
    Close,
    Insert,
    Continue,
}

struct DrawGesture {
    drawing: Drawing,
    target: Target,
    mask: Option<String>,
    add_layer: Option<AddLayer>,
    preset: Option<String>,
    start: [f64; 2],
    point: [f64; 2],
    raw_handle: [f64; 2],
    handle: [f64; 2],
    opposite: [f64; 2],
    last: [f64; 2],
    split: bool,
}

impl DrawGesture {
    fn update(
        &mut self,
        at: [f64; 2],
        reposition: bool,
        angle: bool,
        break_mirror: bool,
        snap: impl FnOnce([f64; 2]) -> [f64; 2],
    ) {
        let delta = sub(at, self.last);
        self.last = at;
        if reposition {
            self.start = add(self.start, delta);
            self.point = snap(self.start);
            return;
        }
        self.split |= break_mirror;
        self.raw_handle = add(self.raw_handle, delta);
        self.handle = if angle {
            angle_snap([0.; 2], self.raw_handle)
        } else {
            self.raw_handle
        };
        if !self.split {
            self.opposite = sub([0.; 2], self.handle);
        }
    }

    fn point(&self, id: String) -> Option<Vertex> {
        let [x, y] = inverse_point(&self.target.matrix, self.point)?;
        let mut point = Vertex {
            id,
            x,
            y,
            ..Vertex::default()
        };
        let side = if self.drawing.prepend {
            Side::In
        } else {
            Side::Out
        };
        point.set_tangent(side, local_delta(&self.target.matrix, self.handle)?);
        let opposite = if side == Side::In {
            Side::Out
        } else {
            Side::In
        };
        point.set_tangent(opposite, local_delta(&self.target.matrix, self.opposite)?);
        if !self.split && length(self.handle) > 0. {
            point.mirroring = Mirroring::AngleAndLength;
        }
        Some(point)
    }
}

enum PointerEdit {
    Draw(Box<DrawGesture>),
    Move {
        points: Vec<PointChange>,
        snap_from: [f64; 2],
        click: Option<Selection>,
    },
    Handle {
        target: Target,
        point: Vertex,
        side: Side,
        split: bool,
        opposite: [f64; 2],
    },
    Segment {
        target: Target,
        segment: SegmentHit,
        bend: bool,
    },
    Marquee {
        extend: bool,
        selection: Option<Selection>,
    },
    MorphStart {
        edit: MorphEdit,
        choices: Vec<[f64; 2]>,
        preview: Option<usize>,
    },
    MorphDirection(MorphEdit),
    MorphMatch {
        edit: MorphEdit,
        source: overlay::MorphAnchor,
        choices: Vec<overlay::MorphAnchor>,
        preview: Option<usize>,
    },
}

struct MorphEdit {
    layer: String,
    path: String,
    time: f64,
    settings: PathMorph,
}

pub(super) struct PenDrag {
    edit: PointerEdit,
    origin: Point<Pixels>,
    at: [f64; 2],
    now: [f64; 2],
    time: f64,
    scale: f64,
    revision: u64,
    moved: bool,
    layer: String,
    preview: Vec<PointChange>,
}

#[derive(Clone)]
struct PointChange {
    path: String,
    contour: usize,
    matrix: [f64; 6],
    point: Vertex,
}

impl PointChange {
    fn new(target: &Target, point: Vertex) -> Self {
        Self {
            path: target.path.clone(),
            contour: target.contour,
            matrix: target.matrix,
            point,
        }
    }

    fn move_by(mut self, delta: [f64; 2]) -> Option<Self> {
        self.point.move_by(local_delta(&self.matrix, delta)?);
        Some(self)
    }
}

fn close_action(open: bool, edit: bool) -> Option<&'static str> {
    if edit {
        Some("toolEditPoints")
    } else if !open {
        Some("toolSelect")
    } else {
        None
    }
}

impl GizmoSurface {
    pub(crate) fn finish_pen(&mut self, edit: bool, cx: &mut Context<Self>) {
        if !self.pen_waiting.is_empty() {
            self.pen_waiting.push_back(PenInput::Finish { edit });
            return;
        }
        self.finish_pen_now(edit, cx);
    }

    fn finish_pen_now(&mut self, edit: bool, cx: &mut Context<Self>) {
        self.pen_release(true, cx);
        let open = self.pen_active.take().is_some();
        self.pen_point_history = None;
        if (!edit || open || self.pen.as_ref().is_some_and(|p| !p.targets.is_empty()))
            && let Some(action) = close_action(open, edit)
        {
            self.host.command(action, cx);
        }
        cx.notify();
    }

    pub(super) fn pen_reread(&mut self, cx: &mut Context<Self>) {
        self.pen_read.bump();
        let tool = self.host.tool(cx);
        let mode_changed =
            std::mem::replace(&mut self.pen_editing, tool.edits_points()) != tool.edits_points();
        let show_morph = tool == Tool::Select
            && self
                .kernel
                .published(&self.project)
                .is_some_and(|p| !p.selection.keys().is_empty());
        if !tool.is_vector() && !show_morph {
            self.pen_ready = false;
            self.pen_active = None;
            self.pen_waiting.clear();
            self.pen_drag = None;
            self.pen_selection = None;
            self.pen_pointer = None;
            self.pen_target_request = None;
            self.pen_conversion = None;
            self.pen_point_history = None;
            self.pen_added_key = None;
            self.pen_snaps = None;
            if self.pen.take().is_some() || mode_changed {
                self.host.vector_changed(cx);
                cx.notify();
            }
            return;
        }
        if mode_changed {
            self.pen_conversion = None;
            self.host.vector_changed(cx);
        }
        if tool != Tool::Pen {
            self.pen_active = None;
        }
        let Some(ticket) = self.pen_read.start(()) else {
            return;
        };
        let own_work = self.busy || !self.queue.is_empty() || self.pen_drag.is_some();
        let kernel = self.kernel.clone();
        let project = self.project.clone();
        let time = self.host.time(cx);
        let previous_revision = self.pen_revision;
        let needs_snaps = self.pen_snaps.is_none() || self.pen_time != time;
        let snap_enabled = tool.is_vector() && self.snapping_enabled && !self.host.playing(cx);
        let stroke_source = self.pen_stroke_source.clone();
        cx.spawn(async move |this, cx| {
            let (pose, snap_points, selected_keys, stroke, revision) = cx
                .background_executor()
                .spawn(async move {
                    let Some(p) = kernel.published(&project) else {
                        return (None, None, vec![], None, 0);
                    };
                    let pose = read_pen(&p, time);
                    let snap_points = (snap_enabled
                        && (needs_snaps || p.revision() != previous_revision))
                        .then(|| snap_points(&p, time));
                    let keys = pose.as_ref().map_or_else(Vec::new, |pose| {
                        p.selection
                            .keys()
                            .iter()
                            .filter(|key| p.selection.key_selected(&pose.layer, key))
                            .cloned()
                            .collect()
                    });
                    let stroke =
                        stroke_source.and_then(|(layer, path)| last_stroke(&p, &layer, &path));
                    (pose, snap_points, keys, stroke, p.revision())
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                s.pen_read.end();
                if !s.pen_read.is_current(ticket) {
                    if s.pen_read.take_pending().is_some() {
                        s.pen_reread(cx);
                    }
                    return;
                }
                let own_work = own_work || s.busy || !s.queue.is_empty() || s.pen_drag.is_some();
                if !own_work
                    && s.pen_active.as_ref().is_some_and(|active| {
                        !pose
                            .as_ref()
                            .is_some_and(|p| p.targets.iter().any(|t| active.extends(&p.layer, t)))
                    })
                {
                    s.pen_active = None;
                }
                if let Some(points) = snap_points {
                    s.pen_snaps = Some(points);
                }
                if let Some(stroke) = stroke {
                    s.pen_stroke = Some(stroke);
                }
                s.pen_keys = selected_keys;
                if (time - s.pen_time).abs() > 1e-6 {
                    s.pen_added_key = None;
                }
                if s.pen_editing
                    && let Some(previous) = s.pen.as_ref()
                    && let Some(pose) = pose.as_ref().filter(|pose| pose.layer == previous.layer)
                    && let Some(selection) = &s.pen_selection
                    && let Some(at) = added_key(previous, pose, &selection.path, time)
                {
                    s.pen_added_key = Some(at);
                }
                s.pen_time = time;
                s.pen_revision = revision;
                let old_matrix = s.pen_matrix();
                s.pen = pose;
                let needs_facts = old_matrix != s.pen_matrix();
                s.pen_ready = !own_work;
                if tool.edits_points()
                    && !own_work
                    && let Some(layer) = s
                        .pen
                        .as_ref()
                        .filter(|p| p.preset)
                        .map(|pose| pose.layer.clone())
                {
                    if s.pen_conversion.as_ref() == Some(&layer) {
                        // Undo restores the preset. Leave editing so a read
                        // cannot immediately convert the restored shape again.
                        s.host.command("toolSelect", cx);
                        return;
                    }
                    s.pen_conversion = Some(layer.clone());
                    let command = VectorCommand::ConvertShape {
                        layer_id: layer,
                        path_id: new_id("path"),
                        time,
                    };
                    s.pen_transact("Convert shape to path", vec![command.into()], None, cx);
                    return;
                }
                if !own_work {
                    s.reconcile_points(cx);
                }
                if needs_facts {
                    s.host.vector_changed(cx);
                }
                cx.notify();
                s.pen_drain(cx);
            });
        })
        .detach();
    }

    fn reconcile_points(&mut self, cx: &mut Context<Self>) {
        let Some(pose) = self.pen.as_ref() else {
            self.set_point_selection(None, cx);
            return;
        };
        let requested = self.pen_target_request.take();
        let key_path = pose
            .animation
            .iter()
            .find(|a| a.keys.iter().any(|k| self.pen_keys.contains(&k.id)))
            .map(|a| &a.path);
        let path = requested.as_ref().or(key_path).or_else(|| {
            self.pen_selection
                .as_ref()
                .filter(|s| s.layer == pose.layer)
                .map(|s| &s.path)
        });
        let Some(target) = pose
            .targets
            .iter()
            .find(|t| {
                path.is_some_and(|path| {
                    path == &t.path || path.trim_end_matches(".path") == t.prefix
                })
            })
            .or_else(|| pose.targets.first())
        else {
            self.set_point_selection(None, cx);
            return;
        };
        let mut selection = self
            .pen_selection
            .clone()
            .filter(|s| s.layer == pose.layer && s.path == target.path)
            .unwrap_or_else(|| Selection::new(&pose.layer, &target.path));
        selection.points.retain(|point| {
            pose.targets.iter().any(|t| {
                t.path == selection.path
                    && t.contour == point.contour
                    && t.vertices.iter().any(|v| v.id == point.id)
            })
        });
        self.set_point_selection(Some(selection), cx);
    }

    pub(crate) fn request_pen_path(&mut self, path: String) {
        self.pen_target_request = Some(path);
    }

    fn set_point_selection(&mut self, selection: Option<Selection>, cx: &mut Context<Self>) {
        if self.pen_selection != selection {
            self.pen_selection = selection;
            self.host.vector_changed(cx);
            cx.notify();
        }
    }

    pub(crate) fn point_edit_layer(&self) -> Option<String> {
        self.pen_selection
            .as_ref()
            .filter(|_| self.pen_editing)
            .map(|s| s.layer.clone())
    }

    fn pen_matrix(&self) -> Option<[f64; 6]> {
        let selection = self.pen_selection.as_ref()?;
        let pose = self
            .pen
            .as_ref()
            .filter(|pose| pose.layer == selection.layer)?;
        pose.targets
            .iter()
            .find(|target| target.path == selection.path)
            .map(|target| target.matrix)
    }

    pub(crate) fn vector_facts(&self, editing: bool) -> (serde_json::Value, serde_json::Value) {
        let selection = self.pen_selection.as_ref().filter(|_| editing).map(|s| {
            let matrix = self.pen_matrix();
            serde_json::json!({
                "layer": s.layer, "path": s.path, "matrix": matrix, "points": s.points.iter()
                    .map(|p| serde_json::json!({"id": p.id, "contour": p.contour})).collect::<Vec<_>>()
            })
        });
        let ghosts: serde_json::Map<_, _> = self
            .pen_ghosts
            .iter()
            .map(|(layer, mode)| (layer.clone(), mode.name().into()))
            .collect();
        (selection.unwrap_or_default(), ghosts.into())
    }

    pub(crate) fn set_pen_ghosts(
        &mut self,
        layer: String,
        name: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mode) = Ghosts::from_name(name) else {
            return false;
        };
        if self.pen_ghosts.insert(layer, mode) != Some(mode) {
            self.host.vector_changed(cx);
            cx.notify();
        }
        true
    }

    fn pen_drain(&mut self, cx: &mut Context<Self>) {
        while let Some(next) = self.pen_waiting.front() {
            if !self.pen_ready && matches!(next, PenInput::Down(..) | PenInput::Key(..)) {
                break;
            }
            match self.pen_waiting.pop_front().unwrap() {
                PenInput::Down(event, at, scale) => self.pen_press(&event, at, scale, cx),
                PenInput::Move(event, at, space) => {
                    self.pen_drag_to(&event, at, space, cx);
                }
                PenInput::Up(commit) => {
                    self.pen_release(commit, cx);
                }
                PenInput::Finish { edit } => self.finish_pen_now(edit, cx),
                PenInput::Key(action) => self.point_key_now(action, cx),
            }
        }
    }

    pub(super) fn pen_down(
        &mut self,
        event: &MouseDownEvent,
        at: [f64; 2],
        scale: f64,
        cx: &mut Context<Self>,
    ) {
        if self.host.playing(cx) {
            self.host.pause(cx);
        }
        if !self.pen_ready || !self.pen_waiting.is_empty() {
            self.pen_waiting
                .push_back(PenInput::Down(event.clone(), at, scale));
            if !self.busy && self.queue.is_empty() {
                self.pen_reread(cx);
            }
            return;
        }
        self.pen_press(event, at, scale, cx);
    }

    fn vector_hover(&self, pose: &PenPose, at: [f64; 2], scale: f64, tool: Tool) -> Option<Hover> {
        let handles = self
            .pen_selection
            .as_ref()
            .filter(|_| tool.edits_points() && tool != Tool::Cut)
            .map(|s| pose.targets.iter().map(|t| s.ids(t)).collect::<Vec<_>>());
        let points = point_hit(&pose.targets, at, scale, |i, index, side| {
            handles
                .as_ref()
                .is_some_and(|ids| pose.targets[i].handle_visibility(index, side, &ids[i]) > 0.)
        });
        if let Some(hit) = points {
            return Some(Hover::Point(hit));
        }
        (tool != Tool::Cut)
            .then(|| segment_hit(&pose.targets, at, scale))
            .flatten()
            .map(Hover::Segment)
    }

    fn pen_cursor(&self, at: [f64; 2], scale: f64) -> PenCursor {
        let Some(pose) = &self.pen else {
            return PenCursor::Pen;
        };
        match self.vector_hover(pose, at, scale, Tool::Pen) {
            Some(Hover::Point(hit)) => {
                let t = &pose.targets[hit.target];
                if let Some(drawing) = self
                    .pen_active
                    .as_ref()
                    .filter(|d| d.extends(&pose.layer, t))
                {
                    if t.vertices.len() >= 2 && hit.index == drawing.endpoint(t, true) {
                        return PenCursor::Close;
                    }
                } else if !t.closed && (hit.index == 0 || hit.index + 1 == t.vertices.len()) {
                    return PenCursor::Continue;
                }
                PenCursor::Pen
            }
            Some(Hover::Segment(_)) => PenCursor::Insert,
            None => PenCursor::Pen,
        }
    }

    pub(super) fn pen_cursor_style(&self, at: [f64; 2], scale: f64) -> CursorStyle {
        #[cfg(target_os = "macos")]
        use {
            objc2::AnyThread,
            objc2_app_kit::{NSCursor, NSImage},
            objc2_foundation::{NSData, NSPoint, NSSize},
        };
        if self.pen.as_ref().is_some_and(|p| p.locked) {
            return CursorStyle::OperationNotAllowed;
        }
        #[cfg(not(target_os = "macos"))]
        return CursorStyle::Crosshair;
        #[cfg(target_os = "macos")]
        let mark = if self.pen_drag.is_none() {
            self.pen_cursor(at, scale)
        } else {
            PenCursor::Pen
        } as u8;
        #[cfg(target_os = "macos")]
        let accent = self.tokens.colors.accent;
        #[cfg(target_os = "macos")]
        let key = (u64::from(accent) << 8) | u64::from(mark);
        #[cfg(target_os = "macos")]
        gpui_macos::register_cursor(key, || {
            let png = pm_shell::icons::pen_cursor_png(mark, accent)?;
            let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&png))?;
            image.setSize(NSSize::new(23., 23.));
            Some(NSCursor::initWithImage_hotSpot(
                NSCursor::alloc(),
                &image,
                NSPoint::new(3., 16.),
            ))
        })
    }

    pub(super) fn point_cursor(&self, at: [f64; 2], scale: f64, tool: Tool) -> CursorStyle {
        if tool == Tool::Cut {
            return CursorStyle::Split;
        }
        if self.morph_press(at, scale).is_some() {
            return CursorStyle::PointingHand;
        }
        match self
            .pen
            .as_ref()
            .and_then(|pose| self.vector_hover(pose, at, scale, tool))
        {
            Some(Hover::Point(_)) => CursorStyle::Move,
            Some(Hover::Segment(_)) if tool == Tool::Bend => CursorStyle::OpenHand,
            Some(Hover::Segment(_)) => CursorStyle::Crosshair,
            None => CursorStyle::Arrow,
        }
    }

    fn pen_press(
        &mut self,
        event: &MouseDownEvent,
        at: [f64; 2],
        scale: f64,
        cx: &mut Context<Self>,
    ) {
        let tool = self.host.tool(cx);
        if !tool.is_vector() {
            return;
        }
        let pose = self.pen.clone();
        if pose.as_ref().is_some_and(|p| p.locked) {
            return;
        }
        let time = self.host.time(cx);
        let hover = pose
            .as_ref()
            .and_then(|pose| self.vector_hover(pose, at, scale, tool));
        let edit = if tool.edits_points()
            && let Some(edit) = self.morph_press(at, scale)
        {
            edit
        } else {
            match (tool, pose.as_ref(), hover) {
                (Tool::Pen, Some(pose), Some(Hover::Point(h))) => {
                    let target = &pose.targets[h.target];
                    match self.pen_cursor(at, scale) {
                        PenCursor::Close => {
                            self.pen_active = None;
                            let selection = Selection {
                                points: vec![target.point_ref(h.index)],
                                ..Selection::new(&pose.layer, &target.path)
                            };
                            self.set_point_selection(Some(selection), cx);
                            let command = path_edit(
                                &pose.layer,
                                &target.path,
                                time,
                                PathEdit::SetClosed {
                                    contour: target.contour,
                                    closed: true,
                                },
                            );
                            self.pen_transact("Close path", vec![command], None, cx);
                            self.host.command("toolEditPoints", cx);
                        }
                        PenCursor::Continue => {
                            self.pen_active = Some(Drawing {
                                layer: pose.layer.clone(),
                                path: target.path.clone(),
                                contour: target.contour,
                                prepend: h.index == 0 && target.vertices.len() > 1,
                                center_anchor: false,
                            });
                            self.set_point_selection(
                                Some(Selection {
                                    points: vec![target.point_ref(h.index)],
                                    ..Selection::new(&pose.layer, &target.path)
                                }),
                                cx,
                            );
                        }
                        _ => {}
                    }
                    return;
                }
                (_, Some(pose), Some(Hover::Segment(segment))) => PointerEdit::Segment {
                    target: pose.targets[segment.target].clone(),
                    segment,
                    bend: tool.edits_points() && (tool == Tool::Bend || event.modifiers.secondary()),
                },
                (Tool::Pen, _, None) => {
                    let Some(draw) = self.begin_placement(
                        pose.as_ref(),
                        at,
                        scale,
                        time,
                        event.modifiers.shift,
                        cx,
                    ) else {
                        return;
                    };
                    PointerEdit::Draw(Box::new(draw))
                }
                (_, Some(pose), Some(Hover::Point(h))) => {
                    let target = &pose.targets[h.target];
                    let point = &target.vertices[h.index];
                    let reference = target.point_ref(h.index);
                    let mut selection = self
                        .pen_selection
                        .clone()
                        .filter(|s| s.path == target.path && s.layer == pose.layer)
                        .unwrap_or_else(|| Selection::new(&pose.layer, &target.path));
                    if tool == Tool::Cut && h.side == Side::Point {
                        self.cut_point(&pose.layer, target, h.index, time, cx);
                        return;
                    }
                    if h.side != Side::Point {
                        if !selection.points.contains(&reference) {
                            selection.points = vec![reference];
                            self.set_point_selection(Some(selection), cx);
                        }
                        let opposite = point.tangent(if h.side == Side::In {
                            Side::Out
                        } else {
                            Side::In
                        });
                        PointerEdit::Handle {
                            target: target.clone(),
                            point: point.clone(),
                            side: h.side,
                            split: false,
                            opposite,
                        }
                    } else {
                        let click = if event.modifiers.shift
                            || !selection.points.contains(&reference)
                            || event.click_count > 1
                        {
                            selection
                                .pick(reference, event.modifiers.shift && event.click_count < 2);
                            self.set_point_selection(Some(selection.clone()), cx);
                            None
                        } else {
                            Some(Selection {
                                points: vec![reference],
                                ..selection.clone()
                            })
                        };
                        if event.click_count > 1 {
                            let edits = [PointChange::new(target, target.toggled_point(h.index))];
                            self.pen_transact(
                                "Toggle smooth point",
                                point_edits(&pose.layer, &edits, time),
                                None,
                                cx,
                            );
                            return;
                        }
                        PointerEdit::Move {
                            points: selected_vertices(pose, &selection),
                            snap_from: transform(&target.matrix, point.at()),
                            click,
                        }
                    }
                }
                _ => PointerEdit::Marquee {
                    extend: event.modifiers.shift,
                    selection: self.pen_selection.clone(),
                },
            }
        };
        self.pen_drag = Some(PenDrag {
            edit,
            origin: event.position,
            at,
            now: at,
            time,
            scale,
            revision: self.pen_revision,
            moved: false,
            layer: pose.map_or_else(String::new, |p| p.layer),
            preview: vec![],
        });
        cx.notify();
    }

    fn begin_placement(
        &mut self,
        selected: Option<&PenPose>,
        at: [f64; 2],
        scale: f64,
        time: f64,
        angle: bool,
        cx: &mut Context<Self>,
    ) -> Option<DrawGesture> {
        let selected = selected.filter(|p| MASKABLE.contains(&p.kind.as_str()));
        let mut add_layer = None;
        let (layer, is_shape, matrix) = if let Some(pose) = selected {
            (pose.layer.clone(), pose.kind == "shape", pose.world)
        } else {
            let id = new_id("L");
            let published = self.kernel.published(&self.project)?;
            let place = crate::layer_commands::place_on_top(&published, "shape", time, None);
            add_layer = Some(AddLayer {
                id: id.clone(),
                layer_type: "shape".into(),
                comp: None,
                name: Some(path_name(&published)),
                from: None,
                duration: None,
                content: Map::new(),
                properties: Map::new(),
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
            });
            (id, true, [1., 0., 0., 1., 0., 0.])
        };
        let active = self.pen_active.as_ref().and_then(|drawing| {
            let target = selected?
                .targets
                .iter()
                .find(|t| drawing.extends(&layer, t))?;
            Some((drawing.clone(), target.clone()))
        });
        let mut mask = None;
        let (drawing, target, start) = if let Some((drawing, target)) = active {
            let start = target
                .vertices
                .get(drawing.endpoint(&target, false))
                .map(|v| transform(&target.matrix, v.at()));
            (drawing, target, start)
        } else {
            let path = new_id("path");
            mask = (!is_shape).then(|| new_id("K"));
            let prefix = mask
                .as_ref()
                .map_or_else(|| format!("g.{path}"), |id| format!("mp.{id}"));
            (
                Drawing {
                    layer,
                    path: path.clone(),
                    contour: 0,
                    prepend: false,
                    center_anchor: add_layer.is_some(),
                },
                Target {
                    prefix,
                    path,
                    matrix,
                    closed: false,
                    vertices: vec![],
                    contour: 0,
                },
                None,
            )
        };
        let point = if let Some(start) = start.filter(|_| angle) {
            angle_snap(start, at)
        } else {
            self.pen_snap(at, scale, cx)
        };
        inverse_point(&target.matrix, point)?;
        Some(DrawGesture {
            preset: selected.filter(|pose| pose.preset).map(|_| new_id("path")),
            drawing,
            target,
            mask,
            add_layer,
            start: point,
            point,
            raw_handle: [0.; 2],
            handle: [0.; 2],
            opposite: [0.; 2],
            last: at,
            split: false,
        })
    }

    fn pen_snap(&mut self, at: [f64; 2], scale: f64, cx: &mut Context<Self>) -> [f64; 2] {
        if !self.snapping_enabled {
            self.guides.clear();
            return at;
        }
        let targets = self.pen_snaps.as_deref().unwrap_or_default();
        let (offset, guides) = super::snap::snap_with_rulers(
            &[at],
            targets,
            &self.rulers.guides,
            super::snap::DISTANCE / scale.max(0.02),
            [true; 2],
        );
        let caught = guides.iter().map(|(_, target)| target);
        let previous = self.guides.iter().map(|(_, target)| target);
        if !guides.is_empty() && caught.ne(previous) {
            super::snap::haptic();
        }
        self.guides = guides;
        cx.notify();
        add(at, offset)
    }

    pub(super) fn pen_move(
        &mut self,
        event: &MouseMoveEvent,
        at: [f64; 2],
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.host.tool(cx).is_vector()
            && self.pen_drag.is_none()
            && self.selected_morph().is_none()
        {
            return false;
        }
        self.pen_pointer = self.bounds.contains(&event.position).then_some(at);
        cx.notify();
        if self.pen_drag.is_none()
            && matches!(
                self.pen_waiting.back(),
                Some(PenInput::Down(..) | PenInput::Move(..))
            )
        {
            if matches!(self.pen_waiting.back(), Some(PenInput::Move(..))) {
                self.pen_waiting.pop_back();
            }
            self.pen_waiting
                .push_back(PenInput::Move(event.clone(), at, self.pen_space));
            return true;
        }
        self.pen_drag_to(event, at, self.pen_space, cx)
    }

    fn pen_drag_to(
        &mut self,
        event: &MouseMoveEvent,
        at: [f64; 2],
        space: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mut drag) = self.pen_drag.take() else {
            return false;
        };
        let delta = event.position - drag.origin;
        drag.now = at;
        if !drag.moved
            && f32::from(delta.x).hypot(f32::from(delta.y)) < self.tokens.metrics.drag_threshold
        {
            self.pen_drag = Some(drag);
            return true;
        }
        drag.moved = true;
        let delta = sub(at, drag.at);
        let mods = event.modifiers;
        drag.preview = match &mut drag.edit {
            PointerEdit::Draw(drawing) => {
                let snap_scale = drag.scale;
                drawing.update(at, space, mods.shift, mods.alt, |at| {
                    self.pen_snap(at, snap_scale, cx)
                });
                vec![]
            }
            PointerEdit::Move {
                points, snap_from, ..
            } => {
                let delta = if mods.secondary() {
                    self.guides.clear();
                    delta
                } else {
                    sub(
                        self.pen_snap(add(*snap_from, delta), drag.scale, cx),
                        *snap_from,
                    )
                };
                points
                    .iter()
                    .cloned()
                    .filter_map(|point| point.move_by(delta))
                    .collect()
            }
            PointerEdit::Handle {
                target,
                point,
                side,
                split,
                opposite,
            } => {
                let mut moved = point.clone();
                let fixed = if *side == Side::In {
                    Side::Out
                } else {
                    Side::In
                };
                if mods.alt
                    && !*split
                    && let Some(previous) = drag.preview.first()
                {
                    *opposite = previous.point.tangent(fixed);
                }
                *split |= mods.alt;
                if *split {
                    moved.set_tangent(fixed, *opposite);
                }
                if let Some(delta) = local_delta(&target.matrix, delta) {
                    moved.moved_tangent(*side, delta, *split);
                }
                vec![PointChange::new(target, moved)]
            }
            PointerEdit::MorphStart {
                choices, preview, ..
            } => {
                *preview = nearest_morph_point(choices.iter().copied(), at, drag.scale);
                vec![]
            }
            PointerEdit::MorphMatch {
                choices, preview, ..
            } => {
                *preview =
                    nearest_morph_point(choices.iter().map(|choice| choice.at), at, drag.scale);
                vec![]
            }
            PointerEdit::Segment {
                target,
                segment,
                bend,
            } if *bend => local_delta(&target.matrix, delta).map_or_else(Vec::new, |delta| {
                target
                    .bent_points(segment.index, segment.t, delta)
                    .into_iter()
                    .map(|point| PointChange::new(target, point))
                    .collect()
            }),
            _ => vec![],
        };
        self.pen_drag = Some(drag);
        cx.notify();
        true
    }

    pub(super) fn pen_space_down(&mut self) -> bool {
        let placing = self
            .pen_drag
            .as_ref()
            .is_some_and(|d| matches!(d.edit, PointerEdit::Draw(_)))
            || matches!(
                self.pen_waiting.back(),
                Some(PenInput::Down(..) | PenInput::Move(..))
            );
        self.pen_space = placing;
        placing
    }

    pub(super) fn pen_space_up(&mut self) -> bool {
        std::mem::take(&mut self.pen_space)
    }

    pub(super) fn pen_up(&mut self, commit: bool, cx: &mut Context<Self>) -> bool {
        if self.pen_drag.is_none()
            && matches!(
                self.pen_waiting.back(),
                Some(PenInput::Down(..) | PenInput::Move(..))
            )
        {
            self.pen_waiting.push_back(PenInput::Up(commit));
            return true;
        }
        self.pen_release(commit, cx)
    }

    fn pen_release(&mut self, commit: bool, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.pen_drag.take() else {
            return false;
        };
        self.guides.clear();
        cx.notify();
        if !commit {
            if let PointerEdit::Marquee { selection, .. } = drag.edit {
                self.set_point_selection(selection, cx);
            }
        } else {
            match drag.edit {
                PointerEdit::Draw(drawing) => {
                    self.commit_placement(*drawing, drag.time, drag.revision, cx)
                }
                PointerEdit::Move { .. } | PointerEdit::Handle { .. } if drag.moved => {
                    self.pen_transact_at(
                        "Move path points",
                        point_edits(&drag.layer, &drag.preview, drag.time),
                        None,
                        drag.revision,
                        cx,
                    );
                }
                PointerEdit::Move {
                    click: Some(selection),
                    ..
                } => self.set_point_selection(Some(selection), cx),
                PointerEdit::Segment {
                    target,
                    segment,
                    bend: true,
                } if drag.moved => {
                    if let Some([dx, dy]) = local_delta(&target.matrix, sub(drag.now, drag.at)) {
                        let command = path_edit(
                            &drag.layer,
                            &target.path,
                            drag.time,
                            PathEdit::Bend {
                                contour: target.contour,
                                segment: segment.index,
                                t: segment.t,
                                dx,
                                dy,
                            },
                        );
                        self.pen_transact_at(
                            "Bend path segment",
                            vec![command],
                            None,
                            drag.revision,
                            cx,
                        );
                    }
                }
                PointerEdit::Segment {
                    target, segment, ..
                } if !drag.moved => {
                    self.insert_point(&drag.layer, &target, segment, drag.time, drag.revision, cx);
                }
                PointerEdit::Marquee { extend, selection } if drag.moved => {
                    self.select_marquee(selection, drag.at, drag.now, extend, cx);
                }
                PointerEdit::Marquee { .. } => self.host.command("toolSelect", cx),
                PointerEdit::MorphStart {
                    mut edit,
                    preview: Some(index),
                    ..
                } => {
                    edit.settings.start_point = Some(index as f64);
                    self.commit_morph(edit, "Set morph start point", drag.revision, cx);
                }
                PointerEdit::MorphMatch {
                    mut edit,
                    source,
                    choices,
                    preview: Some(index),
                } => {
                    pair_points(&mut edit.settings, source, choices[index]);
                    self.commit_morph(edit, "Pair morph points", drag.revision, cx);
                }
                PointerEdit::MorphDirection(mut edit) if !drag.moved => {
                    edit.settings.direction = Some(match edit.settings.direction {
                        Some(MorphDirection::Counter) => MorphDirection::Clockwise,
                        _ => MorphDirection::Counter,
                    });
                    self.commit_morph(edit, "Flip morph direction", drag.revision, cx);
                }
                _ => {}
            }
        }
        if !self.pen_ready && !self.busy {
            self.pen_reread(cx);
        }
        true
    }

    pub(super) fn move_morph_down(
        &mut self,
        event: &MouseDownEvent,
        at: [f64; 2],
        scale: f64,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.pen_ready {
            return false;
        }
        let Some(edit) = self.morph_press(at, scale) else {
            return false;
        };
        self.pen_drag = Some(PenDrag {
            edit,
            origin: event.position,
            at,
            now: at,
            time: self.pen_time,
            scale,
            revision: self.pen_revision,
            moved: false,
            layer: String::new(),
            preview: vec![],
        });
        cx.notify();
        true
    }

    pub(super) fn over_morph_control(&self, at: [f64; 2], scale: f64) -> bool {
        self.morph_press(at, scale).is_some()
    }

    pub(crate) fn has_path_key_selected(&self) -> bool {
        self.pen_keys.len() == 1
            && self.active_animation().is_some_and(|(_, animation)| {
                animation
                    .keys
                    .iter()
                    .any(|key| self.pen_keys.contains(&key.id))
            })
    }

    fn morph_press(&self, at: [f64; 2], scale: f64) -> Option<PointerEdit> {
        let pair = self.selected_morph()?;
        let decorations = pair.decorations(scale, None)?;
        let (pose, animation) = self.active_animation()?;
        let edit = || MorphEdit {
            layer: pose.layer.clone(),
            path: animation.path.clone(),
            time: pair.from.time,
            settings: pair.settings(),
        };
        let reach = 10. / scale.max(0.02);
        if length(sub(at, decorations.badge)) < reach {
            Some(PointerEdit::MorphStart {
                edit: edit(),
                choices: decorations.choices,
                preview: None,
            })
        } else if decorations
            .arrow
            .windows(2)
            .any(|segment| geometry::distance_to_line(at, segment[0], segment[1]) < reach)
        {
            let mut edit = edit();
            edit.settings.direction = Some(pair.direction());
            Some(PointerEdit::MorphDirection(edit))
        } else {
            let (source, choices) = pair.manual_wire(at, scale)?;
            Some(PointerEdit::MorphMatch {
                edit: edit(),
                source,
                choices,
                preview: None,
            })
        }
    }

    fn morph_preview_index(&self) -> Option<usize> {
        match &self.pen_drag.as_ref()?.edit {
            PointerEdit::MorphStart { preview, .. } => *preview,
            _ => None,
        }
    }

    fn commit_morph(
        &mut self,
        edit: MorphEdit,
        label: &'static str,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        let command = path_edit(
            &edit.layer,
            &edit.path,
            edit.time,
            PathEdit::SetMorph {
                morph: edit.settings,
                ease: None,
            },
        );
        self.pen_transact_at(label, vec![command], None, revision, cx);
    }

    fn pen_transact(
        &mut self,
        label: &'static str,
        commands: Vec<Command>,
        select: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.pen_transact_at(label, commands, select, self.pen_revision, cx);
    }

    fn pen_transact_at(
        &mut self,
        label: &'static str,
        commands: Vec<Command>,
        select: Option<String>,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        if commands.is_empty() {
            return;
        }
        let history = match label {
            "Draw path vertex" => VectorHistory::DrawPoint,
            "Close path" => VectorHistory::FinishPath(self.pen_point_history.take()),
            _ => VectorHistory::Separate,
        };
        self.pen_ready = false;
        self.queue.push_back(Job::Vector(VectorWrite {
            label,
            commands,
            select,
            revision,
            history,
        }));
        self.pump(cx);
    }

    fn commit_placement(
        &mut self,
        drawing: DrawGesture,
        time: f64,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(point) = drawing.point(new_id("v")) else {
            return;
        };
        let DrawGesture {
            drawing,
            target,
            mask,
            add_layer,
            preset,
            ..
        } = drawing;
        let mut commands = vec![];
        let select = add_layer.as_ref().map(|layer| layer.id.clone());
        if let Some(layer) = add_layer {
            let id = layer.id.clone();
            commands.push(LayerCommand::Add(Box::new(layer)).into());
            let published = self.kernel.published(&self.project);
            commands.extend(published.and_then(|p| pm_panel_timeline::into_open_group(&p, &[id], time)));
        }
        if let Some(path_id) = preset {
            commands.push(
                VectorCommand::ConvertShape {
                    layer_id: drawing.layer.clone(),
                    path_id,
                    time,
                }
                .into(),
            );
        }
        if target.vertices.is_empty() {
            commands.push(
                MaskCommand::AddPath {
                    layer_id: drawing.layer.clone(),
                    path_id: drawing.path.clone(),
                    mask_id: mask,
                }
                .into(),
            );
            if target.prefix.starts_with("g.") {
                commands.push(
                    VectorCommand::SetStyle {
                        layer_id: drawing.layer.clone(),
                        path_id: Some(drawing.path.clone()),
                        time,
                        patch: self.pen_stroke.clone().unwrap_or_else(default_stroke),
                    }
                    .into(),
                );
                self.pen_stroke_source = Some((drawing.layer.clone(), drawing.path.clone()));
            }
        }
        commands.push(path_edit(
            &drawing.layer,
            &drawing.path,
            time,
            PathEdit::Append {
                contour: drawing.contour,
                point: point.model(),
                prepend: drawing.prepend,
            },
        ));
        if drawing.center_anchor {
            let mut outline = target.clone();
            outline.vertices.push(point.clone());
            let center = outline.bounds_center();
            for (axis, value) in ["x", "y"].into_iter().zip(center) {
                for channel in ["anchor", "position"] {
                    commands.push(set(
                        &drawing.layer,
                        format!("{channel}.{axis}"),
                        Value::Number(value),
                        time,
                    ));
                }
            }
        }
        let selection = Selection {
            points: vec![SelectedPoint {
                contour: drawing.contour,
                id: point.id,
            }],
            ..Selection::new(&drawing.layer, &drawing.path)
        };
        self.pen_active = Some(drawing);
        self.set_point_selection(Some(selection), cx);
        self.pen_transact_at("Draw path vertex", commands, select, revision, cx);
    }

    fn cut_point(
        &mut self,
        layer: &str,
        target: &Target,
        index: usize,
        time: f64,
        cx: &mut Context<Self>,
    ) {
        if !target.closed && (index == 0 || index + 1 == target.vertices.len()) {
            return;
        }
        let command = path_edit(
            layer,
            &target.path,
            time,
            PathEdit::Cut {
                contour: target.contour,
                point_id: target.vertices[index].id.clone(),
                duplicate_id: new_id("v"),
            },
        );
        self.pen_transact("Cut path", vec![command], None, cx);
    }

    fn insert_point(
        &mut self,
        layer: &str,
        target: &Target,
        segment: SegmentHit,
        time: f64,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        let id = new_id("v");
        let command = path_edit(
            layer,
            &target.path,
            time,
            PathEdit::Insert {
                contour: target.contour,
                segment: segment.index,
                t: segment.t,
                point_id: id.clone(),
            },
        );
        self.set_point_selection(
            Some(Selection {
                points: vec![SelectedPoint {
                    contour: target.contour,
                    id,
                }],
                ..Selection::new(layer, &target.path)
            }),
            cx,
        );
        self.pen_transact_at("Insert path point", vec![command], None, revision, cx);
    }

    fn select_marquee(
        &mut self,
        selection: Option<Selection>,
        a: [f64; 2],
        b: [f64; 2],
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pose) = &self.pen else {
            return;
        };
        let contains =
            |point: [f64; 2]| (0..2).all(|i| (a[i].min(b[i])..=a[i].max(b[i])).contains(&point[i]));
        let Some(path) = selection.as_ref().map(|s| s.path.clone()).or_else(|| {
            pose.targets
                .iter()
                .find(|t| {
                    t.vertices
                        .iter()
                        .any(|v| contains(transform(&t.matrix, v.at())))
                })
                .map(|t| t.path.clone())
        }) else {
            return;
        };
        let mut selected = selection
            .filter(|_| extend)
            .unwrap_or_else(|| Selection::new(&pose.layer, &path));
        for target in pose.targets.iter().filter(|t| t.path == path) {
            for (index, vertex) in target.vertices.iter().enumerate() {
                let point = target.point_ref(index);
                if !vertex.generated
                    && contains(transform(&target.matrix, vertex.at()))
                    && !selected.points.contains(&point)
                {
                    selected.points.push(point);
                }
            }
        }
        self.set_point_selection(Some(selected), cx);
    }

    pub(crate) fn point_key(&mut self, action: PointKey, cx: &mut Context<Self>) {
        if self.pen_ready && self.pen_drag.is_none() && self.pen_waiting.is_empty() {
            self.point_key_now(action, cx);
        } else {
            self.pen_waiting.push_back(PenInput::Key(action));
            if self.pen_drag.is_none() && !self.busy {
                self.pen_reread(cx);
            }
        }
    }

    fn point_key_now(&mut self, action: PointKey, cx: &mut Context<Self>) {
        if matches!(action, PointKey::Undo) {
            if self.pen_active.is_some() {
                self.pen_ready = false;
                self.queue.push_back(Job::Undo);
                self.pump(cx);
            }
            return;
        }
        if !self.host.tool(cx).edits_points() {
            return;
        }
        let Some(pose) = self.pen.clone().filter(|p| !p.locked) else {
            return;
        };
        let Some(mut selection) = self.pen_selection.clone() else {
            return;
        };
        let all: Vec<_> = pose
            .targets
            .iter()
            .filter(|t| t.path == selection.path)
            .flat_map(|t| {
                t.vertices
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| !v.generated)
                    .map(|(i, _)| t.point_ref(i))
            })
            .collect();
        let time = self.host.time(cx);
        match action {
            PointKey::All => selection.points = all,
            PointKey::Step(step) => {
                selection.points = step_point(&all, selection.points.last(), step)
                    .into_iter()
                    .collect();
            }
            PointKey::Nudge(delta) => {
                let edits: Vec<_> = selected_vertices(&pose, &selection)
                    .into_iter()
                    .filter_map(|point| point.move_by(delta))
                    .collect();
                self.pen_transact(
                    "Nudge path points",
                    point_edits(&pose.layer, &edits, time),
                    None,
                    cx,
                );
                return;
            }
            PointKey::Delete => {
                if selection.points.is_empty() {
                    return;
                }
                let points = selection
                    .points
                    .iter()
                    .map(|p| (p.contour, p.id.clone()))
                    .collect();
                let command = path_edit(
                    &pose.layer,
                    &selection.path,
                    time,
                    PathEdit::Delete { points },
                );
                self.pen_transact("Delete path points", vec![command], None, cx);
                selection.points.clear();
            }
            PointKey::Key if !selection.points.is_empty() => {
                let command = path_edit(&pose.layer, &selection.path, time, PathEdit::Key);
                self.pen_transact("Key Path", vec![command], None, cx);
                return;
            }
            PointKey::Jump(step) => {
                let Some(keys) = pose
                    .animation
                    .iter()
                    .find(|a| a.path == selection.path)
                    .map(|a| &a.keys)
                else {
                    return;
                };
                let key = if step < 0 {
                    keys.iter().rev().find(|key| key.time < time - 1e-6)
                } else {
                    keys.iter().find(|key| key.time > time + 1e-6)
                };
                if let Some(key) = key {
                    self.host.vector_seek(key.time, cx);
                }
                return;
            }
            PointKey::Ghosts => {
                let mode = self
                    .pen_ghosts
                    .get(&pose.layer)
                    .copied()
                    .unwrap_or_default()
                    .next();
                self.set_pen_ghosts(pose.layer, mode.name(), cx);
                return;
            }
            _ => return,
        }
        self.set_point_selection(Some(selection), cx);
    }

    pub(crate) fn pen_drawing(&self) -> bool {
        self.pen_active.is_some()
            || self
                .pen_drag
                .as_ref()
                .is_some_and(|d| matches!(d.edit, PointerEdit::Draw(_)))
            || self
                .pen_waiting
                .iter()
                .any(|input| matches!(input, PenInput::Down(..)))
    }
}

fn added_key(previous: &PenPose, next: &PenPose, path: &str, time: f64) -> Option<f64> {
    let animation = next
        .animation
        .iter()
        .find(|animation| animation.path == path)?;
    let previous = previous
        .animation
        .iter()
        .find(|animation| animation.path == path);
    let key = animation
        .keys
        .iter()
        .find(|key| (key.time - time).abs() < 1e-6)?;
    previous
        .is_none_or(|animation| animation.keys.iter().all(|old| old.id != key.id))
        .then_some(key.time)
}

fn pair_points(
    settings: &mut PathMorph,
    source: overlay::MorphAnchor,
    target: overlay::MorphAnchor,
) {
    let pairs = settings.pairs.get_or_insert_default();
    let (from_contour, from_point) = (Some(source.contour as f64), Some(source.point as f64));
    let (to_contour, to_point) = (Some(target.contour as f64), Some(target.point as f64));
    pairs.retain(|pair| {
        (pair.from_contour, pair.from_point) != (from_contour, from_point)
            && (pair.to_contour, pair.to_point) != (to_contour, to_point)
    });
    pairs.push(MorphPointPair {
        from_contour,
        from_point,
        to_contour,
        to_point,
        ..MorphPointPair::default()
    });
}

fn nearest_morph_point(
    choices: impl Iterator<Item = [f64; 2]>,
    at: [f64; 2],
    scale: f64,
) -> Option<usize> {
    let distance = |p| length(sub(at, p));
    choices
        .enumerate()
        .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)))
        .filter(|(_, p)| distance(*p) < 22. / scale.max(0.02))
        .map(|(i, _)| i)
}

fn step_point(
    all: &[SelectedPoint],
    selected: Option<&SelectedPoint>,
    step: i64,
) -> Option<SelectedPoint> {
    if all.is_empty() {
        return None;
    }
    let start = selected
        .and_then(|p| all.iter().position(|point| p == point))
        .map_or(if step < 0 { 0 } else { -1 }, |index| index as i64);
    all.get((start + step).rem_euclid(all.len() as i64) as usize)
        .cloned()
}

fn selected_vertices(pose: &PenPose, selection: &Selection) -> Vec<PointChange> {
    pose.targets
        .iter()
        .filter(|t| t.path == selection.path)
        .flat_map(|target| {
            let ids = selection.ids(target);
            target
                .vertices
                .iter()
                .filter(move |v| ids.contains(v.id.as_str()))
                .map(move |v| PointChange::new(target, v.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        DrawGesture, Drawing, Ghosts, Mirroring, PathMorph, PointChange, Selection, Side, Target,
        Tool, Vertex, close_action, nearest_morph_point, overlay, pair_points, point_hit,
        segment_hit, step_point,
    };

    fn target(vertices: Vec<Vertex>) -> Target {
        Target {
            prefix: "g.path".into(),
            path: "path".into(),
            matrix: [1., 0., 0., 1., 0., 0.],
            closed: false,
            vertices,
            contour: 0,
        }
    }

    fn vertex(id: &str, x: f64, y: f64) -> Vertex {
        Vertex {
            id: id.into(),
            x,
            y,
            ..Vertex::default()
        }
    }

    fn drawing(prepend: bool) -> Drawing {
        Drawing {
            layer: "shape".into(),
            path: "path".into(),
            contour: 0,
            prepend,
            center_anchor: false,
        }
    }

    #[test]
    fn vector_pen_finish_and_escape_follow_the_tool_states() {
        assert_eq!(close_action(true, false), None);
        assert_eq!(close_action(false, false), Some("toolSelect"));
        assert_eq!(close_action(true, true), Some("toolEditPoints"));
        assert!(!Tool::Select.is_vector());
        assert!(Tool::Pen.is_vector() && !Tool::Pen.edits_points());
        for tool in [Tool::EditPoints, Tool::Bend, Tool::Cut] {
            assert!(tool.is_vector() && tool.edits_points());
        }
    }

    #[test]
    fn vector_pen_extends_either_end_of_an_open_contour() {
        let mut target = target(vec![vertex("a", 0., 0.), vertex("b", 20., 0.)]);
        for (prepend, start, end) in [(false, 0, 1), (true, 1, 0)] {
            let draw = drawing(prepend);
            assert!(draw.extends("shape", &target));
            assert_eq!(draw.endpoint(&target, true), start);
            assert_eq!(draw.endpoint(&target, false), end);
            assert!(!draw.extends("other", &target));
        }
        target.closed = true;
        assert!(!drawing(false).extends("shape", &target));
    }

    #[test]
    fn vector_pen_drag_angle_space_and_option_keep_their_own_geometry() {
        let mut draw = DrawGesture {
            drawing: drawing(false),
            target: target(vec![]),
            mask: None,
            add_layer: None,
            preset: None,
            start: [10., 10.],
            point: [10., 10.],
            raw_handle: [0.; 2],
            handle: [0.; 2],
            opposite: [0.; 2],
            last: [10., 10.],
            split: false,
        };
        let snap = |p| p;
        assert_eq!(draw.point("a".into()).unwrap().mirroring, Mirroring::None);
        draw.update([20., 19.], false, true, false, snap);
        let point = draw.point("a".into()).unwrap();
        assert_eq!(point.mirroring, Mirroring::AngleAndLength);
        assert!((point.out_x - point.out_y).abs() < 1e-8);
        assert_eq!(point.tangent(Side::In), [-point.out_x, -point.out_y]);
        draw.update([25., 21.], true, false, false, snap);
        let repositioned = draw.point("a".into()).unwrap();
        assert_eq!(repositioned.at(), [15., 12.]);
        assert_eq!(repositioned.tangent(Side::Out), point.tangent(Side::Out));
        draw.update([26., 21.], false, false, true, snap);
        draw.update([27., 21.], false, false, false, snap);
        let split = draw.point("a".into()).unwrap();
        assert_eq!(split.mirroring, Mirroring::None);
        assert_eq!(split.tangent(Side::In), point.tangent(Side::In));
        assert_ne!(split.tangent(Side::Out), point.tangent(Side::Out));
    }

    #[test]
    fn vector_point_hit_and_segment_parameter_use_display_distance() {
        let mut target = target(vec![vertex("a", 0., 0.), vertex("b", 100., 0.)]);
        target.vertices[0].out_x = 25.;
        target.matrix = [0., 2., -0.5, 0., 150., 50.];
        let targets = [target];
        let hit = point_hit(&targets, [150., 100.], 1., |_, _, _| true).unwrap();
        assert_eq!(hit.side, Side::Out);
        assert!(point_hit(&targets, [150., 100.], 1., |_, _, _| false).is_none());
        let at = targets[0].cubic(0).project(&targets[0].matrix).at(0.42);
        let hit = segment_hit(&targets, [at[0] - 4., at[1]], 1.).unwrap();
        assert!((hit.t - 0.42).abs() < 0.001);
        assert!(segment_hit(&targets, [at[0] - 4., at[1]], 3.).is_none());
    }

    #[test]
    fn vector_selection_steps_and_shows_only_near_neighbour_handles() {
        let mut target = target(vec![
            vertex("a", 0., 0.),
            vertex("b", 50., 0.),
            vertex("c", 100., 0.),
        ]);
        let all: Vec<_> = (0..3).map(|i| target.point_ref(i)).collect();
        let mut sel = Selection::new("shape", "path");
        sel.pick(all[0].clone(), false);
        sel.pick(all[1].clone(), true);
        sel.pick(all[0].clone(), true);
        assert_eq!(sel.points, [all[1].clone()]);
        let ids = sel.ids(&target);
        assert_eq!(target.handle_visibility(1, Side::In, &ids), 1.);
        assert_eq!(target.handle_visibility(0, Side::Out, &ids), 0.5);
        assert_eq!(target.handle_visibility(0, Side::In, &ids), 0.);
        assert_eq!(target.handle_visibility(2, Side::In, &ids), 0.5);
        assert_eq!(step_point(&all, Some(&all[2]), 1), Some(all[0].clone()));
        assert_eq!(step_point(&all, None, -1), Some(all[2].clone()));
        target.matrix = [2., 0., 0., 0.5, 100., 100.];
        let step = PointChange::new(&target, target.vertices[0].clone())
            .move_by([10., 1.])
            .unwrap();
        assert_eq!(step.point.at(), [5., 2.]);
    }

    #[test]
    fn vector_tangents_respect_each_mirroring_mode_and_a_broken_handle() {
        let original = Vertex {
            in_x: -5.,
            out_x: 10.,
            ..Vertex::default()
        };
        for (mode, expected) in [
            (Mirroring::None, [-5., 0.]),
            (Mirroring::Angle, [0., -5.]),
            (Mirroring::AngleAndLength, [0., -10.]),
        ] {
            let mut point = Vertex {
                mirroring: mode,
                ..original.clone()
            };
            point.moved_tangent(Side::Out, [-10., 10.], false);
            assert_eq!(point.tangent(Side::Out), [0., 10.]);
            assert_eq!(point.tangent(Side::In), expected);
            point.moved_tangent(Side::Out, [5., 10.], true);
            assert_eq!(point.mirroring, Mirroring::None);
            assert_eq!(point.tangent(Side::In), expected);
        }
    }

    #[test]
    fn vector_toggle_and_bend_preserve_anchors() {
        let mut target = target(vec![
            vertex("a", 0., 0.),
            vertex("b", 50., 20.),
            vertex("c", 100., 0.),
        ]);
        let corner = target.vertices[1].clone();
        let smooth = target.toggled_point(1);
        assert_eq!(smooth.at(), corner.at());
        assert_eq!(smooth.mirroring, Mirroring::AngleAndLength);
        assert_eq!(smooth.in_x, -smooth.out_x);
        target.vertices[1] = smooth.clone();
        assert_eq!(target.toggled_point(1), corner);
        let before = target.cubic(0).at(0.25);
        let [a, b] = target.bent_points(0, 0.25, [2., 10.]);
        assert_eq!(b.tangent(Side::Out), smooth.tangent(Side::Out));
        target.vertices[..2].clone_from_slice(&[a, b]);
        let after = target.cubic(0).at(0.25);
        assert!((after[0] - before[0] - 2.).abs() < 1e-7);
        assert!((after[1] - before[1] - 10.).abs() < 1e-7);
    }

    #[test]
    fn vector_bounds_center_uses_the_curve_and_ghost_modes_wrap() {
        let mut target = target(vec![vertex("a", 0., 0.), vertex("b", 100., 0.)]);
        target.vertices[0].out_y = 40.;
        target.vertices[1].in_y = 40.;
        assert_eq!(target.bounds_center(), [50., 15.]);
        assert_eq!(Ghosts::Off.next(), Ghosts::Previous);
        assert_eq!(Ghosts::Previous.next(), Ghosts::Both);
        assert_eq!(Ghosts::Both.next(), Ghosts::Off);
        assert_eq!(
            nearest_morph_point([[0., 0.], [30., 30.]].into_iter(), [32., 30.], 1.),
            Some(1)
        );
        assert_eq!(
            nearest_morph_point([[0., 0.]].into_iter(), [20., 0.], 2.),
            None
        );
    }
    #[test]
    fn vector_manual_morph_replaces_the_previous_pair_for_each_endpoint() {
        let anchor = |contour, point| overlay::MorphAnchor {
            contour,
            point,
            at: [0.; 2],
        };
        let mut settings = PathMorph::default();
        pair_points(&mut settings, anchor(0, 2), anchor(1, 0));
        pair_points(&mut settings, anchor(0, 3), anchor(1, 2));
        pair_points(&mut settings, anchor(0, 2), anchor(1, 2));
        let pairs = settings.pairs.unwrap();
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].from_point, Some(2.));
        assert_eq!(pairs[0].to_contour, Some(1.));
        assert_eq!(pairs[0].to_point, Some(2.));
    }
}
