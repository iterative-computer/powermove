//! One text unit's spring response. Sample it while compiling the panel,
//! leaving the paint callback independent of the evaluator.
use gpui::{prelude::*, *};
use serde_json::Value;
use std::sync::Arc;

#[derive(Debug)]
pub(crate) struct SpringGraph {
    points: [f32; 241],
    fraction: f32,
}

impl SpringGraph {
    pub(crate) fn read(value: &Value) -> Option<Self> {
        let [stiffness, damping, mass, fraction]: [f64; 4] =
            serde_json::from_value(value.clone()).ok()?;
        Some(Self {
            points: pm_eval::text_anim::stagger_spring_samples([stiffness, damping, mass]),
            fraction: fraction.clamp(0., 1.) as f32,
        })
    }

    pub(crate) fn element(self: Arc<Self>, tokens: &pm_design::Tokens) -> AnyElement {
        let (c, m) = (&tokens.colors, &tokens.metrics);
        let grid = pm_shell::kit::ink(c.text, tokens.translucency.grid);
        let target = pm_shell::kit::ink(c.text, tokens.translucency.selected);
        let ink = rgb(c.text);
        let accent = rgb(c.accent);
        let inset = px(m.dock_gap);
        let hair = px(m.border);
        let radius = px(m.symbol_inline / 4.);
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let origin = bounds.origin + point(inset, inset);
                let width = (bounds.size.width - inset * 2.).max(px(1.));
                let height = (bounds.size.height - inset * 2.).max(px(1.));
                let peak = self.points.iter().copied().fold(1.25_f32, f32::max);
                let at = |x: f32, y: f32| {
                    origin + point(width * x, height * (1. - y / peak))
                };
                for i in 0..=4 {
                    let x = i as f32 / 4.;
                    window.paint_quad(fill(Bounds::new(at(x, peak), size(hair, height)), grid));
                }
                for y in [0., 0.5] {
                    window.paint_quad(fill(Bounds::new(at(0., y), size(width, hair)), grid));
                }
                let mut guide = PathBuilder::stroke(hair).dash_array(&[hair * 4., hair * 4.]);
                guide.move_to(at(0., 1.));
                guide.line_to(at(1., 1.));
                if let Ok(path) = guide.build() {
                    window.paint_path(path, target);
                }

                let mut trace = PathBuilder::stroke(hair * 1.8);
                trace.move_to(at(0., 0.));
                if self.fraction > 0. {
                    for (i, value) in self.points.iter().enumerate().skip(1) {
                        let progress = i as f32 / (self.points.len() - 1) as f32;
                        trace.line_to(at(progress * self.fraction, *value));
                    }
                } else {
                    trace.line_to(at(0., 1.));
                }
                if self.fraction < 1. {
                    trace.line_to(at(1., 1.));
                }
                if let Ok(path) = trace.build() {
                    window.paint_path(path, ink);
                }
                let end = at(self.fraction, 1.);
                window.paint_quad(
                    PaintQuad::new(Bounds::new(
                        end - point(radius, radius),
                        size(radius * 2., radius * 2.),
                    ))
                    .corner_radii(Corners::all(radius))
                    .background(accent),
                );
            },
        )
        .size_full()
        .into_any_element()
    }
}
