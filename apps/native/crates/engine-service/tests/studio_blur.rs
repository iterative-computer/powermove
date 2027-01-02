//! Motion blur beside effects: a card flies past while every 3D layer has an
//! effect of its own. Nothing may go missing where it was for half the exposure.
#![cfg(feature = "kernel")]
use pm_engine_service::studio;
use pm_protocol::{color::Precision, common::{Size, Ticks}, frame::MotionBlurKind};
use pm_render::{OutputKind, RenderRequest, Renderer, motion::MotionBlur};
use pm_scene3d::{schema::Role, service::new_layer, to_model};
use serde_json::{Value, json};

const SIZE: (u32, u32) = (320, 180);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Way { Viewer, Still, Video }

/// A card on its way over a grey floor and the sky, first drawn on top, as
/// `change` leaves the layers.
fn scene(order: &[&str], smoke: bool, effects: bool, change: impl Fn(&str, &mut Value)) -> Value {
    let comp = json!({"id":"c","w":SIZE.0,"h":SIZE.1,"fps":30,"dur":1,"layers":[]});
    let layer = |id: &str, role, data, at: [f64; 3]| {
        new_layer(&comp, id, id, role, data, json!({"position.x":at[0],"position.y":at[1],"position.z":at[2]}), true, None, 0.).unwrap()
    };
    let object = |source: Value, color: &str| json!({"object":{"source":source,"material":{"p":{"color":color,"roughness":1,"metalness":0}}}});
    let mut layers: Vec<_> = order.iter().map(|&id| {
        let mut made = match id {
            "card" => layer(id, Role::Object, object(json!({"primitive":"box","parameters":{"width":1.2,"height":1.2,"depth":0.05}}), "#A0A0A0"), [0., 0.5, 0.]),
            "pane" => layer(id, Role::Object, json!({"object":{"source":{"primitive":"box","parameters":{"width":0.8,"height":1.6,"depth":0.02}},"material":{"p":{"color":"#FFFFFF","roughness":0.02,"transmission":1}}}}), [0.5, 0.6, 1.]),
            "wire" => layer(id, Role::Object, object(json!({"primitive":"box","parameters":{"width":6,"height":0.012,"depth":0.012}}), "#A0A0A0"), [0., 1.4, 0.]),
            "floor" => layer(id, Role::Object, object(json!({"primitive":"box","parameters":{"width":40,"height":0.1,"depth":40}}), "#808080"), [0., -1., 0.]),
            _ => layer(id, Role::Object, json!({"object":{"source":{"primitive":"plane"},"world":{"mode":"sky","p":{"intensity":1,"sunIntensity":0,"elevation":35,"azimuth":40,"haze":3,"visible":true}}}}), [0.; 3]),
        };
        if id == "card" {
            made["mblur"] = json!(true);
            let key = |t: f64, v: f64, i: &str| json!({"t":t,"v":v,"i":i,"eo":[0.333,0.333],"ei":[0.667,0.667],"hold":false});
            made["p"]["position.x"] = json!({"v":-10,"expr":null,"kf":[key(0., -10., "a"), key(1., 10., "b")]});
        }
        change(id, &mut made);
        made
    }).collect();
    if smoke {
        layers.push(layer("smoke", Role::Object, json!({"object":{"source":{"code":"volume(p=>.3,{box:[[-4,-.9,-3],[4,2,-2]],n:8,color:#fff})"}}}), [0.; 3]));
    }
    if effects {
        for layer in &mut layers {
            layer["fx"] = json!([{"id":"f1","type":"blur","version":2,"on":true,"p":{"amount":{"v":0,"kf":[],"expr":null}}}]);
        }
    }
    layers.push(layer("camera", Role::Camera, json!({"camera":{"p":{"fov":45,"targetX":0,"targetY":0.3,"targetZ":0}}}), [0., 0.6, 5.]));
    let mut comp = comp.clone();
    comp["layers"] = json!(layers);
    comp["studioQuality"] = pm_scene3d::quality::standard();
    json!({"id":"p","compId":"c","comps":{"c":comp},"assets":{},"colorDepth":16})
}

fn render(project: &Value, way: Way) -> Vec<f32> {
    let doc = pm_kernel::DocumentStore::new_untitled(to_model(project)).snapshot().document;
    let mut renderer = Renderer::headless().unwrap();
    assert!(renderer.set_document_effects(&doc, &[]).unwrap().is_empty());
    let mut request = RenderRequest::sized(Size::new(SIZE.0, SIZE.1), Precision::Float16);
    if way == Way::Viewer {
        studio::attach(&mut renderer, doc.clone(), &Default::default());
        request.export = false;
        request.output_kind = OutputKind::Preview;
        request.motion_blur = MotionBlur::Kind(MotionBlurKind::PreviewPaused);
    } else {
        studio::attach_with_export_options(&mut renderer, doc.clone(), &Default::default(), "c", None, 1., None, way == Way::Video).unwrap();
        request.export = true;
        request.output_kind = OutputKind::Final;
        request.motion_blur = MotionBlur::Kind(MotionBlurKind::Export);
    }
    let middle = Ticks::new(pm_protocol::common::TICKS_PER_SECOND as i64 / 2).unwrap();
    let frame = renderer.render(&doc, "c", middle, &request, &pm_render::MapResolver::default()).unwrap();
    assert!(frame.failures.is_empty(), "{:?}", frame.failures);
    renderer.read_rgba(&frame).unwrap()
}

