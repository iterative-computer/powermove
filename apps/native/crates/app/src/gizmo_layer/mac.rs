//! The outline's Core Animation shape layers.
use super::*;
use objc2::{msg_send, rc::Retained, runtime::AnyObject};
use objc2_core_graphics::{CGColor, CGColorSpace, CGMutablePath};
use objc2_foundation::ns_string;
use objc2_quartz_core::{CALayer, CAShapeLayer, CATransaction};

pub struct GizmoLayer {
    parent: Retained<CALayer>,
    root: Retained<CALayer>,
    preview: Retained<CAShapeLayer>,
    shapes: Vec<Retained<CAShapeLayer>>,
}
impl GizmoLayer {
    pub fn new(parent: Retained<CALayer>) -> Self {
        let root = CALayer::new();
        root.setMasksToBounds(true);
        root.setZPosition(10.);
        parent.addSublayer(&root);
        // Difference needs the picture as its backdrop. Inside the transparent
        // gizmo group it would only see the other marks. Keep all preview
        // edges in one path so their shared corners invert just once.
        let preview = CAShapeLayer::new();
        preview.setHidden(true);
        preview.setMasksToBounds(true);
        preview.setZPosition(11.);
        // SAFETY: Core Animation accepts an NSString blend mode as its filter.
        unsafe { preview.setCompositingFilter(Some(ns_string!("differenceBlendMode"))) };
        parent.addSublayer(&preview);
        Self {
            parent,
            root,
            preview,
            shapes: vec![],
        }
    }
    /// Still attached to `parent` (the viewer's layer can be replaced).
    pub fn on(&self, parent: &CALayer) -> bool {
        std::ptr::eq(&*self.parent, parent)
    }
    pub fn set(&mut self, lines: &[OverlayLine], marks: &[Mark], at: Placement, scale: f64) {
        let groups = drawing(lines, marks, at, scale);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.root.setFrame(NSRect::new(
            NSPoint::new(0., 0.),
            NSSize::new(at.view[0], at.view[1]),
        ));
        let space = CGColorSpace::with_name(Some(unsafe {
            objc2_core_graphics::kCGColorSpaceExtendedLinearDisplayP3
        }));
        let colour = |c: Option<[f32; 4]>| {
            let components = c?.map(f64::from);
            space
                .as_deref()
                .and_then(|space| unsafe { CGColor::new(Some(space), components.as_ptr()) })
        };
        let null = std::ptr::null();
        let mut used = 0;
        self.preview.setHidden(true);
        for (look, draws) in &groups {
            let shape = if look.invert {
                self.preview.setFrame(self.root.bounds());
                &self.preview
            } else {
                if used == self.shapes.len() {
                    let shape = CAShapeLayer::new();
                    self.root.addSublayer(&shape);
                    self.shapes.push(shape);
                }
                used += 1;
                &self.shapes[used - 1]
            };
            let path = CGMutablePath::new();
            for draw in draws {
                unsafe {
                    match *draw {
                        Draw::Rect(r) => CGMutablePath::add_rect(Some(&path), null, r),
                        Draw::Ellipse(r) => CGMutablePath::add_ellipse_in_rect(Some(&path), null, r),
                        Draw::Line([x0, y0, x1, y1]) => {
                            CGMutablePath::move_to_point(Some(&path), null, x0, y0);
                            CGMutablePath::add_line_to_point(Some(&path), null, x1, y1);
                        }
                        Draw::Triangle([x0, y0, x1, y1, x2, y2]) => {
                            CGMutablePath::move_to_point(Some(&path), null, x0, y0);
                            CGMutablePath::add_line_to_point(Some(&path), null, x1, y1);
                            CGMutablePath::add_line_to_point(Some(&path), null, x2, y2);
                            CGMutablePath::close_subpath(Some(&path));
                        }
                        Draw::Quad([x0, y0, x1, y1, x2, y2, x3, y3]) => {
                            CGMutablePath::move_to_point(Some(&path), null, x0, y0);
                            CGMutablePath::add_line_to_point(Some(&path), null, x1, y1);
                            CGMutablePath::add_line_to_point(Some(&path), null, x2, y2);
                            CGMutablePath::add_line_to_point(Some(&path), null, x3, y3);
                            CGMutablePath::close_subpath(Some(&path));
                        }
                        Draw::RoundQuad(q, round) => {
                            // From the middle of the last edge, each corner
                            // an arc tangent to its two edges.
                            let p = |i: usize| (q[2 * (i % 4)], q[2 * (i % 4) + 1]);
                            let (a, d) = (p(3), p(0));
                            CGMutablePath::move_to_point(
                                Some(&path),
                                null,
                                (a.0 + d.0) / 2.,
                                (a.1 + d.1) / 2.,
                            );
                            for i in 0..4 {
                                let (c, n) = (p(i), p(i + 1));
                                CGMutablePath::add_arc_to_point(
                                    Some(&path),
                                    null,
                                    c.0,
                                    c.1,
                                    n.0,
                                    n.1,
                                    round,
                                );
                            }
                            CGMutablePath::close_subpath(Some(&path));
                        }
                    }
                }
            }
            shape.setHidden(false);
            shape.setContentsScale(scale);
            shape.setFillColor(colour(look.fill).as_deref());
            shape.setStrokeColor(colour(look.stroke).as_deref());
            shape.setLineWidth(stroke_width(f64::from(look.width), scale));
            shape.setPath(Some(&path));
            // The halo comes from an explicit shadow path (the stroke's
            // outline, or the filled shape), so Core Animation never has to
            // find it in the layer's pixels; a halo-only layer (no paint)
            // casts it under a mark drawn above.
            if let Some(halo) = look.halo {
                let stroked = match look.fill {
                    Some(_) => None,
                    None => unsafe {
                        objc2_core_graphics::CGPath::new_copy_by_stroking_path(
                            Some(&path),
                            null,
                            stroke_width(f64::from(look.width), scale),
                            objc2_core_graphics::CGLineCap::Butt,
                            objc2_core_graphics::CGLineJoin::Miter,
                            10.,
                        )
                    },
                };
                shape.setShadowPath(Some(stroked.as_deref().unwrap_or(&path)));
                shape.setShadowColor(colour(Some([0., 0., 0., 1.])).as_deref());
                shape.setShadowOpacity(halo.opacity);
                shape.setShadowRadius(f64::from(halo.radius));
                // y-up: a shadow falling down the screen is negative.
                shape.setShadowOffset(NSSize::new(0., -f64::from(halo.offset)));
            } else {
                shape.setShadowOpacity(0.);
                shape.setShadowPath(None);
            }
        }
        for shape in &self.shapes[used..] {
            shape.setHidden(true);
        }
        CATransaction::commit();
    }
    pub fn clear(&mut self) {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.preview.setHidden(true);
        for shape in &self.shapes {
            shape.setHidden(true);
        }
        CATransaction::commit();
    }
}
impl Drop for GizmoLayer {
    fn drop(&mut self) {
        self.preview.removeFromSuperlayer();
        self.root.removeFromSuperlayer();
    }
}
// SAFETY: Core Animation layers may be changed from any thread; the mutex
// keeps the outline's own changes (main, kernel reply and render threads)
// in order.
unsafe impl Send for Locked {}
impl Lock {
    /// Main thread: the layer under `parent` (the viewer's can be replaced).
    pub fn attach(&self, parent: Retained<CALayer>) {
        let mut l = self.0.0.lock().unwrap();
        if l.layer.as_ref().is_none_or(|layer| !layer.on(&parent)) {
            l.layer = Some(GizmoLayer::new(parent));
        }
    }
}
/// The viewer view's layer, as a CALayer.
pub fn layer_of(object: &AnyObject) -> Option<Retained<CALayer>> {
    let layer: Option<Retained<CALayer>> = unsafe { msg_send![object, layer] };
    layer
}
