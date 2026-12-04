//! Fit to Frame, Fill Frame and Centre in Frame (`TransformCommand::Frame`):
//! the layer's box as drawn is placed in the composition frame.

use pm_kernel::commands::transform::FrameFit;
use pm_kernel::{DocumentStore, Origin, TransformCommand};
use pm_model::json::parse;

fn channel(v: f64) -> String {
    format!(r#"{{"v":{v},"kf":[],"expr":null}}"#)
}

fn transform(x: f64, y: f64, sx: f64, sy: f64, rotation: f64) -> String {
    [
        ("position.x", x),
        ("position.y", y),
        ("anchor.x", 0.0),
        ("anchor.y", 0.0),
        ("scale.x", sx),
        ("scale.y", sy),
        ("rotation", rotation),
        ("opacity", 100.0),
    ]
    .iter()
    .map(|(k, v)| format!(r#""{k}":{}"#, channel(*v)))
    .collect::<Vec<_>>()
    .join(",")
}

fn media(id: &str, kind: &str, w: f64, h: f64, p: &str, parent: &str) -> String {
    format!(
        r#"{{"id":"{id}","type":"{kind}","name":"{id}","from":0,"dur":10,"on":true,"parent":{parent},
        "d":{{"asset":"a-{id}","fit":"cover","w":{w},"h":{h}}},"p":{{{p}}}}}"#
    )
}

fn store() -> DocumentStore {
    let layers = [
        // The owner's case: a vertical phone clip dropped off-centre.
        media("phone", "video", 720., 1280., &transform(1036., 747., 100., 100., 0.), "null"),
        media("uhd", "video", 3840., 2160., &transform(960., 540., 100., 100., 0.), "null"),
        media("flipped", "image", 400., 200., &transform(100., 100., -50., 80., 0.), "null"),
        // A parent at half size: the child's scale makes up for it.
        format!(
            r#"{{"id":"half","type":"null","name":"Half","from":0,"dur":10,"on":true,"d":{{"w":100,"h":100}},"p":{{{}}}}}"#,
            transform(300., 200., 50., 50., 0.)
        ),
        media("child", "image", 1000., 500., &transform(0., 0., 100., 100., 0.), r#""half""#),
        media("turned", "image", 1000., 500., &transform(200., 200., 100., 100., 30.), "null"),
        // An agent's insert: the box is the frame, the picture contained.
        media("boxed", "video", 1920., 1080., &transform(960., 540., 100., 100., 0.), "null")
            .replace(r#""fit":"cover""#, r#""fit":"contain""#),
    ];
    let assets = ["phone", "uhd", "flipped", "child", "turned"]
        .map(|id| format!(r#""a-{id}":{{"id":"a-{id}","kind":"video","name":"{id}.mov","dur":10}}"#))
        .join(",")
        + r#","a-boxed":{"id":"a-boxed","kind":"video","name":"boxed.mov","dur":10,"w":720,"h":1280}"#;
    let project = format!(
        r##"{{"id":"P","name":"Fit","compId":"C1","compName":"Main","w":1920,"h":1080,"fps":30,"dur":10,
        "bg":"#000000","assets":{{{assets}}},"layers":[{}]}}"##,
        layers.join(",")
    );
    DocumentStore::new_untitled(parse(&project).unwrap())
}

struct NoText;
impl pm_eval::text_geom::TextMeasure for NoText {
    fn measure_lines(
        &mut self,
        _: &pm_text::compat::TextContent,
    ) -> Vec<pm_eval::text_geom::MeasuredLine> {
        Vec::new()
    }
    fn plain_width(&mut self, _: &pm_text::compat::TextContent, _: &str) -> f64 {
        0.0
    }
    fn glyph_layout(&mut self, _: &pm_text::compat::TextContent) -> pm_text::compat::GlyphLayout {
        Default::default()
    }
    fn spaced_width(&mut self, _: &pm_text::compat::TextContent, _: &str) -> f64 {
        0.0
    }
}

/// The layer's box as drawn in the composition: x0, y0, x1, y1.
fn drawn(s: &DocumentStore, id: &str) -> [f64; 4] {
    let loc = pm_kernel::model::find_layer(s.root().unwrap(), id).unwrap();
    let snapshot = s.snapshot();
    let mut edit =
        pm_edit::Edit::new(&snapshot.document, "C1", "C1", None, Default::default()).unwrap();
    edit.read(|scope| {
        let l = &scope.layers()[loc.index];
        let b = scope
            .bounds(l, 0.0, &mut NoText, &mut pm_eval::bounds::NoHost)?
            .unwrap();
        let m = scope.world_matrix(l, 0.0)?;
        let corners = [(b.x0, b.y0), (b.x1, b.y0), (b.x1, b.y1), (b.x0, b.y1)]
            .map(|(x, y)| pm_eval::transform::apply(&m, x, y));
        let xs = corners.map(|c| c.0);
        let ys = corners.map(|c| c.1);
        let lo = |v: [f64; 4]| v.into_iter().fold(f64::INFINITY, f64::min);
        let hi = |v: [f64; 4]| v.into_iter().fold(f64::NEG_INFINITY, f64::max);
        Ok([lo(xs), lo(ys), hi(xs), hi(ys)])
    })
    .unwrap()
}

fn frame(s: &mut DocumentStore, ids: &[&str], fit: FrameFit) {
    s.execute(
        TransformCommand::Frame {
            layer_ids: ids.iter().map(|id| (*id).into()).collect(),
            fit,
            time: 0.0,
        }
        .into(),
        Origin::Interface,
    )
    .unwrap();
}

fn close(actual: [f64; 4], expected: [f64; 4]) {
    for (a, e) in actual.iter().zip(expected) {
        assert!((a - e).abs() < 1e-3, "{actual:?} != {expected:?}");
    }
}

#[test]
fn a_vertical_clip_fits_and_fills_a_landscape_frame_centred() {
    let mut s = store();
    let before = drawn(&s, "phone");
    frame(&mut s, &["phone"], FrameFit::Fit);
    // 607.5 × 1080, centred.
    close(drawn(&s, "phone"), [656.25, 0., 1263.75, 1080.]);
    assert_eq!(s.history().len(), 1);
    assert_eq!(s.history().undo_label(), Some("Fit to Frame"));
    frame(&mut s, &["phone"], FrameFit::Fill);
    // 1920 × 3413.3, centred.
    let tall = 1280. * 1920. / 720.;
    close(
        drawn(&s, "phone"),
        [0., 540. - tall / 2., 1920., 540. + tall / 2.],
    );
    s.undo().unwrap();
    s.undo().unwrap();
    close(drawn(&s, "phone"), before);
}

#[test]
fn a_4k_clip_fits_a_1080p_frame_and_centre_keeps_its_size() {
    let mut s = store();
    frame(&mut s, &["uhd"], FrameFit::Fit);
    close(drawn(&s, "uhd"), [0., 0., 1920., 1080.]);
    let mut s = store();
    frame(&mut s, &["phone"], FrameFit::Centre);
    close(drawn(&s, "phone"), [600., -100., 1320., 1180.]);
}

#[test]
fn a_selection_fits_in_one_step_through_parents_and_flips() {
    let mut s = store();
    frame(&mut s, &["flipped", "child", "phone"], FrameFit::Fit);
    assert_eq!(s.history().len(), 1);
    // 2:1 boxes fit the 16:9 frame by width; the flip survives.
    close(drawn(&s, "flipped"), [0., 60., 1920., 1020.]);
    close(drawn(&s, "child"), [0., 60., 1920., 1020.]);
    let flipped = |s: &DocumentStore| {
        let root = s.root().unwrap();
        let loc = pm_kernel::model::find_layer(root, "flipped").unwrap();
        let l = pm_kernel::model::layer_at(root, &loc).unwrap().to_value();
        let v = |k: &str| l.get("p").and_then(|p| p.get(k)).and_then(|c| c.get("v")).and_then(pm_model::Value::as_f64).unwrap();
        (v("scale.x"), v("scale.y"))
    };
    assert_eq!(flipped(&s), (-480., 480.));
    // A turned layer keeps its turn: the box is centred, at the fitted size.
    frame(&mut s, &["turned"], FrameFit::Fit);
    let b = drawn(&s, "turned");
    assert!(((b[0] + b[2]) / 2. - 960.).abs() < 1e-6);
    assert!(((b[1] + b[3]) / 2. - 540.).abs() < 1e-6);
}

#[test]
fn a_contained_picture_fills_by_what_shows_not_its_box() {
    let mut s = store();
    frame(&mut s, &["boxed"], FrameFit::Fill);
    let root = s.root().unwrap();
    let loc = pm_kernel::model::find_layer(root, "boxed").unwrap();
    let l = pm_kernel::model::layer_at(root, &loc).unwrap().to_value();
    let v = |k: &str| l.get("p").and_then(|p| p.get(k)).and_then(|c| c.get("v")).and_then(pm_model::Value::as_f64).unwrap();
    // The 607.5-wide picture grows to the frame's 1920.
    assert!((v("scale.x") - 100. * 1920. / 607.5).abs() < 1e-3, "{}", v("scale.x"));
    assert_eq!((v("position.x"), v("position.y")), (960., 540.));
    let mut s = store();
    frame(&mut s, &["boxed"], FrameFit::Fit);
    assert_eq!(s.history().len(), 0, "already fitted: nothing to do");
}
