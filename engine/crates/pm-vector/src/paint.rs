//! Paint in the same coordinates as the shape or path it covers.

use kurbo::{Affine, Point};

#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    pub position: f64,
    pub color: String,
    pub opacity: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PaintKind {
    Solid(String),
    Linear {
        start: Point,
        end: Point,
    },
    Radial {
        center: Point,
        focal: Point,
        radius: f64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Paint {
    pub kind: PaintKind,
    pub opacity: f64,
    pub transform: Affine,
    pub stops: Vec<Stop>,
}
