//! The canvas's side of the board's geometry: the model's boxes in the
//! camera's terms, what a marquee holds, where a drop lands, and the handles
//! and edges a selection box resizes by. Hit testing, arrow routes and
//! snapping are the model's (`pm_storyboard::geometry`), so the canvas and
//! agents see one shape.
use crate::camera::Rect;
use pm_storyboard::{Document, Element, Id, geometry as model, kurbo};

/// A point on the board, in canvas units.
pub type P = (f64, f64);

/// A model rectangle as the camera's.
pub fn rect(r: kurbo::Rect) -> Rect {
    Rect::new(r.x0, r.y0, r.width(), r.height())
}

/// A camera rectangle as the model's.
pub fn krect(r: &Rect) -> kurbo::Rect {
    kurbo::Rect::new(r.x, r.y, r.right(), r.bottom())
}

pub fn kpoint(p: P) -> kurbo::Point {
    kurbo::Point::new(p.0, p.1)
}

/// An element's own box.
pub fn element_rect(e: &Element) -> Rect {
    Rect::new(e.x, e.y, e.w, e.h)
}

/// What an element covers (an arrow's is its path's).
pub fn bounds(e: &Element) -> Rect {
    rect(model::bounds(e))
}

/// The box round `ids`.
pub fn union(doc: &Document, ids: &[Id]) -> Option<Rect> {
    model::union(doc, ids.iter().copied()).map(rect)
}

/// The box round everything on the board.
pub fn content(doc: &Document) -> Option<Rect> {
    model::content_bounds(doc).map(rect)
}

/// The rectangle a drag from `a` to `b` sweeps.
pub fn swept(a: P, b: P) -> Rect {
    Rect::new(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs())
}

/// What a marquee `r` selects, back to front: everything it touches, a
/// frame only when it holds the frame whole (and then the frame stands for
/// the elements in it). Locked elements are left out.
pub fn marquee(doc: &Document, r: &Rect) -> Vec<Id> {
    let whole = |b: &Rect| r.x <= b.x && r.y <= b.y && r.right() >= b.right() && r.bottom() >= b.bottom();
    let frames: Vec<Id> = doc
        .elements()
        .iter()
        .filter(|e| e.is_frame() && !e.locked && whole(&bounds(e)))
        .map(|e| e.id)
        .collect();
    doc.elements()
        .iter()
        .filter(|e| !e.locked)
        .filter(|e| {
            if e.is_frame() {
                frames.contains(&e.id)
            } else {
                !e.frame.is_some_and(|f| frames.contains(&f)) && r.intersects(&bounds(e))
            }
        })
        .map(|e| e.id)
        .collect()
}

/// The frame a box dropped at `r` lands in: the front-most frame holding
/// its centre, other than those in `except`.
pub fn frame_under(doc: &Document, r: &Rect, except: &[Id]) -> Option<Id> {
    let (cx, cy) = (r.x + r.w / 2., r.y + r.h / 2.);
    doc.elements()
        .iter()
        .rev()
        .filter(|e| e.is_frame() && !except.contains(&e.id))
        .find(|e| element_rect(e).contains(cx, cy))
        .map(|e| e.id)
}

/// The elements a frame drawn at `r` takes in: those it holds whole that
/// sit in no frame yet.
pub fn adopted(doc: &Document, r: &Rect) -> Vec<Id> {
    doc.elements()
        .iter()
        .filter(|e| !e.is_frame() && e.frame.is_none() && !e.is_arrow())
        .filter(|e| {
            let b = element_rect(e);
            r.x <= b.x && r.y <= b.y && r.right() >= b.right() && r.bottom() >= b.bottom()
        })
        .map(|e| e.id)
        .collect()
}

/// Which corner or edge of a selection box the pointer holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

impl Handle {
    pub const CORNERS: [Handle; 4] = [Handle::TopLeft, Handle::TopRight, Handle::BottomRight, Handle::BottomLeft];

    pub fn corner(c: model::Corner) -> Handle {
        match c {
            model::Corner::TopLeft => Handle::TopLeft,
            model::Corner::TopRight => Handle::TopRight,
            model::Corner::BottomRight => Handle::BottomRight,
            model::Corner::BottomLeft => Handle::BottomLeft,
        }
    }

