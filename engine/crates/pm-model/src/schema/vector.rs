//! Additive fields for editable vector layers, shape paths, and mask paths.

use super::{Prop, record, string_enum};
use crate::json::JsString;

string_enum! {
    pub enum PointMirroring {
        None = "none",
        Angle = "angle",
        AngleAndLength = "angleAndLength",
    }
}

string_enum! {
    pub enum VectorCap {
        Butt = "butt",
        Round = "round",
        Square = "square",
    }
}

string_enum! {
    pub enum VectorJoin {
        Miter = "miter",
        Round = "round",
        Bevel = "bevel",
    }
}

string_enum! {
    pub enum StrokeAlign {
        Inside = "inside",
        Center = "center",
        Outside = "outside",
    }
}

string_enum! {
    pub enum VectorFillRule {
        NonZero = "nonzero",
        EvenOdd = "evenodd",
    }
}

record! {
    /// Offset is in path pixels. Legacy width and opacity channels still apply.
    pub struct VectorStroke {
        cap: Prop<JsString> = "cap",
        join: Prop<JsString> = "join",
        miter_limit: Prop<f64> = "miterLimit",
        align: Prop<JsString> = "align",
        dash_array: Vec<f64> = "dashArray",
        dash_offset: Prop<f64> = "dashOffset",
    }
}

string_enum! {
    pub enum VectorPaintKind {
        Solid = "solid",
        Linear = "linear",
        Radial = "radial",
    }
}

record! {
    pub struct GradientStop {
        position: f64 = "position",
        color: JsString = "color",
        opacity: f64 = "opacity",
    }
}

record! {
    /// Gradient coordinates are in path pixels. A radial gradient uses
    /// (x1, y1) as centre and can have a separate focal point.
    pub struct VectorPaint {
        kind: VectorPaintKind = "kind",
        color: Prop<JsString> = "color",
        opacity: Prop<f64> = "opacity",
        x1: Prop<f64> = "x1",
        y1: Prop<f64> = "y1",
        x2: Prop<f64> = "x2",
        y2: Prop<f64> = "y2",
        radius: Prop<f64> = "radius",
        focal_x: Prop<f64> = "focalX",
        focal_y: Prop<f64> = "focalY",
        stops: Vec<GradientStop> = "stops",
        transform: Vec<f64> = "transform",
    }
}

record! {
    /// One point in a complete Path channel value. Handles are offsets.
    pub struct PathPoint {
        id: JsString = "id",
        x: f64 = "x",
        y: f64 = "y",
        in_x: f64 = "inX",
        in_y: f64 = "inY",
        out_x: f64 = "outX",
        out_y: f64 = "outY",
        mirroring: PointMirroring = "mirroring",
        corner_radius: f64 = "cornerRadius",
    }
}

record! {
    pub struct PathContour {
        closed: bool = "closed",
        points: Vec<PathPoint> = "points",
    }
}

record! {
    /// Static value or key value of the Path channel, `p.path`.
    pub struct PathGeometry {
        name: JsString = "name",
        contours: Vec<PathContour> = "contours",
    }
}

impl PathGeometry {
    /// Whether two keys describe distinct shapes. Moving existing points or
    /// handles on the same outline is ordinary Path animation.
    pub fn differs_as_morph_target(&self, other: &Self) -> bool {
        let from = self.contours.as_deref().unwrap_or_default();
        let to = other.contours.as_deref().unwrap_or_default();
        self.name != other.name
            || from.len() != to.len()
            || from.iter().zip(to).any(|(from, to)| {
                let a = from.points.as_deref().unwrap_or_default();
                let b = to.points.as_deref().unwrap_or_default();
                from.closed.unwrap_or_default() != to.closed.unwrap_or_default()
                    || a.len() != b.len()
                    || a.iter().zip(b).any(|(a, b)| a.id != b.id)
            })
    }
}

string_enum! {
    pub enum MorphDirection {
        Clockwise = "clockwise",
        Counter = "counter",
    }
}

string_enum! {
    pub enum MorphMatching {
        Auto = "auto",
        Manual = "manual",
    }
}

record! {
    pub struct MorphPointPair {
        from_contour: f64 = "fromContour",
        from_point: f64 = "fromPoint",
        to_contour: f64 = "toContour",
        to_point: f64 = "toPoint",
    }
}

record! {
    /// Outgoing pair settings, stored on the earlier key.
    pub struct PathMorph {
        start_point: f64 = "startPoint",
        direction: MorphDirection = "direction",
        matching: MorphMatching = "matching",
        pairs: Vec<MorphPointPair> = "pairs",
    }
}

string_enum! {
    pub enum ShapeAnimatorKind {
        Trim = "trim",
        Offset = "offset",
        Wiggle = "wiggle",
        RoundCorners = "roundCorners",
        ZigZag = "zigZag",
        PuckerBloat = "puckerBloat",
        Twist = "twist",
        Repeater = "repeater",
    }
}

