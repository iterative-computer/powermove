//! Compositing ops (blend modes, masks) take their uniforms from the frame's
//! uniform pool: a steady frame allocates no GPU buffer per op, however many
//! ops it runs.
mod support;
use pm_protocol::color::Precision;
use pm_protocol::common::Size;
use pm_render::{MapResolver, RenderRequest, Renderer};
use serde_json::{Value, json};
use support::doc::*;
use support::ticks;

fn scene(layers: usize) -> Value {
    let mut all = vec![layer(
        "bg",
        "solid",
        json!({"w":128,"h":96,"color":"#336699"}),
        64.,
        48.,
        1.,
    )];
    for i in 0..layers {
        let mut l = layer(
            &format!("l{i}"),
            "solid",
            json!({"w":30,"h":20,"color":"#F0A040C0"}),
            20. + 9. * i as f64,
            30. + 5. * i as f64,
            1.,
        );
        l["blend"] = json!(if i % 2 == 0 { "multiply" } else { "screen" });
        l["masks"] = json!([{"id":"m","shape":"rect","mode":"add","on":true,"p":{
            "x":ch(json!(2)),"y":ch(json!(2)),"w":ch(json!(20)),"h":ch(json!(14)),
            "rotation":ch(json!(0)),"feather":ch(json!(2))}}]);
        all.push(l);
    }
    project(128, 96, 1., no_fill(), all)
}

/// The frame's pixels and its second render's counters.
fn steady(r: &mut Renderer, v: &Value) -> (Vec<f32>, pm_perf::Counters) {
    let doc = load(v);
    let req = RenderRequest::at_scale(Size::new(128, 96), 1., Precision::Float16);
    let mut draw = || {
        let f = r
            .render(&doc, "Ptest-root", ticks(0.25), &req, &MapResolver::default())
            .unwrap();
        assert!(f.failures.is_empty(), "{:?}", f.failures);
        f
    };
    draw();
    let scope = pm_perf::Scope::begin();
    let f = draw();
    let counts = scope.finish();
    (r.read_rgba(&f).unwrap(), counts)
}

#[test]
fn compositing_ops_allocate_no_buffer_per_op() {
    let mut r = Renderer::headless().unwrap();
    let (few_pixels, few) = steady(&mut r, &scene(2));
    let (many_pixels, many) = steady(&mut r, &scene(8));
    assert_eq!(
        few.get(pm_perf::Counter::BufferAllocs),
        many.get(pm_perf::Counter::BufferAllocs),
        "buffers allocated grow with the ops a frame runs"
    );
    for counts in [&few, &many] {
        assert_eq!(
            counts.get(pm_perf::Counter::BindGroupCreations),
            0,
            "a steady frame recreates no bind group"
        );
        assert_eq!(
            counts.get(pm_perf::Counter::BindCacheMisses),
            0,
            "a steady frame misses no cached binding"
        );
    }
    assert!(
        many.get(pm_perf::Counter::BindCacheHits) > few.get(pm_perf::Counter::BindCacheHits),
        "the frame with more compositing ops reuses more cached bindings"
    );
    // The ops drew (a blend of every layer over the background).
    assert_ne!(few_pixels, many_pixels);
}
