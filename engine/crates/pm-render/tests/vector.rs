//! Vector layers (plan section 10; docs/engine/vector.md): shapes and
//! solids at output resolution with analytic edges whatever their `compat`
//! level, the solid `radius`, and the vector cache's memory accounting.
//!
//! References are computed here, not captured: each pixel's exact coverage
//! of the transformed geometry, estimated with 16 × 16 samples.

mod support;

use pm_protocol::color::Precision;
use pm_protocol::common::Size;
use pm_render::{MapResolver, RenderRequest, Renderer, unsupported_with_media};
use serde_json::{Value, json};
use support::doc::*;
use support::ticks;

const W: u32 = 256;
const H: u32 = 256;

/// A layer at the composition's center, rotated by `rotation` degrees and
/// scaled by `scale` percent.
fn placed(id: &str, ty: &str, d: Value, compat: u32, rotation: f64, scale: f64) -> Value {
    let mut l = layer(id, ty, d, 128.0, 128.0, 2.0);
    set(&mut l, "rotation", json!(rotation));
    set(&mut l, "scale.x", json!(scale));
    set(&mut l, "scale.y", json!(scale));
    if compat > 1 {
        l["compat"] = json!(compat);
    }
    l
}

fn render_alpha(renderer: &mut Renderer, layers: Vec<Value>) -> Vec<f32> {
    render_rgba(
        renderer,
        project(W, H, 2.0, no_fill(), layers),
        &MapResolver::default(),
    )
    .chunks(4)
    .map(|p| p[3])
    .collect()
}

fn render_rgba(renderer: &mut Renderer, doc: Value, resolver: &MapResolver) -> Vec<f32> {
    let doc = load(&doc);
    let request = RenderRequest::at_scale(Size::new(W, H), 1.0, Precision::Float32);
    let frame = renderer
        .render(&doc, "Ptest-root", ticks(0.0), &request, resolver)
        .expect("render");
    assert!(frame.failures.is_empty(), "{:?}", frame.failures);
    renderer.read_rgba(&frame).unwrap()
}

/// Exact coverage of each pixel by `inside` (composition pixels), with
/// 16 × 16 samples per pixel.
fn coverage(inside: impl Fn(f64, f64) -> bool) -> Vec<f32> {
    let mut out = vec![0.0f32; (W * H) as usize];
    for y in 0..H {
        for x in 0..W {
            let mut n = 0u32;
            for sy in 0..16 {
                for sx in 0..16 {
                    let px = f64::from(x) + (f64::from(sx) + 0.5) / 16.0;
                    let py = f64::from(y) + (f64::from(sy) + 0.5) / 16.0;
                    n += u32::from(inside(px, py));
                }
            }
            out[(y * W + x) as usize] = n as f32 / 256.0;
        }
    }
    out
}

/// Composition point to layer units for a layer at the center rotated by
/// `rotation` degrees and scaled by `scale` percent.
fn to_layer(px: f64, py: f64, rotation: f64, scale: f64) -> (f64, f64) {
    let (s, c) = (-rotation.to_radians()).sin_cos();
    let (dx, dy) = (px - 128.0, py - 128.0);
    let k = 100.0 / scale;
    ((dx * c - dy * s) * k, (dx * s + dy * c) * k)
}

fn point_in_polygon(poly: &[(f64, f64)], x: f64, y: f64) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Error statistics over the reference's edge pixels (partial coverage),
/// and the largest error anywhere.
struct EdgeError {
    edge_pixels: usize,
    rms: f64,
    psnr_db: f64,
    max_any: f32,
}

fn edge_error(ours: &[f32], reference: &[f32]) -> EdgeError {
    let (mut sum, mut n, mut max_any) = (0.0f64, 0usize, 0.0f32);
    for (a, b) in ours.iter().zip(reference) {
        let e = (a - b).abs();
        max_any = max_any.max(e);
        if *b > 0.0 && *b < 1.0 {
            sum += f64::from(e) * f64::from(e);
            n += 1;
        }
    }
    let rms = (sum / n.max(1) as f64).sqrt();
    EdgeError {
        edge_pixels: n,
        rms,
        psnr_db: -20.0 * rms.log10(),
        max_any,
    }
}

fn star_polygon(w: f64, h: f64, points: u32) -> Vec<(f64, f64)> {
    let outer = w.min(h) / 2.0;
    let inner = outer * 0.46;
    let n = points * 2;
    (0..n)
        .map(|i| {
            let a = -core::f64::consts::FRAC_PI_2
                + f64::from(i) * core::f64::consts::TAU / f64::from(n);
            let r = if i % 2 == 1 { inner } else { outer };
            (a.cos() * r, a.sin() * r)
        })
        .collect()
}

