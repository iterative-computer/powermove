//! Markup a script draws (`svg_import::draw`), as the engine renders it.
use super::*;
use crate::svg_import::{Placement, draw, plan};
use pm_kernel::{Command, PropertyCommand, commands::properties::SetProperty};

const ART: &str = r##"<svg viewBox="0 0 64 64"><g transform="translate(12 -6) rotate(20) skewX(15)"><rect id="part" x="30" y="24" width="8" height="8" fill="#fff"/></g></svg>"##;

/// The frame's total light, and the middle of it.
fn drawn(command: Command, part_scale: f64) -> (f64, f64, f64) {
    let actor = KernelActor::spawn(KernelConfig::default());
    let kernel = actor.handle();
    let project = json!({"id":"synthetic","name":"Drawn","compId":"root","w":64,"h":64,"fps":30,"dur":2,"colorDepth":16,"bg":"#000000","backgroundFill":{"type":"none","angle":0,"stops":[]},"assets":{},"comps":{},"layers":[]});
    let project = OpenSource::Untitled(data::model(&project).unwrap());
    kernel.open("synthetic", project).wait().unwrap().unwrap();
    let Command::Layer(pm_kernel::LayerCommand::Svg(block)) = &command else {
        panic!("one block");
    };
    let part = block.layers.last().unwrap().layer.add.id.clone();
    let run = |command: Command| {
        let call = pm_kernel::EditCall::Apply {
            body: pm_kernel::WriteBody::Commands(vec![command]),
            base_revision: None,
            label: None,
        };
        let ack = kernel.call("synthetic", Request::new(Caller::native(), call)).wait().unwrap().unwrap();
        assert!(!matches!(ack.reply, pm_kernel::Reply::Throw(_)), "{:?}", ack.reply);
    };
    run(command);
    for axis in ["scale.x", "scale.y"] {
        run(PropertyCommand::Set(SetProperty::new(&part, axis, part_scale, 0.)).into());
    }
    let mut request = pm_render::RenderRequest::sized(
        pm_protocol::common::Size::new(64, 64),
        pm_protocol::color::Precision::Float16,
    );
    request.export = true;
    request.output_kind = pm_render::OutputKind::Final;
    let frame = pm_export::render::render_frame(
        &mut pm_render::Renderer::headless().unwrap(),
        &kernel.published("synthetic").unwrap().snapshot.document,
        "root",
        pm_protocol::common::Ticks::new(0).unwrap(),
        &request,
        &Default::default(),
        &pm_export::render::Unrestricted,
        1,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    assert!(frame.failures.is_empty(), "{:?}", frame.failures);
    let (mut light, mut x, mut y) = (0., 0., 0.);
    for (i, pixel) in frame.rgba.chunks_exact(4).enumerate() {
        let v = f64::from(pixel[0]);
        light += v;
        x += v * ((i % 64) as f64 + 0.5);
        y += v * ((i / 64) as f64 + 0.5);
    }
    (light, x / light, y / light)
}

fn place(asset: Option<&str>) -> Placement<'_> {
    Placement {
        file: "Art",
        source: None,
        asset,
        at: 0.,
        duration: 2.,
        center: (32., 32.),
        index: None,
        track: None,
        comp: None,
        update: None,
    }
}

/// A part of a turned and skewed group draws where an imported file's does,
/// and grows about its own middle.
#[test]
fn a_drawn_part_scales_about_its_own_middle() {
    let art = |scale| drawn(draw(ART, place(None)).unwrap().1, scale);
    let near = |a: (f64, f64, f64), b: (f64, f64, f64), what: &str| {
        assert!((a.1 - b.1).abs() < 0.1 && (a.2 - b.2).abs() < 0.1, "{what}: {a:?} {b:?}");
    };
    let small = art(100.);
    let file = drawn(plan(ART.as_bytes(), place(Some("asset"))).unwrap().1, 100.);
    near(small, file, "as imported");
    assert!((small.0 - file.0).abs() < 0.5, "{small:?} {file:?}");
    let large = art(250.);
    near(small, large, "grown");
    assert!((large.0 / small.0 - 6.25).abs() < 0.2, "{small:?} {large:?}");
}

/// SVG fills an open outline as if closed: so does the layer, unless a stroke
/// would then run along the closing edge, which the notes say.
#[test]
fn an_open_outline_keeps_its_fill() {
    let art = |d: &str| format!(r##"<svg viewBox="0 0 64 64"><path d="{d}" fill="#fff"/></svg>"##);
    let light = |d: &str| drawn(draw(&art(d), place(None)).unwrap().1, 100.).0;
    let whole = light("M10 10H50V50H10Z");
    assert!((light("M10 10H50V50H10") - whole).abs() < 0.5 && whole > 1500., "{whole}");
    assert!(light("M10 10C10 50 50 50 50 10") > 500., "one curve");
    let stroked = art("M10 10H50V50H10").replace("fill", "stroke=\"#fff\" fill");
    let (svg, _) = draw(&stroked, place(None)).unwrap();
    assert!(svg.notes[0].contains("fill is left out"), "{:?}", svg.notes);
}
