//! One made-up 3D scene against numbers: what each part of its picture comes
//! to on average, as an RTX 5080 drew it the day 3D was switched on there. A
//! driver, a denoiser or a change to the shaders that draws something else
//! shows here, and nobody has to look.
#![cfg(feature = "kernel")]
use pm_engine_service::studio;
use pm_protocol::{color::Precision, common::{Size, Ticks}};
use pm_render::{OutputKind, RenderRequest, Renderer};
use pm_scene3d::{schema::Role, service::new_layer};
use serde_json::{Value, json};

const SIZE: (usize, usize) = (192, 108);
const PARTS: (usize, usize) = (4, 3);
const COUNT: usize = PARTS.0 * PARTS.1;
/// Of full brightness. The grain that is left comes to far less.
const APART: f32 = 0.01;

/// A floor, a rough and a glowing body, metal and glass, in the sun and a sky.
fn scene() -> Value {
    let mut comp = json!({"id":"c","w":SIZE.0,"h":SIZE.1,"fps":30,"dur":1,"layers":[]});
    comp["studioQuality"] = pm_scene3d::quality::resolve(
        &pm_scene3d::quality::standard(),
        &json!({"minSamples":128,"maxSamples":128,"noiseThreshold":0,"timeLimitSeconds":0}),
    )
    .unwrap();
    let body = |source: Value, material: Value| json!({"object":{"source":source,"material":{"p":material}}});
    let ball = json!({"primitive":"sphere","parameters":{"radius":0.8,"segments":64}});
    let layers = [
        ("camera", Role::Camera, json!({"camera":{"p":{"fov":28}},"environment":{"p":{"ambient":0.5}}}), [0., 1., 7.]),
        ("sun", Role::Light, json!({"light":{"type":"sun","p":{"intensity":3}}}), [3., 5., 4.]),
        ("floor", Role::Object, body(json!({"primitive":"box","parameters":{"width":12,"height":0.2,"depth":12}}), json!({"color":"#8090A0","roughness":0.9,"metalness":0})), [0., -0.9, 0.]),
        ("rough", Role::Object, body(ball.clone(), json!({"color":"#C03020","roughness":0.8,"metalness":0})), [-2.6, 0., 0.]),
        ("metal", Role::Object, body(ball.clone(), json!({"color":"#F0D090","roughness":0.1,"metalness":1})), [-0.9, 0., 0.]),
        ("glass", Role::Object, body(ball.clone(), json!({"color":"#FFFFFF","roughness":0.02,"metalness":0,"transmission":1})), [0.9, 0., 0.]),
        ("glow", Role::Object, body(ball, json!({"color":"#000000","emissive":"#40FF80","emissiveIntensity":1})), [2.6, 0., 0.]),
    ];
    let layers = layers.map(|(id, role, data, [x, y, z])| {
        let place = json!({"position.x":x,"position.y":y,"position.z":z});
        new_layer(&comp, id, id, role, data, place, true, None, 0.).unwrap()
    });
    comp["layers"] = json!(layers);
    json!({"id":"p","compId":"c","colorDepth":16,"comps":{"c":comp},"assets":{}})
}

/// Red, green and blue of each part, row by row.
const DRAWN: [[f32; 3]; COUNT] = [
    [0.0764, 0.0193, 0.0130],
    [0.0563, 0.0488, 0.0341],
    [0.0444, 0.0492, 0.0524],
    [0.0268, 0.0882, 0.0461],
    [0.6498, 0.1741, 0.1143],
    [0.4993, 0.4686, 0.2959],
    [0.5122, 0.5470, 0.5724],
    [0.2495, 0.8376, 0.4559],
    [0.4552, 0.4654, 0.5144],
    [0.4655, 0.5162, 0.5474],
    [0.5038, 0.5723, 0.6180],
    [0.4319, 0.6220, 0.5848],
];

#[test]
#[cfg_attr(target_os = "macos", ignore = "a Mac has not drawn it yet")]
fn a_scene_comes_to_the_numbers_it_was_compared_with() {
    let mut renderer = Renderer::headless().unwrap();
    if !cfg!(target_os = "macos") && !pm_studio3d_engine::allowed::traces(renderer.device()) {
        println!("ignored: no card that traces rays");
        return;
    }
    let project = pm_model::json::parse(&scene().to_string()).unwrap();
    let doc = pm_kernel::DocumentStore::new_untitled(project).snapshot().document.clone();
    studio::attach(&mut renderer, doc.clone(), &Default::default());
    let (w, h) = SIZE;
    let mut request = RenderRequest::sized(Size::new(w as u32, h as u32), Precision::Float16);
    request.export = true;
    request.output_kind = OutputKind::Final;
    let frame = renderer
        .render(&doc, "c", Ticks::ZERO, &request, &pm_render::MapResolver::default())
        .unwrap();
    assert!(frame.failures.is_empty(), "{:?}", frame.failures);
    let pixels = renderer.read_rgba(&frame).unwrap();
    let (across, down) = PARTS;
    let mut drawn = [[0f32; 3]; COUNT];
    for (i, pixel) in pixels.chunks_exact(4).enumerate() {
        let part = i / w * down / h * across + i % w * across / w;
        for (sum, value) in drawn[part].iter_mut().zip(pixel) {
            *sum += value / (w * h / COUNT) as f32;
        }
    }
    let apart = drawn.iter().zip(&DRAWN).flat_map(|(a, b)| a.iter().zip(b)).map(|(a, b)| (a - b).abs());
    let most = apart.fold(0., f32::max);
    println!("{} apart at most on {}: {drawn:.4?}", most, renderer.device().adapter_info().name);
    assert!(most < APART, "{most}: {drawn:.4?}");
}