#[test]
fn transformed_shape_edges_are_analytic_for_both_compatibility_levels() {
    let mut renderer = Renderer::headless().unwrap();
    let (rotation, scale) = (17.0, 130.0);
    let ellipse = json!({ "shape": "ellipse", "w": 150, "h": 96, "color": "#FFFFFF", "stroke": 0 });
    let star = json!({ "shape": "star", "w": 150, "h": 150, "points": 7, "color": "#FFFFFF", "stroke": 0 });
    let star_poly = star_polygon(150.0, 150.0, 7);
    // A line is a round-capped stroke: a capsule of radius 4.5 around
    // (-80, 0)..(80, 0) in layer units.
    let line = json!({ "shape": "line", "w": 160, "h": 20, "color": "#FFFFFF", "stroke": 9 });
    type Inside = Box<dyn Fn(f64, f64) -> bool>;
    let cases: Vec<(&str, Value, Inside)> = vec![
        (
            "ellipse",
            ellipse,
            Box::new(move |x, y| {
                let (u, v) = to_layer(x, y, rotation, scale);
                (u / 75.0).powi(2) + (v / 48.0).powi(2) <= 1.0
            }),
        ),
        (
            "line",
            line,
            Box::new(move |x, y| {
                let (u, v) = to_layer(x, y, rotation, scale);
                let cu = u.clamp(-80.0, 80.0);
                (u - cu).powi(2) + v.powi(2) <= 4.5 * 4.5
            }),
        ),
        (
            "star",
            star,
            Box::new(move |x, y| {
                let (u, v) = to_layer(x, y, rotation, scale);
                point_in_polygon(&star_poly, u, v)
            }),
        ),
    ];
    for (name, d, inside) in cases {
        let reference = coverage(inside);
        let level2 = render_alpha(
            &mut renderer,
            vec![placed(name, "shape", d.clone(), 2, rotation, scale)],
        );
        let level1 = render_alpha(
            &mut renderer,
            vec![placed(name, "shape", d, 1, rotation, scale)],
        );
        assert_eq!(
            level1, level2,
            "{name}: transformed legacy shapes must retain analytic edges"
        );
        let e = edge_error(&level2, &reference);
        eprintln!(
            "{name}: {} edge pixels: rms {:.5} ({:.1} dB), max {:.4}",
            e.edge_pixels, e.rms, e.psnr_db, e.max_any
        );
        assert!(e.edge_pixels > 300, "{name}: the shape has edges");
        assert!(
            e.psnr_db >= 40.0,
            "{name}: edges are analytic ({:.1} dB)",
            e.psnr_db
        );
        assert!(e.max_any <= 0.03, "{name}: largest error {}", e.max_any);
    }
}

/// SOLID-RADIUS-1: the inspector edits and animates a solid's corner
/// radius, so every solid rounds its corners as authored.
#[test]
fn solid_radius_is_honored() {
    let mut renderer = Renderer::headless().unwrap();
    let d = json!({ "color": "#FFFFFF", "w": 120, "h": 80, "radius": 30 });
    let mut l = layer("solid", "solid", d.clone(), 60.0, 70.0, 2.0);
    let level1 = render_alpha(&mut renderer, vec![l.clone()]);
    l["compat"] = json!(2);
    assert_eq!(
        level1,
        render_alpha(&mut renderer, vec![l]),
        "`compat` does not change solids"
    );
    // The box, from its straight edges (the anchor is its top-left corner).
    let (x0, y0, x1, y1) = opaque_bounds(&level1);
    assert_eq!((x1 - x0, y1 - y0), (120, 80), "the full box");
    let at = |x: u32, y: u32| level1[(y * W + x) as usize];
    assert_eq!(at(x0, y0), 0.0, "the corner is rounded");
    assert_eq!(at(x0 + 60, y0), 1.0, "the straight edges are kept");
    let (fx0, fy0) = (f64::from(x0), f64::from(y0));
    let reference = coverage(|x, y| {
        let (u, v) = (x - fx0, y - fy0);
        if !(0.0..=120.0).contains(&u) || !(0.0..=80.0).contains(&v) {
            return false;
        }
        let cx = u.clamp(30.0, 90.0);
        let cy = v.clamp(30.0, 50.0);
        (u - cx).powi(2) + (v - cy).powi(2) <= 900.0
    });
    let e = edge_error(&level1, &reference);
    eprintln!(
        "solid radius 30: {} edge pixels, rms {:.5} ({:.1} dB), max {:.4}",
        e.edge_pixels, e.rms, e.psnr_db, e.max_any
    );
    assert!(e.psnr_db >= 40.0 && e.max_any <= 0.03);
}

/// The opaque bounds of an alpha frame: `(x0, y0, x1, y1)`.
fn opaque_bounds(a: &[f32]) -> (u32, u32, u32, u32) {
    let opaque: Vec<(u32, u32)> = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .filter(|(x, y)| a[(y * W + x) as usize] > 0.5)
        .collect();
    (
        opaque.iter().map(|p| p.0).min().unwrap(),
        opaque.iter().map(|p| p.1).min().unwrap(),
        opaque.iter().map(|p| p.0).max().unwrap() + 1,
        opaque.iter().map(|p| p.1).max().unwrap() + 1,
    )
}

