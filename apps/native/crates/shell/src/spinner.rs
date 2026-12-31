//! The turning arc of work under way.
use gpui::{prelude::*, *};
use pm_design::Tokens;

pub fn spinner(time: f64, tokens: &Tokens) -> impl IntoElement + use<> {
    spinner_sized(time, tokens, tokens.typography.reading)
}
/// The spinner at `size` points (a row's status pill keeps it small).
pub fn spinner_sized(time: f64, tokens: &Tokens, size: f32) -> impl IntoElement + use<> {
    let colour = tokens.colors.secondary;
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let radius = f64::from(size) / 2. - 1.;
            let centre = bounds.center();
            let at = |turn: f64| {
                let angle = turn * std::f64::consts::TAU;
                centre
                    + point(
                        px((angle.cos() * radius) as f32),
                        px((angle.sin() * radius) as f32),
                    )
            };
            let mut builder = PathBuilder::stroke(px(1.5));
            const SEGMENTS: usize = 24;
            builder.move_to(at(time));
            for segment in 1..=SEGMENTS {
                builder.line_to(at(time + 0.75 * segment as f64 / SEGMENTS as f64));
            }
            if let Ok(path) = builder.build() {
                window.paint_path(path, rgb(colour));
            }
        },
    )
    .flex_none()
    .size(px(size))
}