/// Writes a picture into the folder PM_KEEP_PICTURES names, if it does.
fn keep(name: &str, picture: &[f32]) {
    let Ok(folder) = std::env::var("PM_KEEP_PICTURES") else { return };
    let bytes: Vec<u8> = picture.chunks(4).flat_map(|p| [p[0], p[1], p[2]].map(|v| (v.clamp(0., 1.) * 255. + 0.5) as u8)).collect();
    let head = format!("P6 {} {} 255\n", SIZE.0, SIZE.1);
    std::fs::write(format!("{folder}/{}.ppm", name.replace(' ', "-")), [head.into_bytes(), bytes].concat()).unwrap();
}

/// How much one color of `a` and `b` is apart in the worst 5 by 5 pixels, which
/// leaves out the grain.
fn apart(a: &[f32], b: &[f32]) -> f32 {
    let (w, h) = (SIZE.0 as usize, SIZE.1 as usize);
    let mut worst = 0f32;
    for y in 0..h - 4 {
        for x in 0..w - 4 {
            for c in 0..4 {
                let sum: f32 = (0..25).map(|i| ((y + i / 5) * w + x + i % 5) * 4 + c).map(|i| a[i] - b[i]).sum();
                worst = worst.max(sum.abs() / 25.);
            }
        }
    }
    worst
}

#[test]
fn a_blurred_object_leaves_no_slit_where_the_layers_have_effects() {
    let mut all = Vec::new();
    for (name, order, smoke) in [
        ("over the sky", &["card", "world"][..], false),
        ("over the others", &["card", "floor", "world"], false),
        ("under the sky", &["world", "card", "floor"], false),
        ("with smoke", &["card", "floor", "world"], true),
    ] {
        for way in [Way::Viewer, Way::Still, Way::Video] {
            let plain = render(&scene(order, smoke, false, |_, _| {}), way);
            let drawn = render(&scene(order, smoke, true, |_, _| {}), way);
            let off = apart(&plain, &drawn);
            eprintln!("{name}, {way:?}: {off:.3}");
            for (kind, picture) in [("plain", &plain), ("drawn", &drawn)] {
                keep(&format!("{name}-{way:?}-{kind}"), picture);
            }
            all.push((name, way, off));
        }
    }
    // An export without effects mixes the card with what is behind it before
    // the light is toned down, one with effects after: that alone is 0.16.
    assert!(all.iter().all(|a| a.2 < 0.2), "{all:?}");
}

/// A mask, a matte or a blend mode gives a layer a target of its own just like
/// an effect. None of these changes the picture by itself.
#[test]
fn a_blurred_object_leaves_no_slit_beside_a_mask_a_matte_or_a_blend_mode() {
    let value = |v: Value| json!({"v":v,"kf":[],"expr":null});
    let (w, h) = (SIZE.0, SIZE.1);
    let order = ["card", "floor", "world"];
    let mut all = Vec::new();
    for way in [Way::Viewer, Way::Still, Way::Video] {
        let plain = render(&scene(&order, false, false, |_, _| {}), way);
        for kind in ["mask", "matte", "blend mode"] {
            let mut project = scene(&order, false, false, |id, layer| match (kind, id) {
                ("mask", "card") => layer["masks"] = json!([{"id":"m","shape":"rect","mode":"add","on":true,"p":{
                    "x":value(json!(w / 2)),"y":value(json!(h / 2)),"w":value(json!(w * 2)),"h":value(json!(h * 2)),
                    "rotation":value(json!(0)),"feather":value(json!(0))}}]),
                ("matte", "card") => {
                    layer["matteSource"] = json!("matte");
                    layer["matteMode"] = value(json!("alpha"));
                }
                // Under the sky is black.
                ("blend mode", "world") => layer["blend"] = json!("screen"),
                _ => {}
            });
            if kind == "matte" {
                let transform: serde_json::Map<_, _> = [("position.x", 0.), ("position.y", 0.), ("anchor.x", 0.), ("anchor.y", 0.),
                    ("scale.x", 100.), ("scale.y", 100.), ("rotation", 0.), ("opacity", 100.)]
                    .map(|(name, v)| (name.to_owned(), value(json!(v)))).into_iter().collect();
                project["comps"]["c"]["layers"].as_array_mut().unwrap().push(json!({"id":"matte","type":"solid","name":"matte","from":0,"dur":1,
                    "on":true,"p":transform,"fx":[],"masks":[],"d":{"w":w,"h":h,"color":"#FFFFFF"}}));
            }
            let drawn = render(&project, way);
            keep(&format!("beside-{kind}-{way:?}-plain"), &plain);
            keep(&format!("beside-{kind}-{way:?}-drawn"), &drawn);
            let off = apart(&plain, &drawn);
            eprintln!("beside a {kind}, {way:?}: {off:.3}");
            all.push((kind, way, off));
        }
    }
    assert!(all.iter().all(|a| a.2 < 0.2), "{all:?}");
}