#[test]
fn solids_without_radius_have_analytic_edges() {
    let mut renderer = Renderer::headless().unwrap();
    // Radius 0, a missing radius, and a negative one are plain rectangles.
    for d in [
        json!({ "color": "#FFFFFF", "w": 120, "h": 80, "radius": 0 }),
        json!({ "color": "#FFFFFF", "w": 120, "h": 80 }),
        json!({ "color": "#FFFFFF", "w": 120, "h": 80, "radius": -5 }),
    ] {
        // Where the box sits relative to the layer origin, unrotated.
        let upright = render_alpha(
            &mut renderer,
            vec![placed("solid", "solid", d.clone(), 2, 0.0, 100.0)],
        );
        let (x0, y0, x1, y1) = opaque_bounds(&upright);
        assert_eq!((x1 - x0, y1 - y0), (120, 80), "{d}: the full box");
        let (bx, by) = (f64::from(x0) - 128.0, f64::from(y0) - 128.0);
        let (rotation, scale) = (23.0, 115.0);
        let ours = render_alpha(
            &mut renderer,
            vec![placed("solid", "solid", d.clone(), 2, rotation, scale)],
        );
        assert_eq!(
            ours,
            render_alpha(
                &mut renderer,
                vec![placed("solid", "solid", d.clone(), 1, rotation, scale)]
            ),
            "{d}: `compat` does not change solids"
        );
        let reference = coverage(|x, y| {
            let (u, v) = to_layer(x, y, rotation, scale);
            (bx..=bx + 120.0).contains(&u) && (by..=by + 80.0).contains(&v)
        });
        let e = edge_error(&ours, &reference);
        let partial = ours.iter().filter(|a| **a > 0.02 && **a < 0.98).count();
        eprintln!(
            "solid {d}: rotated {rotation} at {scale}%: {} edge pixels ({partial} partial), rms {:.5} ({:.1} dB), max {:.4}",
            e.edge_pixels, e.rms, e.psnr_db, e.max_any
        );
        assert!(
            partial * 2 >= e.edge_pixels,
            "{d}: edges are antialiased, not hard ({partial} of {})",
            e.edge_pixels
        );
        assert!(
            e.psnr_db >= 40.0 && e.max_any <= 0.03,
            "{d}: {:.1} dB, max {:.4}",
            e.psnr_db,
            e.max_any
        );
    }
}

#[test]
fn vector_cache_stays_bounded_while_content_animates() {
    let mut renderer = Renderer::headless().unwrap();
    let frame = |rotation: f64| {
        vec![placed(
            "s",
            "shape",
            json!({ "shape": "star", "w": 200, "h": 200, "points": 5, "color": "#FFFFFF" }),
            2,
            rotation,
            100.0,
        )]
    };
    // One frame's working set.
    render_alpha(&mut renderer, frame(0.0));
    let one = renderer.vector_cache_bytes();
    assert!(one > 0);
    let budget = one * 3;
    renderer.set_vector_cache_budget(budget, 4096);
    // A rotating level 2 shape misses on every frame. Without trim (one
    // work item, or playback), the cache must stay within its budget plus
    // the frame being drawn.
    let mut peak = 0;
    for i in 1..=40 {
        render_alpha(&mut renderer, frame(f64::from(i) * 3.0));
        peak = peak.max(renderer.vector_cache_bytes());
    }
    eprintln!(
        "rotating level 2 shape: {one} bytes per frame, budget {budget}, peak {peak} after 40 frames, {} entries",
        renderer.vector_cache_len()
    );
    assert!(
        peak <= budget + one,
        "peak {peak} exceeds budget {budget} + one frame {one}"
    );
    // `one` includes shared scratch as well as a texture; after pooling,
    // this byte budget can retain more than three smaller output textures.
    renderer.set_vector_cache_budget(u64::MAX, 2);
    assert!(renderer.vector_cache_len() <= 2);
    for i in 0..10 {
        render_alpha(&mut renderer, frame(200.0 + f64::from(i)));
        assert!(renderer.vector_cache_len() <= 2);
    }
    // A frame needing more than the budget keeps its working set and draws
    // every layer; the next frame evicts it.
    renderer.set_vector_cache_budget(1, 4096);
    let many: Vec<Value> = (0..6)
        .map(|i| {
            let mut l = placed(
                &format!("s{i}"),
                "shape",
                json!({ "shape": "ellipse", "w": 30, "h": 30, "color": "#FFFFFF" }),
                2,
                0.0,
                100.0,
            );
            set(&mut l, "position.x", json!(30.0 + 38.0 * f64::from(i)));
            l
        })
        .collect();
    let drawn = render_alpha(&mut renderer, many);
    for i in 0..6u32 {
        let x = 30 + 38 * i;
        assert_eq!(drawn[(128 * W + x) as usize], 1.0, "layer {i} is drawn");
    }
    render_alpha(&mut renderer, frame(300.0));
    assert!(
        renderer.vector_cache_len() <= 1,
        "{} entries",
        renderer.vector_cache_len()
    );
}

