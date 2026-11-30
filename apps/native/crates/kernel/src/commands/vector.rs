//! Undoable edits for shape and mask paths, shape styles, and animators.

use pm_model::schema::{
    FollowPath, PathMorph, PathPoint, ShapeAnimator, VectorFillRule, VectorPaint, VectorStroke,
};

#[derive(Clone, Debug, PartialEq)]
pub struct PointEdit {
    pub contour: usize,
    pub point_id: String,
    pub patch: PathPoint,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PathEdit {
    Append {
        contour: usize,
        point: PathPoint,
        prepend: bool,
    },
    EditPoints(Vec<PointEdit>),
    Insert {
        contour: usize,
        segment: usize,
        t: f64,
        point_id: String,
    },
    Delete {
        points: Vec<(usize, String)>,
    },
    Bend {
        contour: usize,
        segment: usize,
        t: f64,
        dx: f64,
        dy: f64,
    },
    Cut {
        contour: usize,
        point_id: String,
        duplicate_id: String,
    },
    SetClosed {
        contour: usize,
        closed: bool,
    },
    Reverse,
    OutlineStroke,
    Key,
    SetMorph {
        morph: PathMorph,
    },
    SetMorphTarget {
        source_layer_id: String,
        source_path_id: Option<String>,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct VectorStylePatch {
    pub stroke_style: Option<VectorStroke>,
    pub fill_paint: Option<VectorPaint>,
    pub stroke_paint: Option<VectorPaint>,
    pub fill_rule: Option<VectorFillRule>,
    pub fill_enabled: Option<bool>,
    pub stroke_width: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StaggerOrder {
    Layer,
    FromCenter,
    Random { seed: u64 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum VectorCommand {
    EditPath {
        layer_id: String,
        path_id: String,
        time: f64,
        edit: PathEdit,
    },
    SetStyle {
        layer_id: String,
        path_id: Option<String>,
        time: f64,
        patch: VectorStylePatch,
    },
    AddAnimator {
        layer_id: String,
        animator: ShapeAnimator,
    },
    SetAnimator {
        layer_id: String,
        animator_id: String,
        patch: ShapeAnimator,
    },
    RemoveAnimator {
        layer_id: String,
        animator_id: String,
    },
    ReorderAnimator {
        layer_id: String,
        animator_id: String,
        index: usize,
    },
    SetFollow {
        layer_id: String,
        binding: Option<FollowPath>,
    },
    StaggerChildren {
        layer_id: String,
        frames: i32,
        order: StaggerOrder,
    },
}