/// The sky drawn over what stands before it: a video draws it whole, and it is
/// seen only as far as nothing covers it. The three ways agree, whatever the
/// outline is of.
#[test]
fn a_sky_on_top_ends_softly_where_objects_begin() {
    let still = |id: &str, layer: &mut Value| if id == "card" { layer["mblur"] = json!(false) };
    let fades = |id: &str, layer: &mut Value| {
        still(id, layer);
        if id == "world" { layer["p"]["opacity"] = json!({"v":50,"expr":null,"kf":[]}) }
    };
    let moves = |_: &str, _: &mut Value| {};
    let mut wrong = Vec::new();
    for (name, order, change) in [
        ("still", &["world", "card", "floor"][..], &still as &dyn Fn(&str, &mut Value)),
        ("fast", &["world", "card", "floor"], &moves),
        ("between", &["card", "world", "floor"], &still),
        ("glass", &["world", "pane", "card", "floor"], &still),
        ("thin", &["world", "wire", "floor"], &still),
        ("faded", &["world", "card", "floor"], &fades),
    ] {
        let pictures = [Way::Viewer, Way::Still, Way::Video].map(|way| {
            [false, true].map(|effects| {
                let picture = render(&scene(order, false, effects, change), way);
                keep(&format!("sky-{name}-{way:?}-{}", if effects { "drawn" } else { "plain" }), &picture);
                picture
            })
        });
        for (way, [plain, drawn]) in ["viewer", "still", "video"].iter().zip(&pictures) {
            let (off, pixel) = (apart(plain, drawn), worst_pixel(plain, drawn));
            eprintln!("sky on top, {name}, {way}: {off:.3}, one pixel {pixel:.3}");
            // Without effects a layer that fades is cut out by the pixel.
            if name != "faded" && off > 0.2 { wrong.push((name, *way, off)); }
        }
        for (what, one, other) in [("viewer and still", 0, 1), ("still and video", 1, 2)] {
            let off = [0, 1].map(|k| apart(&pictures[one][k], &pictures[other][k]));
            eprintln!("sky on top, {name}, {what}: {:.3} without effects, {:.3} with", off[0], off[1]);
            if off[1] > off[0].max(0.15) + 0.05 { wrong.push((name, what, off[1])); }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// A mask on the moving card takes its right half away, and what is behind is
/// whole there. Only in a video, see [`a_mask_shows_what_is_behind`].
#[test]
fn a_video_is_whole_behind_a_mask() {
    let off = behind_a_mask(Way::Video, true);
    assert!(off < 0.05, "{off}");
}

/// The viewer and a still know of a pixel only the layer in front, so that a
/// mask on it leaves a black hole, with motion blur or without.
#[test]
#[ignore = "fails: nothing is traced behind the layer in front"]
fn a_mask_shows_what_is_behind() {
    let off = [Way::Viewer, Way::Still].map(|way| (way, behind_a_mask(way, false)));
    eprintln!("{off:?}");
    assert!(off.iter().all(|o| o.1 < 0.05), "{off:?}");
}

/// How much is missing where a mask hides the card, over the horizon: below it
/// the card throws a shadow.
fn behind_a_mask(way: Way, blurred: bool) -> f32 {
    let value = |v: f64| json!({"v":v,"kf":[],"expr":null});
    let order = ["card", "floor", "world"];
    let masked = render(&scene(&order, false, blurred, |id, layer| if id == "card" {
        layer["mblur"] = json!(blurred);
        layer["masks"] = json!([{"id":"m","shape":"rect","mode":"add","on":true,"p":{
            "x":value(120.),"y":value(90.),"w":value(80.),"h":value(180.),"rotation":value(0.),"feather":value(0.)}}]);
    }), way);
    let behind = render(&scene(&order[1..], false, blurred, |_, _| {}), way);
    keep(&format!("mask-{way:?}-plain"), &behind);
    keep(&format!("mask-{way:?}-drawn"), &masked);
    let hidden = |picture: &[f32]| -> Vec<f32> {
        let at = |i: usize| (i / 4 % SIZE.0 as usize, i / 4 / SIZE.0 as usize);
        picture.iter().enumerate().map(|(i, v)| if at(i).0 > 163 && at(i).1 < 85 { *v } else { 0. }).collect()
    };
    apart(&hidden(&behind), &hidden(&masked))
}

fn worst_pixel(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0., f32::max)
}
