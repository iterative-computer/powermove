//! Convert a stroke to filled geometry, with a rule-aware alignment for closed paths.

use i_overlay::{
    core::{fill_rule::FillRule as OverlayFill, overlay_rule::OverlayRule},
    float::single::SingleFloatOverlay,
};
use kurbo::{BezPath, PathEl, Stroke, StrokeOpts};
use pm_model::schema::StrokeAlign;

use super::scene::{CoverageItem, FillRule, ItemStyle};

fn polygon(path: &BezPath, tolerance: f64) -> Vec<Vec<[f64; 2]>> {
    let mut out = Vec::<Vec<[f64; 2]>>::new();
    kurbo::flatten(path.iter(), tolerance, |el| match el {
        PathEl::MoveTo(p) => out.push(vec![[p.x, p.y]]),
        PathEl::LineTo(p) => {
            if let Some(current) = out.last_mut() {
                current.push([p.x, p.y]);
            }
        }
        _ => {}
    });
    out.retain(|c| c.len() >= 3 && c.iter().flatten().all(|v| v.is_finite()));
    out
}

/// Open contours remain centered. A closed contour uses its compound fill
/// rule to decide which side of the stroke to keep.
pub fn stroke_outline(
    path: &BezPath,
    stroke: &Stroke,
    align: Option<&StrokeAlign>,
    rule: FillRule,
    tolerance: f64,
) -> BezPath {
    let expand = |path: &BezPath, stroke: &Stroke| {
        kurbo::stroke(path.iter(), stroke, &StrokeOpts::default(), tolerance / 4.0)
    };
    let align = match align {
        Some(StrokeAlign::Inside) => OverlayRule::Intersect,
        Some(StrokeAlign::Outside) => OverlayRule::Difference,
        _ => return expand(path, stroke),
    };
    let mut closed = BezPath::new();
    let mut open = BezPath::new();
    for contour in crate::animator::contours(path) {
        if matches!(contour.elements().last(), Some(PathEl::ClosePath)) {
            closed.extend(contour);
        } else {
            open.extend(contour);
        }
    }
    let mut result = expand(&open, stroke);
    if closed.elements().is_empty() {
        return result;
    }
    let fill = CoverageItem {
        path: closed.clone(),
        transform: kurbo::Affine::IDENTITY,
        style: ItemStyle::Fill(rule),
        color: [0.0; 4],
    }
    .device_outline();
    let mut wide = stroke.clone();
    wide.width *= 2.0;
    let band = expand(&closed, &wide);
    let shapes = polygon(&band, tolerance).overlay_as::<i64>(
        &polygon(&fill, tolerance),
        align,
        OverlayFill::NonZero,
    );
    for contour in shapes.into_iter().flatten() {
        let mut points = contour.into_iter();
        if let Some(p) = points.next() {
            result.move_to((p[0], p[1]));
            for p in points {
                result.line_to((p[0], p[1]));
            }
            result.close_path();
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{Cap, Join, Rect, Shape};

    #[test]
    fn alignment_clips_against_the_full_even_odd_fill() {
        let mut path = Rect::new(0.0, 0.0, 100.0, 100.0).to_path(0.01);
        path.extend(Rect::new(25.0, 25.0, 75.0, 75.0).path_elements(0.01));
        let inside = stroke_outline(
            &path,
            &Stroke::new(5.0),
            Some(&StrokeAlign::Inside),
            FillRule::EvenOdd,
            0.01,
        );
        let outside = stroke_outline(
            &path,
            &Stroke::new(5.0),
            Some(&StrokeAlign::Outside),
            FillRule::EvenOdd,
            0.01,
        );
        assert!(inside.contains((2.0, 50.0).into()));
        assert!(!inside.contains((27.0, 50.0).into()));
        assert!(outside.contains((27.0, 50.0).into()));
        assert!(!outside.contains((2.0, 50.0).into()));
        assert!(outside.contains((-2.0, 50.0).into()));
    }

    #[test]
    fn outlines_keep_cap_join_and_dashes() {
        let mut path = BezPath::new();
        path.move_to((10.0, 20.0));
        path.line_to((100.0, 20.0));
        let solid = Stroke::new(8.0)
            .with_caps(Cap::Round)
            .with_join(Join::Round);
        let round = stroke_outline(&path, &solid, None, FillRule::NonZero, 0.01);
        assert!((round.bounding_box().x0 - 6.0).abs() < 0.01);
        let dashed = solid.with_caps(Cap::Butt).with_dashes(0.0, &[10.0, 10.0]);
        let a = stroke_outline(&path, &dashed, None, FillRule::NonZero, 0.01);
        let b = stroke_outline(
            &path,
            &dashed.with_dashes(10.0, &[10.0, 10.0]),
            None,
            FillRule::NonZero,
            0.01,
        );
        assert!(a.contains((15.0, 20.0).into()));
        assert!(!a.contains((25.0, 20.0).into()));
        assert!(!b.contains((15.0, 20.0).into()));
        assert!(b.contains((25.0, 20.0).into()));
    }
}
