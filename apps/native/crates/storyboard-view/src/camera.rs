//! Where the board stands in the window: the canvas point at the view's
//! top-left corner and the zoom (screen points per canvas unit).

/// The board's view. Canvas units are points at 100 %; y grows down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

/// An axis-aligned rectangle in canvas units or screen points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
    pub fn intersects(&self, other: &Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }
    pub fn union(&self, other: &Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Rect::new(
            x,
            y,
            self.right().max(other.right()) - x,
            self.bottom().max(other.bottom()) - y,
        )
    }
    pub fn inset(&self, by: f64) -> Rect {
        Rect::new(self.x + by, self.y + by, self.w - 2. * by, self.h - 2. * by)
    }
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            x: 0.,
            y: 0.,
            zoom: 1.,
        }
    }
}

impl Camera {
    /// The furthest out and in the board zooms (5 % to 1600 %).
    pub const MIN_ZOOM: f64 = 0.05;
    pub const MAX_ZOOM: f64 = 16.;

    /// A canvas point's place in the view.
    pub fn to_screen(&self, x: f64, y: f64) -> (f64, f64) {
        ((x - self.x) * self.zoom, (y - self.y) * self.zoom)
    }
    /// The canvas point under a place in the view.
    pub fn to_canvas(&self, x: f64, y: f64) -> (f64, f64) {
        (x / self.zoom + self.x, y / self.zoom + self.y)
    }
    /// A canvas rectangle's place in the view.
    pub fn rect_to_screen(&self, r: &Rect) -> Rect {
        let (x, y) = self.to_screen(r.x, r.y);
        Rect::new(x, y, r.w * self.zoom, r.h * self.zoom)
    }
    /// The canvas rectangle a view of `width` × `height` points shows.
    pub fn visible(&self, width: f64, height: f64) -> Rect {
        Rect::new(self.x, self.y, width / self.zoom, height / self.zoom)
    }
    /// Zooms by `factor` keeping the canvas point under `(sx, sy)` still.
    pub fn zoom_about(&mut self, sx: f64, sy: f64, factor: f64) {
        let (cx, cy) = self.to_canvas(sx, sy);
        self.zoom = (self.zoom * factor).clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        self.x = cx - sx / self.zoom;
        self.y = cy - sy / self.zoom;
    }
    /// Moves the view by a screen distance (a scroll or a hand-tool drag).
    pub fn pan(&mut self, dx: f64, dy: f64) {
        self.x -= dx / self.zoom;
        self.y -= dy / self.zoom;
    }
    /// The camera that shows `content` whole in a view of `width` ×
    /// `height` points with `margin` points round it, never past
    /// `max_zoom`.
    pub fn fit(content: &Rect, width: f64, height: f64, margin: f64, max_zoom: f64) -> Self {
        let room_w = (width - 2. * margin).max(1.);
        let room_h = (height - 2. * margin).max(1.);
        let zoom = (room_w / content.w.max(1.))
            .min(room_h / content.h.max(1.))
            .clamp(Self::MIN_ZOOM, max_zoom);
        let cx = content.x + content.w / 2.;
        let cy = content.y + content.h / 2.;
        Self {
            x: cx - width / 2. / zoom,
            y: cy - height / 2. / zoom,
            zoom,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zooming_keeps_the_point_under_the_pointer_still() {
        let mut camera = Camera { x: 100., y: -40., zoom: 0.5 };
        let before = camera.to_canvas(300., 200.);
        camera.zoom_about(300., 200., 2.7);
        let after = camera.to_canvas(300., 200.);
        assert!((before.0 - after.0).abs() < 1e-9 && (before.1 - after.1).abs() < 1e-9);
        assert!((camera.zoom - 1.35).abs() < 1e-12);
    }

    #[test]
    fn fit_centres_the_content_and_respects_the_cap() {
        let content = Rect::new(-500., -250., 1000., 500.);
        let camera = Camera::fit(&content, 1200., 800., 100., 1.);
        assert!((camera.zoom - 1.).abs() < 1e-12);
        let (sx, sy) = camera.to_screen(0., 0.);
        assert!((sx - 600.).abs() < 1e-9 && (sy - 400.).abs() < 1e-9);
        let small = Camera::fit(&Rect::new(0., 0., 10_000., 10.), 1200., 800., 100., 1.);
        assert!((small.zoom - 0.1).abs() < 1e-12);
    }
}
