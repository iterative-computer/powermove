//! Outline control box pen for font-ink bounds; no painter.
use skrifa::outline::OutlinePen;

/// Bounds of outline control points, including off-curve points.
#[derive(Default)]
pub struct ControlBox(Option<[f32; 4]>);

impl ControlBox {
    pub fn bounds(&self) -> Option<[f32; 4]> {
        self.0
    }

    fn point(&mut self, x: f32, y: f32) {
        let Some(b) = &mut self.0 else {
            self.0 = Some([x, y, x, y]);
            return;
        };
        b[0] = b[0].min(x);
        b[1] = b[1].min(y);
        b[2] = b[2].max(x);
        b[3] = b[3].max(y);
    }
}

impl OutlinePen for ControlBox {
    fn move_to(&mut self, x: f32, y: f32) {
        self.point(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.point(x, y);
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.point(cx0, cy0);
        self.point(x, y);
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.point(cx0, cy0);
        self.point(cx1, cy1);
        self.point(x, y);
    }
    fn close(&mut self) {}
}