    pub fn is_corner(self) -> bool {
        Self::CORNERS.contains(&self)
    }

    /// Where the handle sits on `r`.
    pub fn at(self, r: &Rect) -> P {
        let (x0, y0, x1, y1, xm, ym) = (r.x, r.y, r.right(), r.bottom(), r.x + r.w / 2., r.y + r.h / 2.);
        match self {
            Handle::TopLeft => (x0, y0),
            Handle::Top => (xm, y0),
            Handle::TopRight => (x1, y0),
            Handle::Right => (x1, ym),
            Handle::BottomRight => (x1, y1),
            Handle::Bottom => (xm, y1),
            Handle::BottomLeft => (x0, y1),
            Handle::Left => (x0, ym),
        }
    }

    /// The pointer that resizes from this handle.
    pub fn cursor(self) -> gpui::CursorStyle {
        use gpui::CursorStyle::*;
        match self {
            Handle::Top | Handle::Bottom => ResizeUpDown,
            Handle::Left | Handle::Right => ResizeLeftRight,
            Handle::TopLeft | Handle::BottomRight => ResizeUpLeftDownRight,
            Handle::TopRight | Handle::BottomLeft => ResizeUpRightDownLeft,
        }
    }

    /// The handle at `p` on `r` (canvas units): a corner within
    /// `corner`, else an edge within `reach` (only along an edge longer
    /// than `least`, so small boxes move instead of resizing).
    pub fn find(r: &Rect, p: P, corner: f64, reach: f64, least: f64) -> Option<Handle> {
        let near = |a: P| (a.0 - p.0).abs() <= corner && (a.1 - p.1).abs() <= corner;
        if let Some(h) = Self::CORNERS.into_iter().find(|h| near(h.at(r))) {
            return Some(h);
        }
        let inside_x = p.0 > r.x + corner && p.0 < r.right() - corner;
        let inside_y = p.1 > r.y + corner && p.1 < r.bottom() - corner;
        let long_x = r.w >= least;
        let long_y = r.h >= least;
        if inside_x && long_x && (p.1 - r.y).abs() <= reach {
            Some(Handle::Top)
        } else if inside_x && long_x && (p.1 - r.bottom()).abs() <= reach {
            Some(Handle::Bottom)
        } else if inside_y && long_y && (p.0 - r.x).abs() <= reach {
            Some(Handle::Left)
        } else if inside_y && long_y && (p.0 - r.right()).abs() <= reach {
            Some(Handle::Right)
        } else {
            None
        }
    }

    /// `r` with this handle dragged to `p`; `keep` keeps its aspect
    /// (an edge then grows the other side about the centre). Never smaller
    /// than `least` either way.
    pub fn drag(self, r: &Rect, p: P, keep: bool, least: f64) -> Rect {
        let (mut x0, mut y0, mut x1, mut y1) = (r.x, r.y, r.right(), r.bottom());
        match self {
            Handle::TopLeft => (x0, y0) = p,
            Handle::Top => y0 = p.1,
            Handle::TopRight => (x1, y0) = p,
            Handle::Right => x1 = p.0,
            Handle::BottomRight => (x1, y1) = p,
            Handle::Bottom => y1 = p.1,
            Handle::BottomLeft => (x0, y1) = p,
            Handle::Left => x0 = p.0,
        }
        let left = matches!(self, Handle::TopLeft | Handle::BottomLeft | Handle::Left);
        let top = matches!(self, Handle::TopLeft | Handle::TopRight | Handle::Top);
        if left { x0 = x0.min(x1 - least) } else { x1 = x1.max(x0 + least) }
        if top { y0 = y0.min(y1 - least) } else { y1 = y1.max(y0 + least) }
        let mut out = Rect::new(x0, y0, x1 - x0, y1 - y0);
        if keep && r.w > 0. && r.h > 0. {
            let aspect = r.w / r.h;
            match self {
                Handle::Left | Handle::Right => {
                    let h = out.w / aspect;
                    out.y = r.y + (r.h - h) / 2.;
                    out.h = h;
                }
                Handle::Top | Handle::Bottom => {
                    let w = out.h * aspect;
                    out.x = r.x + (r.w - w) / 2.;
                    out.w = w;
                }
                _ => {
                    let (w, h) = if out.w / out.h > aspect { (out.h * aspect, out.h) } else { (out.w, out.w / aspect) };
                    out.x = if left { x1 - w } else { x0 };
                    out.y = if top { y1 - h } else { y0 };
                    out.w = w;
                    out.h = h;
                }
            }
        }
        out
    }

