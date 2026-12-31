//! `Renderer::bent_by_noise`: noise is followed from the layer that draws it
//! to the one that is moved by it.

mod support;

use pm_protocol::definitions::DefinitionSnapshot;
use pm_render::Renderer;
use pm_render::noise::Bent;
use serde_json::{Value, json};
use support::doc::*;

const NOISE: &str = "float n(vec2 p){ return fract(sin(dot(p, vec2(12.9898, 78.233))) * 43758.5453); }";

fn shader(id: &str, main: &str) -> Value {
    let code = format!("{NOISE}\nvoid main(){{ vec2 p = gl_FragCoord.xy; {main} }}");
    layer(id, "shader", json!({ "code": code, "w": 64, "h": 36 }), 32.0, 18.0, 1.0)
}

fn solid(id: &str, fx: Value) -> Value {
    let mut l = layer(id, "solid", json!({ "w": 64, "h": 36, "color": "#808080" }), 32.0, 18.0, 1.0);
    l["fx"] = fx;
    l
}

/// Reads its picture where `map` says.
fn follow(id: &str, map: &str) -> DefinitionSnapshot {
    let source = format!("#version 300 es\nprecision highp float;\nin vec2 v_st;\nuniform sampler2D u_tex, u_backdrop;\nout vec4 o;\nvoid main(){{ o = texture(u_tex, v_st + texture({map}, v_st).xy * .1); }}");
    serde_json::from_value(json!({
        "id": id, "kind": "effect", "version": 0, "origin": "local", "renderer": null,
        "glsl": { "source": source, "bodyLineOffset": 0,
            "bodyUtf16Len": source.len(), "bodyUtf8Len": source.len() },
        "params": [],
        "flags": { "passes": 1, "keepOrig": false, "backdrop": map == "u_backdrop", "rawShader": true,
            "viewportSafe": false, "viewportPadding": [], "clamp": false }
    }))
    .unwrap()
}

fn fx(ty: &str) -> Value {
    json!({ "id": ty, "type": ty, "on": true, "p": {} })
}

fn project_of(layers: Vec<Value>) -> Value {
    project(64, 36, 1.0, solid_fill("#000000"), layers)
}

/// What bends, as `composition/layer: by`.
#[track_caller]
fn bent(doc: &Value, expected: &[&str]) {
    let mut renderer = Renderer::headless().unwrap();
    let document = load(doc);
    let effects = [follow("acme.follow", "u_tex"), follow("acme.glass", "u_backdrop")];
    renderer.set_document_effects(&document, &effects).unwrap();
    let say = |b: Bent| {
        let by = b.by.unwrap_or_else(|| "its shader".into());
        format!("{}/{}: {by}", b.composition, b.layer)
    };
    let found = renderer.bent_by_noise(&document, "Ptest-root").into_iter().map(say);
    assert_eq!(found.collect::<Vec<_>>(), expected);
}

#[test]
fn an_effect_that_bends_is_named_and_grain_is_not() {
    bent(&project_of(vec![solid("a", json!([fx("grain"), fx("displace")]))]), &["Ptest-root/a: displace"]);
    bent(&project_of(vec![solid("a", json!([fx("grain")]))]), &[]);
    // Switched off, it draws nothing.
    let mut off = fx("displace");
    off["on"] = json!(false);
    bent(&project_of(vec![solid("a", json!([off]))]), &[]);
    let mut hidden = solid("a", json!([fx("displace")]));
    hidden["on"] = json!(false);
    bent(&project_of(vec![hidden]), &[]);
}

/// Something that is moved by its picture bends when there is noise in it,
/// wherever that came from.
#[test]
fn noise_is_followed_into_what_reads_it() {
    let follows = "Ptest-root/a: acme.follow";
    bent(&project_of(vec![solid("a", json!([fx("acme.follow")]))]), &[]);
    bent(&project_of(vec![solid("a", json!([fx("acme.follow"), fx("grain")]))]), &[]);
    bent(&project_of(vec![solid("a", json!([fx("grain"), fx("acme.follow")]))]), &[follows]);

    let mut over = layer("a", "adjustment", json!({}), 32.0, 18.0, 1.0);
    over["fx"] = json!([fx("acme.follow")]);
    let below = |fx| solid("s", json!([fx]));
    bent(&project_of(vec![over.clone(), below(fx("invert"))]), &[]);
    bent(&project_of(vec![over.clone(), below(fx("grain"))]), &[follows]);

    let glass = solid("a", json!([fx("acme.glass")]));
    bent(&project_of(vec![glass.clone(), below(fx("invert"))]), &[]);
    let sees = "Ptest-root/a: acme.glass";
    bent(&project_of(vec![glass.clone(), below(fx("grain"))]), &[sees]);
    // Grain over all of it is nothing they see.
    for reads in [over, glass.clone()] {
        bent(&project_of(vec![below(fx("grain")), reads]), &[]);
    }
    // A group is drawn where the group is.
    let mut held = below(fx("grain"));
    held["group"] = json!("g");
    let group = layer("g", "group", json!({}), 32.0, 18.0, 1.0);
    bent(&project_of(vec![held, glass, group]), &[sees]);
}

/// There is nothing under a shader's noise: it is the picture.
#[test]
fn a_layer_made_of_noise_is_named() {
    let plain = shader("s", "fragColor = vec4(p / 64., 0., 1.);");
    bent(&project_of(vec![plain]), &[]);
    let lights = shader("s", "fragColor = vec4(vec3(step(.9, n(floor(p / 8.)))), 1.);");
    bent(&project_of(vec![lights]), &["Ptest-root/s: its shader"]);
}

#[test]
fn it_is_found_inside_other_compositions_and_not_outside_them() {
    let mut doc = project_of(vec![layer(
        "nest",
        "precomp",
        json!({ "comp": "inner" }),
        32.0,
        18.0,
        1.0,
    )]);
    let displaced = || vec![solid("deep", json!([fx("displace")]))];
    composition(&mut doc, "inner", 64, 36, 1.0, displaced());
    composition(&mut doc, "unused", 64, 36, 1.0, displaced());
    bent(&doc, &["inner/deep: displace"]);
}
