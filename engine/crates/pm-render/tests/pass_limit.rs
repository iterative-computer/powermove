//! A frame that records more passes than one submission may hold is
//! submitted in pieces (`slices.rs`, `relieve`).
//!
//! wgpu's Metal backend loses the device once 4096 command buffers wait
//! unsubmitted, and a layer with a blend mode costs several each (its
//! content, the snapshot of what it blends with, the blend itself). Before
//! the frame was submitted in pieces, 372 blended shape layers in one
//! composition could not be rendered at all.
//!
//! The frame here holds 1,500 blended solids (the accumulator's own blend
//! path, which resolves nothing) and 450 blended ellipses (resolved through
//! the vector cache), none overlapping, over an opaque black background:
//! `add` then gives the pixels of the same layers with normal blend, which
//! render in a handful of batched passes.

mod support;

use pm_perf::Counter;
use pm_protocol::color::Precision;
use pm_protocol::common::Size;
use pm_render::{MapResolver, OutputKind, RenderRequest, Renderer};
use serde_json::{Value, json};
use support::doc::*;
use support::ticks;

const W: u32 = 512;
const H: u32 = 288;
const DUR: f64 = 2.0;
const SOLIDS: usize = 1500;
const ELLIPSES: usize = 450;

const COLORS: [&str; 6] = [
    "#FF6B1A", "#4C8DFF", "#3FCF8E", "#F0C020", "#C04080", "#20E0E0",
];

fn document(blend: &str) -> pm_model::Document {
    let mut layers = Vec::with_capacity(SOLIDS + ELLIPSES);
    // The upper half: 4 x 4 solids on whole pixels, one per cell.
    for i in 0..SOLIDS {
        let (column, row) = (i % 128, i / 128);
        let mut solid = layer(
            &format!("s{i}"),
            "solid",
            json!({ "color": COLORS[i % COLORS.len()], "w": 4, "h": 4 }),
            (column * 4) as f64,
            (row * 4) as f64,
            DUR,
        );
        solid["blend"] = Value::from(blend);
        layers.push(solid);
    }
    // The lower half: ellipses, each well inside its own 8 x 8 cell.
    for i in 0..ELLIPSES {
        let (column, row) = (i % 64, i / 64);
        let mut ellipse = layer(
            &format!("e{i}"),
            "shape",
            json!({ "shape": "ellipse", "color": COLORS[i % COLORS.len()], "w": 4, "h": 4,
                "radius": 0, "stroke": 0, "strokeColor": "#ffffff", "points": 5 }),
            (column * 8 + 2) as f64,
            (H / 2 + 8 + row as u32 * 8 + 2) as f64,
            DUR,
        );
        ellipse["blend"] = Value::from(blend);
        layers.push(ellipse);
    }
    load(&project(W, H, DUR, solid_fill("#000000"), layers))
}

/// The frame's pixels and the passes it recorded.
fn render(r: &mut Renderer, doc: &pm_model::Document, req: &RenderRequest) -> (Vec<f32>, u64) {
    let before = pm_perf::snapshot();
    let frame = r
        .render(doc, "Ptest-root", ticks(0.5), req, &MapResolver::default())
        .unwrap();
    let recorded = pm_perf::snapshot().since(&before);
    assert!(frame.failures.is_empty(), "{:?}", frame.failures);
    let pixels = r.read_rgba(&frame).unwrap();
    r.recycle(frame);
    (
        pixels,
        recorded.get(Counter::RenderPasses) + recorded.get(Counter::ComputePasses),
    )
}

#[test]
fn a_frame_of_thousands_of_blended_layers_renders() {
    if !pm_perf::ENABLED {
        return;
    }
    let mut r = Renderer::headless().unwrap();
    let preview = RenderRequest::at_scale(Size::new(W, H), 1.0, Precision::Float16);
    let mut final_frame = preview.clone();
    final_frame.output_kind = OutputKind::Final;
    for (name, req) in [("preview", preview), ("final", final_frame)] {
        let (blended, passes) = render(&mut r, &document("add"), &req);
        // Two command buffers a pass at least, 4096 unsubmitted at most.
        assert!(
            passes > 2048,
            "{name}: {passes} passes fit one submission, so this tests nothing"
        );
        let (plain, plain_passes) = render(&mut r, &document("normal"), &req);
        assert!(plain_passes < passes / 2, "{name}: {plain_passes} passes");
        assert_eq!(blended.len(), plain.len());
        let mut lit = 0usize;
        for (i, (a, b)) in blended.iter().zip(&plain).enumerate() {
            assert!(
                (a - b).abs() <= 2.0 / 255.0,
                "{name}: channel {i} is {a} blended and {b} plain"
            );
            lit += usize::from(*a > 0.5 && i % 4 != 3);
        }
        // The layers are there: every solid lights 16 pixels in at least
        // one channel.
        assert!(lit > SOLIDS * 16, "{name}: {lit} lit channels");
    }
}