#[test]
fn trim_splits_its_budget_with_the_target_pool() {
    let mut renderer = Renderer::headless().unwrap();
    let layers = vec![placed(
        "b",
        "shape",
        json!({ "shape": "polygon", "w": 200, "h": 200, "points": 6, "color": "#FFFFFF" }),
        2,
        10.0,
        100.0,
    )];
    render_alpha(&mut renderer, layers);
    let vector = renderer.vector_cache_bytes();
    let pool = renderer.pooled_bytes();
    assert!(vector > 0 && pool > 0);
    let budget = (vector + pool) / 2;
    renderer.trim(budget);
    assert!(
        renderer.vector_cache_bytes() + renderer.pooled_bytes() <= budget,
        "vector {} + pool {} > {budget}",
        renderer.vector_cache_bytes(),
        renderer.pooled_bytes()
    );
}

#[test]
fn vector_textures_are_accounted_and_trimmed() {
    let mut renderer = Renderer::headless().unwrap();
    assert_eq!(renderer.vector_cache_bytes(), 0);
    let layers = vec![
        placed(
            "a",
            "shape",
            json!({ "shape": "ellipse", "w": 100, "h": 60, "color": "#FFFFFF" }),
            1,
            0.0,
            100.0,
        ),
        placed(
            "b",
            "shape",
            json!({ "shape": "polygon", "w": 100, "h": 100, "points": 6, "color": "#FFFFFF" }),
            2,
            10.0,
            100.0,
        ),
    ];
    let first = render_alpha(&mut renderer, layers.clone());
    let bytes = renderer.vector_cache_bytes();
    eprintln!("vector cache after one frame: {bytes} bytes");
    // A level 1 raster (RGBA8) and a level 2 coverage atlas plus its float
    // paint target hold at least the shapes' pixels.
    assert!(bytes >= 100 * 60 * 4 + 100 * 100 * 4, "{bytes} bytes");
    // The same frame again reuses the cached textures.
    let again = render_alpha(&mut renderer, layers.clone());
    assert_eq!(renderer.vector_cache_bytes(), bytes);
    assert_eq!(first, again);
    // Lease pressure frees them; the next frame rebuilds identical pixels.
    renderer.trim(0);
    assert_eq!(renderer.vector_cache_bytes(), 0);
    let rebuilt = render_alpha(&mut renderer, layers);
    assert_eq!(first, rebuilt);
}

/// A test's SVG file, removed with its directory when dropped.
struct TempSvg(std::path::PathBuf);

