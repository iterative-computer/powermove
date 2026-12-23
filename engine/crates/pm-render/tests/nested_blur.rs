//! Precomps with motion blur inside each other, at the export's settings.
//!
//! Each level plans its content once a shutter sample, so two levels of 16
//! samples plan 256 of what the inner one holds, and nearly all of it comes
//! out the same and is dropped again. A frame's limits on nested
//! compositions must not mistake that for a runaway project: every
//! document here is an ordinary one, and exports.
//!
//! The picture is held against the same document with motion blur off
//! wherever it cannot show (nothing moves inside or with the layer), and
//! otherwise against the mean of the frames its samples show.

mod support;

use pm_protocol::color::Precision;
use pm_protocol::common::Size;
use pm_protocol::frame::MotionBlurKind;
use pm_render::motion::{MotionBlur, sample_offset};
use pm_render::{MapResolver, OutputKind, RenderRequest, Renderer};
use serde_json::{Value, json};
use support::doc::*;
use support::ticks;

const W: u32 = 640;
const H: u32 = 360;
const DUR: f64 = 2.0;
/// A precomp layer: whether it has motion blur, and whether it moves.
#[derive(Clone, Copy)]
struct Blur(bool, bool);
const STILL: Blur = Blur(true, false);
const MOVING: Blur = Blur(true, true);
const SHARP: Blur = Blur(false, false);

fn precomp(id: &str, (x, y): (f64, f64), (w, h): (u32, u32), blur: Blur) -> Value {
    let d = json!({"comp": id, "w": w, "h": h});
    let mut l = layer(id, "precomp", d, x, y, DUR);
    l["mblur"] = json!(blur.0);
    if blur.1 {
        let path = [(0.0, json!(x)), (DUR, json!(x + 600.0))];
        set(&mut l, "position.x", keys(json!(x), &path));
    }
    l
}

fn card() -> Value {
    let d = json!({"color": "#FF6B1A", "w": 40, "h": 40});
    layer("s", "solid", d, 0.0, 0.0, DUR)
}

/// A precomp holding `cards` precomps, each its own composition.
fn wall(cards: usize, wall: Blur, card_blur: Blur) -> Value {
    let top = precomp("wall", (0.0, 0.0), (W, H), wall);
    let mut doc = project(W, H, DUR, solid_fill("#102030"), vec![top]);
    let layers = (0..cards)
        .map(|i| {
            let id = format!("card{i}");
            composition(&mut doc, &id, 40, 40, DUR, vec![card()]);
            let at = ((i % 8 * 60) as f64, (i / 8 * 60) as f64);
            precomp(&id, at, (40, 40), card_blur)
        })
        .collect();
    composition(&mut doc, "wall", W, H, DUR, layers);
    doc
}

/// Precomps one inside the next, `depth` of them, the last holding a card.
fn chain(depth: usize, blur: Blur) -> Value {
    let level = |i: usize| precomp(&format!("n{i}"), (5.0, 5.0), (W, H), blur);
    let mut doc = project(W, H, DUR, solid_fill("#102030"), vec![level(0)]);
    for i in 0..depth {
        let inner = if i + 1 == depth { card() } else { level(i + 1) };
        composition(&mut doc, &format!("n{i}"), W, H, DUR, vec![inner]);
    }
    doc
}

/// `doc` with its own number of shutter samples for exports.
fn sampled(mut doc: Value, samples: u32) -> Value {
    doc["motionBlurSamples"] = json!({ "export": samples });
    doc
}

fn export(r: &mut Renderer, name: &str, doc: &Value) -> Vec<f32> {
    export_at(r, name, doc, 0.5)
}

fn export_at(r: &mut Renderer, name: &str, doc: &Value, time: f64) -> Vec<f32> {
    let mut request = RenderRequest::at_scale(Size::new(W, H), 1.0, Precision::Float16);
    request.output_kind = OutputKind::Final;
    request.motion_blur = MotionBlur::Kind(MotionBlurKind::Export);
    let frame = r
        .render(
            &load(doc),
            "Ptest-root",
            ticks(time),
            &request,
            &MapResolver::default(),
        )
        .unwrap();
    assert!(
        frame.failures.is_empty(),
        "{name}: {} failures, first {:?}",
        frame.failures.len(),
        frame.failures[0]
    );
    let pixels = r.read_rgba(&frame).unwrap();
    r.recycle(frame);
    pixels
}

#[test]
fn nested_motion_blur_exports() {
    let mut r = Renderer::headless().unwrap();
    for (name, doc, same) in [
        (
            "a wall of 16 cards",
            wall(16, STILL, STILL),
            wall(16, SHARP, SHARP),
        ),
        (
            "a moving wall of 24 cards",
            wall(24, MOVING, STILL),
            wall(24, MOVING, SHARP),
        ),
        ("three levels", chain(3, STILL), chain(3, SHARP)),
        (
            "two levels of 64 samples",
            sampled(chain(2, STILL), 64),
            chain(2, SHARP),
        ),
    ] {
        let blurred = export(&mut r, name, &doc);
        let expected = export(&mut r, name, &same);
        assert!(
            expected.iter().any(|v| *v > 0.5),
            "{name}: an empty picture"
        );
        let differ = blurred.iter().zip(&expected).filter(|(a, b)| a != b);
        assert_eq!(differ.count(), 0, "{name}: channels unlike the reference");
    }
}

/// A blurred wall whose blurred cards move: every sample of the wall shows
/// its cards at that sample's time, each with its own blur around it.
#[test]
fn a_blurred_wall_of_moving_cards_exports() {
    let mut r = Renderer::headless().unwrap();
    let name = "a wall of 16 moving cards";
    let blurred = export(&mut r, name, &wall(16, STILL, MOVING));
    let mut mean = vec![0f32; blurred.len()];
    for s in 0..16 {
        let time = 0.5 + sample_offset(s, 16, 0.5, 30.0);
        let shown = export_at(&mut r, name, &wall(16, SHARP, MOVING), time);
        for (m, v) in mean.iter_mut().zip(shown) {
            *m += v / 16.0;
        }
    }
    let worst = blurred
        .iter()
        .zip(&mean)
        .map(|(a, b)| (a - b).abs())
        .fold(0f32, f32::max);
    assert!(worst < 1.0 / 255.0, "{worst} off the mean of its samples");
}

/// Seventy tiles that each hold seventy precomps of one dot, without motion
/// blur: 4,970 nested compositions, of which 71 differ.
#[test]
fn thousands_of_small_precomps_export() {
    let dots = |n: usize| -> Vec<Value> {
        (0..n)
            .map(|i| {
                let d = json!({"comp": "dot", "w": 40, "h": 40});
                let (x, y) = ((i % 10 * 50) as f64, (i / 10 * 45) as f64);
                layer(&format!("d{i}"), "precomp", d, x, y, DUR)
            })
            .collect()
    };
    let tile = |i: usize| {
        let d = json!({"comp": "tile", "w": W, "h": H});
        layer(&format!("t{i}"), "precomp", d, i as f64, 0.0, DUR)
    };
    let mut doc = project(
        W,
        H,
        DUR,
        solid_fill("#102030"),
        (0..70).map(tile).collect(),
    );
    composition(&mut doc, "tile", W, H, DUR, dots(70));
    composition(&mut doc, "dot", 40, 40, DUR, vec![card()]);
    let pixels = export(&mut Renderer::headless().unwrap(), "tiles of dots", &doc);
    assert!(pixels.chunks(4).filter(|p| p[0] > 0.5).count() > 40 * 40 * 70);
}