    /// The corner the model's resize snapping moves, for a corner handle.
    pub fn model_corner(self) -> Option<model::Corner> {
        match self {
            Handle::TopLeft => Some(model::Corner::TopLeft),
            Handle::TopRight => Some(model::Corner::TopRight),
            Handle::BottomRight => Some(model::Corner::BottomRight),
            Handle::BottomLeft => Some(model::Corner::BottomLeft),
            _ => None,
        }
    }
}

/// Where each element of a group lands when the group's box `from` is
/// resized to `to`: every box scales about the group's frame of reference.
pub fn scale_into(from: &Rect, to: &Rect, r: &Rect) -> Rect {
    let sx = if from.w > 0. { to.w / from.w } else { 1. };
    let sy = if from.h > 0. { to.h / from.h } else { 1. };
    Rect::new(to.x + (r.x - from.x) * sx, to.y + (r.y - from.y) * sy, r.w * sx, r.h * sy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_storyboard::{Kind, Note, Op};

    fn note(doc: &mut Document, x: f64, y: f64) -> Id {
        let id = doc.fresh_id();
        let e = Element::new(id, x, y, 100., 100., Kind::Note(Note::default()));
        doc.apply(&[Op::Add { element: e, index: None }]).unwrap();
        id
    }

    #[test]
    fn a_marquee_takes_what_it_touches_and_frames_only_whole() {
        let mut doc = Document::new("t");
        let frame = doc.fresh_id();
        let f = Element::new(frame, 0., 0., 400., 400., Kind::Frame(Default::default()));
        doc.apply(&[Op::Add { element: f, index: Some(0) }]).unwrap();
        let a = note(&mut doc, 10., 10.);
        doc.apply(&[Op::Frame { ids: vec![a], frame: Some(frame) }]).unwrap();
        let b = note(&mut doc, 600., 0.);
        assert_eq!(marquee(&doc, &swept((5., 5.), (20., 20.))), vec![a]);
        assert_eq!(marquee(&doc, &swept((-1., -1.), (401., 401.))), vec![frame]);
        assert_eq!(marquee(&doc, &swept((350., 50.), (650., 60.))), vec![b]);
    }

    #[test]
    fn a_new_frame_takes_in_what_it_holds_whole() {
        let mut doc = Document::new("t");
        let a = note(&mut doc, 10., 10.);
        let _b = note(&mut doc, 150., 10.);
        assert_eq!(adopted(&doc, &Rect::new(0., 0., 200., 200.)), vec![a]);
    }

    #[test]
    fn corners_keep_the_aspect_when_asked_and_never_invert() {
        let r = Rect::new(0., 0., 200., 100.);
        let out = Handle::BottomRight.drag(&r, (400., 120.), true, 1.);
        assert!((out.w / out.h - 2.).abs() < 1e-9);
        let flipped = Handle::Right.drag(&r, (-50., 0.), false, 1.);
        assert_eq!(flipped.w, 1.);
        let edge = Handle::Right.drag(&r, (400., 0.), true, 1.);
        assert_eq!((edge.w, edge.h, edge.y), (400., 200., -50.));
    }

    #[test]
    fn handles_are_found_at_corners_then_edges() {
        let r = Rect::new(0., 0., 200., 100.);
        assert_eq!(Handle::find(&r, (1., 2.), 5., 4., 40.), Some(Handle::TopLeft));
        assert_eq!(Handle::find(&r, (100., 98.), 5., 4., 40.), Some(Handle::Bottom));
        assert_eq!(Handle::find(&r, (100., 50.), 5., 4., 40.), None);
        let small = Rect::new(0., 0., 30., 30.);
        assert_eq!(Handle::find(&small, (15., 1.), 5., 4., 40.), None);
    }

    #[test]
    fn a_group_scales_into_its_new_box() {
        let from = Rect::new(0., 0., 100., 100.);
        let to = Rect::new(0., 0., 200., 50.);
        assert_eq!(scale_into(&from, &to, &Rect::new(50., 50., 50., 50.)), Rect::new(100., 25., 100., 25.));
    }
}
