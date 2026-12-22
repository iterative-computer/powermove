//! Layers, channels, and keyframes (`core/types/project.ts`).

use super::{Codec, Nullable, record, string_enum};
use crate::json::{JsString, Value};

/// A keyframeable value: `number | string | boolean`, and the number arrays
/// that 3D shader channels store (`shared/blender.ts`, `shaderValue`).
#[derive(Clone, Debug, PartialEq)]
pub enum ChannelValue {
    Number(f64),
    String(JsString),
    Bool(bool),
    Numbers(Vec<f64>),
    Path(super::PathGeometry),
}

impl Codec for ChannelValue {
    fn decode(value: Value) -> Result<Self, Value> {
        match value {
            Value::Number(n) => Ok(ChannelValue::Number(n)),
            Value::String(s) => Ok(ChannelValue::String(s)),
            Value::Bool(b) => Ok(ChannelValue::Bool(b)),
            Value::Array(_) => Vec::<f64>::decode(value).map(ChannelValue::Numbers),
            Value::Object(_) if value.get("contours").is_some() => {
                super::PathGeometry::decode(value).map(ChannelValue::Path)
            }
            other => Err(other),
        }
    }

    fn encode(&self) -> Value {
        match self {
            ChannelValue::Number(n) => Value::Number(*n),
            ChannelValue::String(s) => Value::String(s.clone()),
            ChannelValue::Bool(b) => Value::Bool(*b),
            ChannelValue::Numbers(items) => items.encode(),
            ChannelValue::Path(path) => path.encode(),
        }
    }

    fn mismatches(&self, path: &mut String, out: &mut Vec<String>) {
        if let ChannelValue::Path(geometry) = self {
            geometry.mismatches(path, out);
        }
    }
}

string_enum! {
    /// After Effects temporal interpolation on one side of a key.
    pub enum Interpolation {
        Linear = "linear",
        Bezier = "bezier",
        Hold = "hold",
    }
}

record! {
    /// `TemporalEase`: speed in value units per second, influence in percent.
    pub struct TemporalEase {
        speed: f64 = "speed",
        influence: f64 = "influence",
    }
}

record! {
    /// Spring easing on a key (`legacy/core/anim.ts`).
    pub struct Spring {
        stiffness: f64 = "stiffness",
        damping: f64 = "damping",
        mass: f64 = "mass",
    }
}

record! {
    /// One key. `t` is seconds in layer time.
    pub struct Keyframe {
        t: f64 = "t",
        v: ChannelValue = "v",
        in_interp: Interpolation = "inInterp",
        out_interp: Interpolation = "outInterp",
        in_ease: TemporalEase = "inEase",
        out_ease: TemporalEase = "outEase",
        auto_bezier: bool = "autoBezier",
        continuous: bool = "continuous",
        /// The ease preset name.
        i: JsString = "i",
        spring: Spring = "spring",
        /// Legacy unit handles and hold flag, converted on load
        /// (`temporal-ease.ts`); present in older files.
        eo: Vec<f64> = "eo",
        ei: Vec<f64> = "ei",
        hold: bool = "hold",
        morph: super::PathMorph = "morph",
    }
}

record! {
    /// `{ v, kf, expr }`: a static value, keys, and an optional expression.
    pub struct Channel {
        v: ChannelValue = "v",
        kf: Vec<Keyframe> = "kf",
        expr: Nullable<JsString> = "expr",
    }
}

/// A property stored either as a constant or, once keyframed or given an
/// expression, as a [`Channel`] (`PM.allProps` animates content fields, `blend`,
/// `mblur`, `matteMode`, effect and mask switches this way).
#[derive(Clone, Debug, PartialEq)]
pub enum Prop<T> {
    Static(T),
    Animated(Channel),
}

impl<T: Codec> Codec for Prop<T> {
    fn decode(value: Value) -> Result<Self, Value> {
        match value {
            Value::Object(_) => Channel::decode(value).map(Prop::Animated),
            other => T::decode(other).map(Prop::Static),
        }
    }

    fn encode(&self) -> Value {
        match self {
            Prop::Static(v) => v.encode(),
            Prop::Animated(c) => c.encode(),
        }
    }

    fn mismatches(&self, path: &mut String, out: &mut Vec<String>) {
        match self {
            Prop::Static(v) => v.mismatches(path, out),
            Prop::Animated(c) => c.mismatches(path, out),
        }
    }
}
