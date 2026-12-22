//! A video over the whole frame hides what is beneath it: that is not
//! drawn, and its videos are not converted. The picture must be the one the
//! covering video draws alone, and whatever can show must still be drawn.

#[path = "support/doc.rs"]
mod doc;

use pm_protocol::color::Precision;
use pm_protocol::common::{Size, Ticks};
use pm_render::{MapResolver, RenderRequest, Renderer};
use serde_json::{Value, json};

const W: u32 = 256;
const H: u32 = 144;

fn video(id: &str, w: u32, h: u32, x: f64) -> Value {
    // Each layer its own frame of the clip, so that each is a conversion.
    let trim = match id {
        "a" => 0.0,
        "b" => 0.25,
        _ => 0.5,
    };
    let props = json!({"asset":"clip","fit":"stretch","w":w,"h":h,"trim":trim,"speed":1});
    doc::layer(id, "video", props, x, f64::from(H) / 2.0, 2.0)
}

/// `cover` over a gradient, a solid and two videos.
fn render(renderer: &mut Renderer, cover: Option<Value>, alone: bool, depth: u32) -> Vec<f32> {
    let solid = json!({ "color": "#3050A0", "w": 140, "h": 90 });
    // Top to bottom.
    let mut layers = Vec::from_iter(cover);
    if !alone {
        layers.extend([
            video("a", 200, 100, 90.0),
            doc::layer("s", "solid", solid, 90.0, 60.0, 2.0),
            video("b", W, H, 150.0),
        ]);
    }
    let fill = json!({"type":"linear","angle":30,"stops":[
        {"id":"a","color":"#182132","position":0},{"id":"b","color":"#C06A40","position":100}]});
    let mut p = doc::project(W, H, 2.0, fill, layers);
    p["colorDepth"] = json!(depth);
    doc::asset(&mut p, "clip", "video", "mp4", W, H, 2.0);
    let mut assets = MapResolver::default();
    let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/video/h264-709-limited.mp4");
    assets.paths.insert("clip".into(), clip);
    let request = RenderRequest::at_scale(Size::new(W, H), 1.0, Precision::Float16);
    let tick = Ticks::new(pm_time::TICKS_PER_SECOND * 5 / 8).unwrap();
    let frame = renderer
        .render(&doc::load(&p), "Ptest-root", tick, &request, &assets)
        .unwrap();
    assert!(frame.failures.is_empty(), "{:?}", frame.failures);
    renderer.read_rgba(&frame).unwrap()
}

#[test]
fn a_covering_video_draws_the_picture_it_draws_alone() {
    let mut renderer = Renderer::headless().unwrap();
    let whole = || video("v", W, H, f64::from(W) / 2.0);
    // Larger than the frame, its edges between pixels.
    let larger = || video("v", W + 31, H + 13, f64::from(W) / 2.0 + 0.3);
    for depth in [16, 32] {
        for cover in [whole(), larger()] {
            let alone = render(&mut renderer, Some(cover.clone()), true, depth);
            let over = render(&mut renderer, Some(cover), false, depth);
            assert!(alone == over, "{depth} bits");
        }
    }
}

#[test]
fn a_video_that_lets_anything_show_hides_nothing() {
    let mut renderer = Renderer::headless().unwrap();
    let centre = f64::from(W) / 2.0;
    let mut clear = video("v", W, H, centre);
    doc::set(&mut clear, "opacity", json!(99));
    let mut turned = video("v", W, H, centre);
    doc::set(&mut turned, "rotation", json!(3));
    let covers = [
        ("transparent", clear),
        ("turned", turned),
        ("half a pixel aside", video("v", W, H, centre + 0.5)),
        ("one pixel short", video("v", W - 2, H, centre)),
    ];
    for (name, cover) in covers {
        let alone = render(&mut renderer, Some(cover.clone()), true, 16);
        let over = render(&mut renderer, Some(cover), false, 16);
        assert!(alone != over, "{name}");
    }
}

#[test]
fn hidden_videos_are_not_converted() {
    let centre = f64::from(W) / 2.0;
    let mut clear = video("v", W, H, centre);
    doc::set(&mut clear, "opacity", json!(99));
    for (cover, converted) in [(video("v", W, H, centre), 1), (clear, 3)] {
        // A new renderer: nothing converted earlier is at hand.
        let mut renderer = Renderer::headless().unwrap();
        let before = pm_perf::snapshot();
        render(&mut renderer, Some(cover), false, 16);
        let misses = pm_perf::snapshot()
            .since(&before)
            .get(pm_perf::Counter::MediaCacheMisses);
        assert_eq!(misses, converted);
    }
}