record! {
    /// Stack entry. The kind selects which parameters apply.
    pub struct ShapeAnimator {
        id: JsString = "id",
        kind: ShapeAnimatorKind = "kind",
        enabled: Prop<bool> = "enabled",
        start: Prop<f64> = "start",
        end: Prop<f64> = "end",
        offset: Prop<f64> = "offset",
        mode: Prop<JsString> = "mode",
        amount: Prop<f64> = "amount",
        join: Prop<JsString> = "join",
        miter_limit: Prop<f64> = "miterLimit",
        size: Prop<f64> = "size",
        detail: Prop<f64> = "detail",
        speed: Prop<f64> = "speed",
        correlation: Prop<f64> = "correlation",
        seed: Prop<f64> = "seed",
        radius: Prop<f64> = "radius",
        ridges: Prop<f64> = "ridges",
        smooth: Prop<bool> = "smooth",
        angle: Prop<f64> = "angle",
        center_x: Prop<f64> = "centerX",
        center_y: Prop<f64> = "centerY",
        copies: Prop<f64> = "copies",
        x: Prop<f64> = "x",
        y: Prop<f64> = "y",
        rotation: Prop<f64> = "rotation",
        scale: Prop<f64> = "scale",
        fade_start: Prop<f64> = "fadeStart",
        fade_end: Prop<f64> = "fadeEnd",
        delay_frames: Prop<f64> = "delayFrames",
        /// Set for modifiers migrated from an individual legacy path.
        path_id: JsString = "pathId",
    }
}

record! {
    pub struct FollowPath {
        layer_id: JsString = "layerId",
        path_id: JsString = "pathId",
        progress: Prop<f64> = "progress",
        orient: Prop<bool> = "orient",
    }
}

record! {
    /// Lives on the linked group. Individual children store `d.svgId`.
    pub struct SvgSource {
        path: JsString = "path",
        content_hash: JsString = "contentHash",
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Channel, ChannelValue, Codec, Layer};
    use super::PathGeometry;
    use crate::json::parse;

    #[test]
    fn path_motion_keeps_the_outline_identity() {
        let shape = |json| PathGeometry::decode(parse(json).unwrap()).unwrap();
        let from = shape(r#"{"contours":[{"points":[{"id":"p","x":0}]}]}"#);
        let moved = shape(r#"{"contours":[{"points":[{"id":"p","x":10,"outX":3}]}]}"#);
        let other_point = shape(r#"{"contours":[{"points":[{"id":"q","x":10}]}]}"#);
        let named_shape = shape(r#"{"name":"Target","contours":[{"points":[{"id":"p","x":10}]}]}"#);
        let closed_shape = shape(r#"{"contours":[{"closed":true,"points":[{"id":"p","x":10}]}]}"#);
        assert!(!from.differs_as_morph_target(&moved));
        assert!(from.differs_as_morph_target(&other_point));
        assert!(from.differs_as_morph_target(&named_shape));
        assert!(from.differs_as_morph_target(&closed_shape));
    }

    #[test]
    fn path_keys_preserve_geometry_morph_and_unknown_fields() {
        let json = parse(r#"{
            "v":{"contours":[{"closed":false,"points":[{"x":5,"y":8,"mirroring":"angle","cornerRadius":2}]}]},
            "kf":[{"t":1,"v":{"contours":[{"closed":true,"points":[]}]},"morph":{
                "startPoint":1,"direction":"counter","matching":"manual",
                "pairs":[{"fromContour":0,"fromPoint":2,"toContour":0,"toPoint":1}],
                "future":true
            }}]
        }"#).unwrap();
        let channel = Channel::decode(json.clone()).unwrap();
        assert!(matches!(channel.v, Some(ChannelValue::Path(_))));
        assert_eq!(
            channel.kf.as_ref().unwrap()[0]
                .morph
                .as_ref()
                .unwrap()
                .start_point,
            Some(1.0)
        );
        assert_eq!(channel.encode(), json);
    }

    #[test]
    fn svg_shape_style_and_animator_params_round_trip() {
        let json = parse(r##"{
            "type":"shape","followPath":{"layerId":"target","pathId":"outline","orient":true},
            "d":{"svgSource":{"path":"mark.svg","contentHash":"example"},"svgId":"mark",
                "fillRule":"evenodd","importNotes":["Text needs outlines"],
                "fillPaint":{"kind":"linear","stops":[{"position":0.5,"color":"#fff","opacity":80}]},
                "strokeStyle":{"cap":"round","align":"inside","dashArray":[3,2],"dashOffset":{"v":0,"kf":[{"t":1,"v":5}]}},
                "shapeAnimators":[{"id":"a","kind":"wiggle","seed":17},{"id":"b","kind":"repeater","delayFrames":2}]
            }
        }"##).unwrap();
        let layer = Layer::decode(json.clone()).unwrap();
        assert!(super::super::mismatches(&layer).is_empty());
        assert_eq!(layer.encode(), json);
    }

    #[test]
    fn legacy_geometry_round_trips_without_adding_defaults() {
        let json = parse(r#"{"type":"shape","d":{"paths":[{"vertices":[{"id":"v1","p":{"x":{"v":0}}}],"p":{"closed":{"v":true}}}]}}"#).unwrap();
        assert_eq!(Layer::decode(json.clone()).unwrap().encode(), json);
    }
}
