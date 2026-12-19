//! View-only navigation. Source: v1.2.0 viewer.ts:179–254, 1000–1086,
//! 1566–1583, 1766–1776, 1886–1920. No drawing or layout policy.
use crate::{Error, finite};

/// The range navigation reaches. Stored values may sit lower, down to 0.02.
pub const ZOOM_MIN: f64 = 0.05;
pub const ZOOM_MAX: f64 = 8.0;

pub fn wheel_zoom_factor(delta: f64) -> Result<f64, Error> {
    Ok((-finite(delta)? * 0.006).exp().clamp(0.5, 2.0))
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}
impl Point {
    pub fn checked(self) -> Result<Self, Error> {
        finite(self.x)?;
        finite(self.y)?;
        Ok(self)
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}
impl Size {
    pub fn checked(self) -> Result<Self, Error> {
        if finite(self.width)? <= 0.0 || finite(self.height)? <= 0.0 {
            return Err(Error::Invalid("extent"));
        }
        Ok(self)
    }
}
/// Host supplies usable geometry and fit inset from approved design tokens.
/// DESIGN-TODO(opus): fit inset and zoom-marquee threshold; no native values chosen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub stage: Size,
    pub composition: Size,
    pub fit_inset: f64,
}
impl Viewport {
    pub fn checked(self) -> Result<Self, Error> {
        self.stage.checked()?;
        self.composition.checked()?;
        if finite(self.fit_inset)? < 0.0
            || self.fit_inset * 2.0 >= self.stage.width.min(self.stage.height)
        {
            return Err(Error::Invalid("fit inset"));
        }
        Ok(self)
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Navigation {
    pub fit: bool,
    pub zoom: f64,
    pub pan: Point,
}
impl Default for Navigation {
    fn default() -> Self {
        Self {
            fit: true,
            zoom: 1.0,
            pan: Point::default(),
        }
    }
}
impl Navigation {
    pub fn checked(self) -> Result<Self, Error> {
        if !(0.02..=8.0).contains(&finite(self.zoom)?) {
            return Err(Error::Invalid("zoom"));
        }
        self.pan.checked()?;
        Ok(self)
    }
    /// A placement as drawn: Fit shows a small or a huge composition outside
    /// the range a stored zoom is kept to.
    fn placed(self) -> Result<Self, Error> {
        if finite(self.zoom)? <= 0.0 {
            return Err(Error::Invalid("zoom"));
        }
        self.pan.checked()?;
        Ok(self)
    }
    pub fn shown(self, viewport: Viewport) -> Result<f64, Error> {
        self.checked()?;
        viewport.checked()?;
        Ok(if self.fit {
            ((viewport.stage.width - 2.0 * viewport.fit_inset) / viewport.composition.width)
                .min(
                    (viewport.stage.height - 2.0 * viewport.fit_inset)
                        / viewport.composition.height,
                )
                .clamp(0.02, 8.0)
        } else {
            self.zoom.clamp(0.02, 8.0)
        })
    }
    pub fn origin(self, viewport: Viewport) -> Result<Point, Error> {
        let zoom = self.shown(viewport)?;
        let pan = if self.fit { Point::default() } else { self.pan };
        Point {
            x: (viewport.stage.width - viewport.composition.width * zoom) / 2.0 + pan.x,
            y: (viewport.stage.height - viewport.composition.height * zoom) / 2.0 + pan.y,
        }
        .checked()
    }
    pub fn set_zoom(self, zoom: f64) -> Result<Self, Error> {
        finite(zoom)?;
        self.checked()?;
        Ok(Self {
            fit: false,
            zoom: zoom.clamp(ZOOM_MIN, ZOOM_MAX),
            pan: if self.fit { Point::default() } else { self.pan },
        })
    }
    pub fn fit(self) -> Self {
        Self {
            fit: true,
            pan: Point::default(),
            ..self
        }
    }
    /// Zoom by `factor` keeping the point at `offset` (pointer minus stage
    /// centre) fixed on screen, clamped by `limit` (highest zoom the display
    /// can show).
    pub fn zoom_at_offset(
        self,
        offset: Point,
        factor: f64,
        limit: f64,
    ) -> Result<Self, Error> {
        self.placed()?;
        offset.checked()?;
        if finite(factor)? <= 0.0 {
            return Err(Error::Invalid("zoom factor"));
        }
        if limit.is_nan() {
            return Err(Error::Invalid("zoom limit"));
        }
        let zoom = (self.zoom * factor).clamp(ZOOM_MIN, ZOOM_MAX.min(limit).max(ZOOM_MIN));
        let start = if self.fit { Point::default() } else { self.pan };
        let kept = 1.0 - zoom / self.zoom;
        let pan = Point {
            x: start.x + (offset.x - start.x) * kept,
            y: start.y + (offset.y - start.y) * kept,
        }
        .checked()?;
        Ok(Self {
            fit: false,
            zoom,
            pan,
        })
    }
    pub fn pan_offset(self, delta: Point) -> Result<Self, Error> {
        self.placed()?;
        delta.checked()?;
        let start = if self.fit { Point::default() } else { self.pan };
        let pan = Point {
            x: start.x + delta.x,
            y: start.y + delta.y,
        }
        .checked()?;
        Ok(Self {
            fit: false,
            zoom: self.zoom,
            pan,
        })
    }
    pub fn out_of_view(self, viewport: Viewport, source_active: bool) -> Result<bool, Error> {
        let origin = self.origin(viewport)?;
        let zoom = self.shown(viewport)?;
        Ok(!self.fit
            && !source_active
            && (origin.x + viewport.composition.width * zoom <= 0.0
                || origin.x >= viewport.stage.width
                || origin.y + viewport.composition.height * zoom <= 0.0
                || origin.y >= viewport.stage.height))
    }
}