impl Drop for TempSvg {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An SVG image layer (`d.asset` → `path`), `compat` level `compat`.
fn svg_project(
    svg: &str,
    name: &str,
    w: u32,
    h: u32,
    d: Value,
    compat: u32,
    rotation: f64,
) -> (Value, MapResolver, TempSvg) {
    let dir = std::env::temp_dir().join(format!("pm-render-vector-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, svg).unwrap();
    let mut doc = project(
        W,
        H,
        2.0,
        no_fill(),
        vec![placed("svg", "image", d, compat, rotation, 100.0)],
    );
    asset(&mut doc, "art", "image", "svg", w, h, 0.0);
    let mut resolver = MapResolver::default();
    resolver.paths.insert("art".into(), path);
    (doc, resolver, TempSvg(dir))
}

const SOLID_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 50"><rect x="10" y="10" width="80" height="30" fill="#FFFFFF"/><circle cx="50" cy="25" r="8" fill="#000000"/></svg>"##;

/// Every SVG image (`compat` level 1 and 2 alike) is drawn at output
/// resolution with analytic edges: a rotated rect against its exact
/// coverage.
#[test]
fn svg_images_are_drawn_at_output_resolution() {
    let mut renderer = Renderer::headless().unwrap();
    let d = json!({ "asset": "art", "fit": "stretch", "w": 200, "h": 100 });
    let mut frames = Vec::new();
    for compat in [1, 2] {
        let (doc, resolver, _svg) = svg_project(
            SOLID_SVG,
            &format!("solid{compat}.svg"),
            100,
            50,
            d.clone(),
            compat,
            23.0,
        );
        assert_eq!(
            unsupported_with_media(&load(&doc), "Ptest-root", &resolver),
            vec![]
        );
        frames.push(render_rgba(&mut renderer, doc, &resolver));
    }
    assert!(frames[0] == frames[1], "the levels draw the same pixels");
    let rgba = &frames[0];
    let alpha: Vec<f32> = rgba.chunks(4).map(|p| p[3]).collect();
    // The 200 × 100 box centered at (128, 128) rotated 23°: user units ×2.
    let reference = coverage(|x, y| {
        let (u, v) = to_layer(x, y, 23.0, 100.0);
        let (sx, sy) = ((u + 100.0) / 2.0, (v + 50.0) / 2.0);
        (10.0..=90.0).contains(&sx) && (10.0..=40.0).contains(&sy)
    });
    let e = edge_error(&alpha, &reference);
    eprintln!(
        "SVG rect: {} edge pixels, rms {:.5} ({:.1} dB), max {:.4}",
        e.edge_pixels, e.rms, e.psnr_db, e.max_any
    );
    assert!(e.psnr_db >= 45.0 && e.max_any <= 0.02);
    // The circle is black and opaque over the white rect.
    let center = (128 * W + 128) as usize * 4;
    assert!(
        rgba[center] < 1e-3 && (rgba[center + 3] - 1.0).abs() < 1e-3,
        "{:?}",
        &rgba[center..center + 4]
    );
}

/// An SVG layer drawn by the declared resvg fallback is counted in pm-perf
/// (once, when drawn), named on the frame with its reason (every frame,
/// cached or not), and given a layer diagnostic; a float-drawn SVG layer
/// gets an empty one, which clears an earlier warning.
#[test]
fn svg_fallbacks_are_counted_and_named_per_layer() {
    let mut renderer = Renderer::headless().unwrap();
    let d = json!({ "asset": "art", "fit": "stretch", "w": 200, "h": 100 });
    let turbulence = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 50"><filter id="t"><feTurbulence baseFrequency="0.05"/></filter><rect width="100" height="50" filter="url(#t)"/></svg>"##;
    let request = RenderRequest::at_scale(Size::new(W, H), 1.0, Precision::Float32);
    let (mut doc, resolver, _svg) =
        svg_project(turbulence, "turbulence.svg", 100, 50, d.clone(), 1, 0.0);
    composition(&mut doc, "Cother", W, H, 2.0, Vec::new());
    let doc = load(&doc);
    let warned = |frame: &pm_render::Frame| {
        frame
            .scene3d_meta
            .iter()
            .any(|m| m.layers.iter().any(|l| l.as_str() == "svg"))
    };
    for drawn in [true, false] {
        if !drawn {
            // A view of another composition on the same renderer neither
            // clears nor repeats this one's warning.
            let other = renderer
                .render(&doc, "Cother", ticks(0.0), &request, &resolver)
                .unwrap();
            assert!(other.svg_fallbacks.is_empty() && !warned(&other));
        }
        let before = pm_perf::snapshot();
        let frame = renderer
            .render(&doc, "Ptest-root", ticks(0.0), &request, &resolver)
            .unwrap();
        let counts = pm_perf::snapshot().since(&before);
        assert_eq!(
            counts.get(pm_perf::Counter::SvgFallbackFeature),
            u64::from(drawn),
            "counted when drawn, not on a cache hit"
        );
        assert_eq!(frame.svg_fallbacks.len(), 1, "{:?}", frame.svg_fallbacks);
        let f = &frame.svg_fallbacks[0];
        assert_eq!(
            (f.composition.as_str(), f.layer.as_str()),
            ("Ptest-root", "svg")
        );
        assert!(f.reason.contains("feTurbulence"), "{}", f.reason);
        let meta = frame
            .scene3d_meta
            .iter()
            .find(|m| m.layers.iter().any(|l| l.as_str() == "svg"))
            .expect("a layer diagnostic");
        assert!(
            meta.warnings.iter().any(|w| w.contains("feTurbulence")),
            "{:?}",
            meta.warnings
        );
    }
    let (doc, resolver, _svg) = svg_project(SOLID_SVG, "native.svg", 100, 50, d, 1, 0.0);
    let frame = renderer
        .render(&load(&doc), "Ptest-root", ticks(0.0), &request, &resolver)
        .unwrap();
    assert!(frame.svg_fallbacks.is_empty());
    let meta = frame
        .scene3d_meta
        .iter()
        .find(|m| m.layers.iter().any(|l| l.as_str() == "svg"))
        .expect("a layer diagnostic");
    assert!(meta.warnings.is_empty());
}

#[test]
fn svg_gradients_crops_and_text() {
    let mut renderer = Renderer::headless().unwrap();
    // `cover` crops the 2:1 SVG to the square box.
    let gradient = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 50"><defs><linearGradient id="g"><stop offset="0" stop-color="#FFFFFF"/><stop offset="1" stop-color="#FFFFFF" stop-opacity="0.5"/></linearGradient></defs><rect width="100" height="50" fill="url(#g)"/></svg>"##;
    let d = json!({ "asset": "art", "fit": "cover", "w": 100, "h": 100 });
    let (doc, resolver, _svg) = svg_project(gradient, "gradient.svg", 100, 50, d, 1, 0.0);
    assert_eq!(
        unsupported_with_media(&load(&doc), "Ptest-root", &resolver),
        vec![]
    );
    let rgba = render_rgba(&mut renderer, doc, &resolver);
    let a = |x: u32, y: u32| rgba[((y * W + x) * 4 + 3) as usize];
    // Covered exactly over the 100 × 100 box at (78..178, 78..178).
    assert_eq!(a(77, 128), 0.0);
    assert_eq!(a(178, 128), 0.0);
    assert!(a(78, 128) > 0.5 && a(177, 128) > 0.5);
    assert_eq!(a(128, 77), 0.0);
    assert!(a(128, 78) > 0.5);
    // The gradient's middle half shows: alpha 0.875 at the left edge,
    // 0.625 at the right.
    assert!((a(79, 128) - 0.87).abs() < 0.01, "{}", a(79, 128));
    assert!((a(176, 128) - 0.63).abs() < 0.01, "{}", a(176, 128));
    // SVG text is drawn natively (usvg's layout with the system fonts).
    let text = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 50"><text x="5" y="30" font-family="Helvetica" font-size="16" fill="#FFFFFF">Powermove</text></svg>"##;
    let (doc, resolver, _svg) = svg_project(
        text,
        "text.svg",
        100,
        50,
        json!({ "asset": "art", "w": 100, "h": 50 }),
        1,
        0.0,
    );
    assert_eq!(
        unsupported_with_media(&load(&doc), "Ptest-root", &resolver),
        vec![]
    );
    let rgba = render_rgba(&mut renderer, doc, &resolver);
    let ink = rgba.chunks(4).filter(|p| p[3] > 0.5).count();
    assert!(ink > 100, "the text's ink: {ink} pixels");
}

/// SVG bytes in another encoding Chromium honors (an XML declaration's
/// ISO-8859-1, UTF-16 with a byte order mark) are valid SVG images,
/// decoded as Chromium decodes them: the same pixels as the UTF-8 file.
#[test]
fn svg_images_in_declared_encodings_are_not_failures() {
    let mut renderer = Renderer::headless().unwrap();
    let utf8 = r##"<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 50"><title>Café</title><rect x="10" y="10" width="80" height="30" fill="#FFFFFF"/></svg>"##;
    let latin1: Vec<u8> = utf8
        .replace("UTF-8", "ISO-8859-1")
        .chars()
        .map(|c| c as u32 as u8)
        .collect();
    assert!(std::str::from_utf8(&latin1).is_err());
    let utf16 = {
        let text = utf8.replace("UTF-8", "UTF-16");
        let mut b = vec![0xFF, 0xFE];
        b.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        b
    };
    let d = json!({ "asset": "art", "fit": "stretch", "w": 200, "h": 100 });
    let (doc, resolver, _svg) = svg_project(utf8, "declared-utf8.svg", 100, 50, d.clone(), 1, 0.0);
    let reference = render_rgba(&mut renderer, doc, &resolver);
    assert!(reference.iter().any(|&v| v > 0.0));
    for (name, bytes) in [("latin1.svg", &latin1), ("utf16.svg", &utf16)] {
        let (doc, resolver, _svg) = svg_project(utf8, name, 100, 50, d.clone(), 1, 0.0);
        std::fs::write(resolver.paths["art"].clone(), bytes).unwrap();
        assert_eq!(
            unsupported_with_media(&load(&doc), "Ptest-root", &resolver),
            vec![],
            "{name}"
        );
        assert!(
            render_rgba(&mut renderer, doc, &resolver) == reference,
            "{name}"
        );
    }
}

/// SVGs that roxmltree rejects but Chromium's libxml2 paints (an external
/// DTD subset with undeclared entities, a declared external entity, a
/// parameter entity, nesting at Blink's 5,000-element limit) draw their
/// content, as Chromium draws them. Documents Chromium shows as a broken
/// `<img>` (an undeclared entity without a DTD, nesting past the limit)
/// draw nothing, as today.
#[test]
fn svgs_draw_where_libxml2_paints_them() {
    let mut renderer = Renderer::headless().unwrap();
    let r = r#"<rect width="8" height="8" fill="red"/>"#;
    let ns = r#"xmlns="http://www.w3.org/2000/svg" width="8" height="8""#;
    let nest = |levels: usize| {
        format!(
            "<svg {ns}>{}{r}{}</svg>",
            "<g>".repeat(levels - 1),
            "</g>".repeat(levels - 1)
        )
    };
    let painted = [
        format!(
            r#"<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd"><svg {ns}>{r}<text>&nbsp;&copy;</text></svg>"#
        ),
        format!(r#"<!DOCTYPE svg SYSTEM "svg.dtd"><svg {ns}>{r}<text>&foo;</text></svg>"#),
        format!(r#"<!DOCTYPE svg [<!ENTITY e SYSTEM "e.xml">]><svg {ns}>{r}&e;</svg>"#),
        format!(
            r#"<!DOCTYPE svg [<!ENTITY % a "<!ENTITY b 'x'>"> %a;]><svg {ns}>{r}<text>&b;</text></svg>"#
        ),
        nest(4999),
    ];
    let broken = [
        format!("<svg {ns}>{r}<text>&nbsp;</text></svg>"),
        format!(
            r#"<?xml version="1.0" standalone="yes"?><!DOCTYPE svg SYSTEM "svg.dtd"><svg {ns}>{r}<text>&foo;</text></svg>"#
        ),
        nest(5000),
    ];
    let d = json!({ "asset": "art", "fit": "stretch", "w": 64, "h": 64 });
    let request = RenderRequest::at_scale(Size::new(W, H), 1.0, Precision::Float32);
    for (i, svg) in painted.iter().chain(&broken).enumerate() {
        let name = format!("libxml2-{i}.svg");
        let (doc, resolver, _svg) = svg_project(svg, &name, 8, 8, d.clone(), 1, 0.0);
        let doc = load(&doc);
        assert_eq!(
            unsupported_with_media(&doc, "Ptest-root", &resolver),
            vec![],
            "{name}"
        );
        let frame = renderer
            .render(&doc, "Ptest-root", ticks(0.0), &request, &resolver)
            .unwrap();
        assert!(frame.failures.is_empty(), "{name}: {:?}", frame.failures);
        let rgba = renderer.read_rgba(&frame).unwrap();
        // The layer's center: the red rect, or nothing.
        let center = &rgba[((128 * W + 128) * 4) as usize..][..4];
        if i < painted.len() {
            assert_eq!(center, &[1.0, 0.0, 0.0, 1.0], "{name}");
        } else {
            assert!(rgba.iter().all(|&v| v == 0.0), "{name}");
        }
    }
}

/// A legacy shape at rest is device-space analytic coverage, as a native one
/// is: a local Canvas raster resampled through the layer transform lost up
/// to 18% of its area against the references (PM-510).
#[test]
fn a_legacy_shape_at_rest_is_device_coverage() {
    use pm_render::plan::{Content, Source};
    let mut renderer = Renderer::headless().unwrap();
    let mut keys = vec![];
    for x in [128.0, 128.125] {
        let shape = layer(
            "shape",
            "shape",
            json!({"shape":"ellipse","w":83.5,"h":61.25,"color":"#FFFFFF","stroke":0}),
            x,
            128.0,
            1.0,
        );
        let doc = load(&project(W, H, 1.0, no_fill(), vec![shape]));
        let request = RenderRequest::sized(Size::new(W, H), Precision::Float32);
        let (plan, failures) = renderer
            .plan(
                &doc,
                "Ptest-root",
                ticks(0.0),
                &request,
                &MapResolver::default(),
            )
            .unwrap();
        assert!(failures.is_empty());
        let draw = plan.draws.iter().find(|d| d.layer == "shape").unwrap();
        let Content::Texture {
            source: Source::Vector(source),
            ..
        } = &draw.content
        else {
            panic!("a shape draws vector coverage")
        };
        keys.push(source.key());
    }
    // Covered where it lands on the output grid: an eighth of a pixel's
    // move is a new coverage, never the old texture slid along.
    assert_ne!(
        keys[0], keys[1],
        "the shape was sampled from a local texture"
    );
}

/// Legacy 3D shapes use the same projected geometry as native shapes,
/// including thin strokes and true perspective; text has its own policy.
#[test]
fn legacy_3d_shape_edges_keep_projected_coverage() {
    let mut renderer = Renderer::headless().unwrap();
    for tilt in [0.0, 30.0, 60.0] {
        let mut l = placed(
            "shape",
            "shape",
            json!({ "shape": "ellipse", "w": 17.0, "h": 11.0,
                "color": "#00000000", "stroke": 0.6, "strokeColor": "#FFFFFF" }),
            1,
            7.0,
            400.0,
        );
        l["threeD"] = json!(true);
        set(&mut l, "rotation.y", json!(tilt));
        set(&mut l, "position.x", json!(128.375));
        set(&mut l, "position.y", json!(128.375));
        let legacy = render_rgba(
            &mut renderer,
            project(W, H, 2.0, no_fill(), vec![l.clone()]),
            &MapResolver::default(),
        );
        l["compat"] = json!(2);
        let native = render_rgba(
            &mut renderer,
            project(W, H, 2.0, no_fill(), vec![l]),
            &MapResolver::default(),
        );
        assert!(legacy.chunks_exact(4).any(|p| p[3] > 0.1));
        let max = legacy
            .iter()
            .zip(&native)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max < 1e-5,
            "tilt {tilt}: legacy vector lost projected coverage: {max}"
        );
    }
}

/// Turning a legacy 2D group into a flat 3D plane keeps its child canvas
/// phases. Explicit 3D vector layers have the separate sharp path above.
#[test]
fn a_legacy_2d_shape_in_a_3d_group_keeps_its_canvas() {
    let mut renderer = Renderer::headless().unwrap();
    let mut shape = placed(
        "shape",
        "shape",
        json!({"shape":"ellipse", "w":83.5, "h":61.25, "color":"#FFFFFF", "stroke":0}),
        1,
        0.0,
        100.0,
    );
    set(&mut shape, "position.x", json!(128.125));
    set(&mut shape, "position.y", json!(128.375));
    shape["group"] = json!("plane");
    let mut group = layer("plane", "group", json!({}), 0.0, 0.0, 2.0);
    let flat = render_rgba(
        &mut renderer,
        project(W, H, 2.0, no_fill(), vec![group.clone(), shape.clone()]),
        &MapResolver::default(),
    );
    group["threeD"] = json!(true);
    let plane = render_rgba(
        &mut renderer,
        project(W, H, 2.0, no_fill(), vec![group, shape]),
        &MapResolver::default(),
    );
    assert!(plane.chunks_exact(4).any(|p| p[3] > 0.1));
    let max = flat
        .iter()
        .zip(&plane)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        max < 1.0 / 255.0,
        "3D group changed the legacy child canvas: {max}"
    );
}

/// At rest the transparent Canvas filter border keeps a one-pixel rule
/// visible in both adjacent rows. A 2/3 scale instead uses exact device area.
#[test]
fn subpixel_rules_keep_canvas_filter_support_at_rest_and_device_area_when_scaled() {
    let mut renderer = Renderer::headless().unwrap();
    for (scale, expected) in [(100.0, 0.5), (200.0 / 3.0, 1.0 / 3.0)] {
        let l = placed(
            "rule",
            "shape",
            json!({"shape":"rect", "w":100, "h":1, "radius":0,
                "color":"#FFFFFF", "stroke":0}),
            1,
            0.0,
            scale,
        );
        let alpha = render_alpha(&mut renderer, vec![l]);
        // At rest a local ink texel is sampled half into each output row.
        // At 2/3 scale, the device path covers one third of each row;
        // the old Canvas-resampled .3125 expectation does not apply.
        for y in [127, 128] {
            let a = alpha[(y * W + 128) as usize];
            assert!(
                (a - expected).abs() < 0.004,
                "scale {scale}, rule row {y}: {a} instead of {expected}"
            );
        }
        assert_eq!(alpha[(126 * W + 128) as usize], 0.0);
        assert_eq!(alpha[(129 * W + 128) as usize], 0.0);
    }
}

#[test]
fn editable_path_paints_linear_dashed_stroke_and_radial_even_odd_fill() {
    let mut renderer = Renderer::headless().unwrap();
    let geometry = json!({"contours":[
        {"closed":true,"points":[{"x":-90,"y":-70},{"x":90,"y":-70},{"x":90,"y":70},{"x":-90,"y":70}]},
        {"closed":true,"points":[{"x":-12,"y":-12},{"x":12,"y":-12},{"x":12,"y":12},{"x":-12,"y":12}]}
    ]});
    let d = json!({
        "fillRule":"evenodd",
        "paths":[{
            "id":"badge","p":{"path":ch(geometry),"strokeWidth":ch(json!(6)),"fillEnabled":ch(json!(true))},
            "strokeStyle":{"cap":"butt","join":"bevel","dashArray":[12,8]},
            "fillPaint":{"kind":"radial","x1":0,"y1":0,"radius":90,"stops":[{"position":0,"color":"#ffffff"},{"position":1,"color":"#0000ff"}]},
            "strokePaint":{"kind":"linear","x1":-90,"x2":90,"stops":[{"position":0,"color":"#ff0000"},{"position":1,"color":"#00ff00"}]}
        }]
    });
    let pixels = render_rgba(
        &mut renderer,
        project(
            W,
            H,
            2.0,
            no_fill(),
            vec![placed("vector", "shape", d, 2, 0.0, 100.0)],
        ),
        &MapResolver::default(),
    );
    let px = |x: usize, y: usize| {
        let i = (y * W as usize + x) * 4;
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
    };
    assert_eq!(px(128, 128)[3], 0.0, "same-winding hole uses even-odd");
    assert!(px(148, 128)[0] > px(200, 128)[0], "radial ramp");
    let left = px(44, 57);
    let right = px(205, 57);
    assert!(left[0] > left[1] && left[3] > 0.9, "{left:?}");
    assert!(right[1] > right[0] && right[3] > 0.9, "{right:?}");
    assert_eq!(px(54, 57)[3], 0.0, "dash gap");
}
