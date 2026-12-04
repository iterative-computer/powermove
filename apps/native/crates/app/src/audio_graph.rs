//! An audio effect's graph in Properties (`metadata.audioGraph`): the EQ's
//! response over its field well, or a gain-reduction meter that reads what
//! playback hears as it draws, so a reading needs no publication of the panel.
use gpui::{prelude::*, *};
use serde_json::Value;
use std::sync::Arc;

/// The gain reduction a meter's full width shows (dB).
const REDUCTION_SPAN_DB: f32 = 24.;

#[derive(Debug)]
pub(crate) enum AudioGraph {
    /// dB at log-spaced frequencies from 20 Hz to 20 kHz, over ±`range`.
    Curve { db: Vec<f32>, range: f32 },
    /// `effect` on `strip` (a top-level layer id).
    Reduction { strip: String, effect: String },
}

impl AudioGraph {
    pub(crate) fn read(value: &Value) -> Option<Self> {
        if let Some(curve) = value["curve"].as_array() {
            let db: Vec<f32> = curve
                .iter()
                .filter_map(|d| d.as_f64().map(|d| d as f32))
                .collect();
            let range = value["range"].as_f64().unwrap_or(18.) as f32;
            return (db.len() >= 2 && range > 0.).then_some(Self::Curve { db, range });
        }
        let reduction = &value["reduction"];
        Some(Self::Reduction {
            strip: reduction["strip"].as_str()?.to_owned(),
            effect: reduction["effect"].as_str()?.to_owned(),
        })
    }

    pub(crate) fn element(self: Arc<Self>, tokens: &pm_design::Tokens) -> AnyElement {
        let (c, m) = (&tokens.colors, &tokens.metrics);
        let ink = rgb(c.accent);
        let rule = pm_shell::kit::ink(c.text, tokens.translucency.hover);
        let zero = pm_shell::kit::ink(c.text, tokens.translucency.selected);
        let hair = px(m.border);
        let stroke = px(m.border * 1.5);
        let inset = m.inner_radius;
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let line = |x: Pixels,
                            y: Pixels,
                            w: Pixels,
                            h: Pixels,
                            colour: Rgba,
                            window: &mut Window| {
                    window.paint_quad(fill(
                        Bounds::new(bounds.origin + point(x, y), size(w, h)),
                        colour,
                    ));
                };
                let (w, h) = (bounds.size.width, bounds.size.height);
                match &*self {
                    AudioGraph::Curve { db, range } => {
                        // Decades (100 Hz, 1 kHz, 10 kHz) and the 0 dB line.
                        for decade in [100f32, 1000., 10000.] {
                            let x = w * ((decade / 20.).log10() / 3.);
                            line(x, px(0.), hair, h, rule, window);
                        }
                        line(px(0.), h / 2., w, hair, zero, window);
                        let plot = h - px(2. * inset);
                        let at = |i: usize, d: f32| {
                            let x = w * (i as f32 / (db.len() - 1) as f32);
                            let y = px(inset) + plot * (0.5 - d / (2. * range));
                            bounds.origin + point(x, y)
                        };
                        let mut path = PathBuilder::stroke(stroke);
                        path.move_to(at(0, db[0]));
                        for (i, d) in db.iter().enumerate().skip(1) {
                            path.line_to(at(i, *d));
                        }
                        if let Ok(path) = path.build() {
                            window.paint_path(path, ink);
                        }
                    }
                    AudioGraph::Reduction { strip, effect } => {
                        // From the trailing edge in, as far as the gain taken off.
                        let heard = pm_audio::meter::heard_reduction(strip, effect);
                        let taken = heard.map_or(0., |db| (-db / REDUCTION_SPAN_DB).clamp(0., 1.));
                        if taken > 0. {
                            line(w * (1. - taken), px(0.), w * taken, h, ink, window);
                        }
                        // Playback publishes its meters while it runs: draw
                        // the next reading until it stops.
                        if heard.is_some() {
                            window.request_animation_frame();
                        }
                    }
                }
            },
        )
        .size_full()
        .into_any_element()
    }
}
