//! What AppKit writes on a stack, drawn by us.
use super::*;

/// "+1": the square after the faces, for those a stack doesn't show.
pub(super) fn more(_people: usize, side: u32) -> Option<Pixmap> {
    let mut out = Pixmap::new(side, side)?;
    let s = side as f32;
    let mut paint = Paint { anti_alias: true, ..Paint::default() };
    // Of its own, so white reads on it whatever it stands on.
    paint.set_color_rgba8(104, 100, 95, 255);
    out.fill_path(&square(0., 0., s, s * CORNER)?, &paint, FillRule::Winding, Transform::identity(), None);
    Some(out)
}
