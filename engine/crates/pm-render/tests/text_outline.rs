//! A text layer's outline (`stroke` px outside its letters, `strokeColor`),
//! in text saved by the first app (level 1) and by this one (level 2):
//!
//! - text without one, or with one of no width, draws as it always did;
//! - it is drawn outside the letters: an opaque fill keeps its shape and a
//!   see-through one is a clean hollow;
//! - its width animates;
//! - nothing clips it, on a scaled and turned layer or on moved, stretched
//!   and tracked letters, and the layer's box holds it;
//! - it never moves the letters.
//!
//! `PM_TEXT_OUTLINE_PNG=<file>` writes a sheet of them to look at.
//!
//! Runs without the harness (the CoreText registry needs the main thread).

mod support;

#[cfg(target_os = "macos")]
fn main() {
    use pm_protocol::{color::Precision, common::Size};
    use pm_render::{MapResolver, RenderRequest, Renderer};
    use pm_text::registry::CoreTextRegistry;
    use serde_json::{Value, json};
    use support::doc::{ch, keys, layer, no_fill, project, set, solid_fill};

    const W: usize = 640;
    const H: usize = 360;
    let mut renderer = Renderer::headless().expect("a Metal device");
    renderer.set_text_fonts(Some(Box::new(support::text::MainThreadFonts(
        pm_eval::text_measure::CompatMeasure::new(CoreTextRegistry::new()),
        None,
    ))));
    let doc = |v: &Value| {
        pm_model::Document::new(Some(pm_model::json::parse(&v.to_string()).unwrap()), 1)
    };
    let mut frame = |v: &Value, t: f64| -> Vec<f32> {
        let mut request = RenderRequest::sized(
            Size::new(
                v["w"].as_u64().unwrap() as u32,
                v["h"].as_u64().unwrap() as u32,
            ),
            Precision::Float32,
        );
        request.background = v["backgroundFill"]["type"] != "none";
        let ticks = support::ticks(t);
        let frame = renderer
            .render(
                &doc(v),
                "Ptest-root",
                ticks,
                &request,
                &MapResolver::default(),
            )
            .expect("the frame draws");
        assert!(frame.failures.is_empty(), "{:?}", frame.failures);
        renderer.read_rgba(&frame).unwrap()
    };
    let one = |l: &Value| project(W as u32, H as u32, 3.0, no_fill(), vec![l.clone()]);
    // The rows and columns holding ink: `[x0, y0, x1, y1]`.
    let ink = |px: &[f32]| {
        let mut b = [W, H, 0, 0];
        for (i, _) in px.chunks_exact(4).enumerate().filter(|(_, p)| p[3] > 0.02) {
            let (x, y) = (i % W, i / W);
            b = [b[0].min(x), b[1].min(y), b[2].max(x + 1), b[3].max(y + 1)];
        }
        b.map(|v| v as f64)
    };
    let nearest = |a: &[f32], b: &[f32]| {
        let apart = a.iter().zip(b).map(|(a, b)| (a - b).abs());
        apart.fold(0.0, f32::max)
    };
    let animator = |p: Value| json!([{"id": "a", "mode": "range", "unit": "characters", "shape": "square", "p": p}]);

    for level in [1, 2] {
        // Letters so close that each stands in its neighbours' outlines.
        let text = |members: Value| {
            let mut d = json!({"text": "HOB", "font": "Helvetica", "weight": 700, "size": 120,
                "tracking": -8, "leading": 1.1, "color": "#FFFFFF", "align": "center",
                "italic": false, "boxWidth": ch(json!(0)), "boxHeight": ch(json!(0))});
            for (k, v) in members.as_object().unwrap() {
                d[k] = v.clone();
            }
            let mut l = layer("t", "text", d, 320.0, 140.0, 3.0);
            if level == 2 {
                l["compat"] = json!(2);
            }
            l
        };
        let red = json!("#FF0000");
        let plain = frame(&one(&text(json!({}))), 0.0);
        let plain_ink = ink(&plain);

        // No outline, or one of no width.
        let none = text(json!({"stroke": 0, "strokeColor": red}));
        assert!(
            plain == frame(&one(&none), 0.0),
            "level {level}: no width draws nothing"
        );

        // A thick outline: 14 px on every side, the letters whole.
        let thick = frame(&one(&text(json!({"stroke": 14, "strokeColor": red}))), 0.0);
        let grown = ink(&thick);
        for (side, by) in [(0, -14.0), (1, -14.0), (2, 14.0), (3, 14.0)] {
            let reach = grown[side] - plain_ink[side];
            assert!(
                (reach - by).abs() <= 1.0,
                "level {level}: side {side} grew {reach}"
            );
        }
        for (a, b) in plain.chunks_exact(4).zip(thick.chunks_exact(4)) {
            if a[3] > 0.999 {
                assert!(
                    b[1] > 0.99 && b[2] > 0.99,
                    "level {level}: the fill stays: {b:?}"
                );
            } else if a[3] == 0.0 && b[3] > 0.999 {
                assert!(
                    b[0] > 0.99 && b[1] < 0.01,
                    "level {level}: red outside: {b:?}"
                );
            }
        }

        // A see-through fill: hollow letters, the same outline around them.
        let hollow = text(json!({"stroke": 14, "strokeColor": red, "color": "#FFFFFF00"}));
        let hollow = frame(&one(&hollow), 0.0);
        assert_eq!(ink(&hollow), grown, "level {level}: the same outline");
        let mut inside = 0;
        // Level 1's fills are a touch heavier than its letters' shapes, so
        // a letter's own edge is left out.
        for i in W..W * (H - 1) - 1 {
            let near = [i, i - 1, i + 1, i - W, i + W].map(|i| plain[i * 4 + 3]);
            let b = &hollow[i * 4..i * 4 + 4];
            if near.iter().all(|a| *a > 0.999) {
                assert!(b[3] < 0.1, "level {level}: letter pixel {i} shows {b:?}");
                inside += 1;
            } else if near.iter().all(|a| *a == 0.0) {
                let apart = (b[3] - thick[i * 4 + 3]).abs();
                assert!(
                    apart < 0.02,
                    "level {level}: pixel {i} outside differs by {apart}"
                );
            }
        }
        assert!(inside > 5000, "level {level}: {inside} letter pixels");

        // The width animates.
        let width = keys(json!(0), &[(0.0, json!(0)), (2.0, json!(20))]);
        let keyed = one(&text(
            json!({"stroke": width, "strokeColor": ch(red.clone())}),
        ));
        assert!(
            frame(&keyed, 0.0) == plain,
            "level {level}: the first key has no width"
        );
        let left = [0.5, 1.0, 2.0].map(|t| plain_ink[0] - ink(&frame(&keyed, t))[0]);
        assert!(
            left[0] > 1.0 && left[1] > left[0] + 2.0 && (left[2] - 20.0).abs() <= 1.0,
            "level {level}: the outline grows {left:?}"
        );

        // Nothing clips it: every way the letters are posed, the outline is
        // what a 14 px round pen adds, so its ink reaches past the plain
        // text's by about that much on every side, times the scale.
        let turned = |mut l: Value| {
            for (path, v) in [("scale.x", 90), ("scale.y", 55), ("rotation", 20)] {
                set(&mut l, path, json!(v));
            }
            l
        };
        let stretch = animator(json!({"scaleX": ch(json!(150)), "scaleY": ch(json!(60)),
            "rotation": ch(json!(15)), "y": ch(json!(30)), "tracking": ch(json!(12))}));
        let style = json!([{"id": "s", "start": 1, "end": 2, "p": {"size": ch(json!(80)),
            "color": ch(json!("#00FF00"))}}]);
        let anchor = json!({"x0": -100, "y0": 0, "x1": 100, "y1": 100});
        let cases = [
            ("turned", json!({}), true, [5.0, 5.0]),
            (
                "stretched letters",
                json!({"animators": stretch}),
                false,
                [16.0, 7.0],
            ),
            (
                "a range style",
                json!({"styles": style}),
                false,
                [13.0, 13.0],
            ),
            (
                "anchored type",
                json!({"fontAnchorBounds": anchor}),
                false,
                [13.0, 13.0],
            ),
            (
                "anchored range style",
                json!({"fontAnchorBounds": anchor, "styles": style}),
                false,
                [13.0, 13.0],
            ),
            (
                "a paragraph",
                json!({"boxWidth": ch(json!(300))}),
                false,
                [13.0, 13.0],
            ),
        ];
        for (name, members, turn, [dx, dy]) in cases {
            let with = |color: &str| {
                let mut members = members.clone();
                members["stroke"] = json!(14);
                members["strokeColor"] = json!(color);
                let l = text(members);
                one(&if turn { turned(l) } else { l })
            };
            let l = text(members.clone());
            let bare = frame(&one(&if turn { turned(l) } else { l }), 0.0);
            // An outline that cannot be seen: the letters stand where they did.
            let apart = nearest(&bare, &frame(&with("#FF000000"), 0.0));
            // Level 1 paints posed letters on a canvas of whole pixels and
            // stretches it to its box, so more room resamples their edges.
            let still = if level == 1 { 0.06 } else { 0.01 };
            assert!(
                apart < still,
                "level {level}, {name}: letters moved, {apart}"
            );
            let (a, b) = (ink(&bare), ink(&frame(&with("#FF0000"), 0.0)));
            assert!(
                a[0] - b[0] >= dx && b[2] - a[2] >= dx && a[1] - b[1] >= dy && b[3] - a[3] >= dy,
                "level {level}, {name}: {a:?} outlined {b:?}"
            );
            // The layer's box holds what it draws (an authored paragraph
            // keeps its own).
            if !turn && name != "a paragraph" {
                let v = with("#FF0000");
                let document = doc(&v);
                let comp = pm_eval::Comp::resolve(&document, "Ptest-root").unwrap();
                let mut evaluator = pm_eval::Evaluator::new();
                let mut scope = pm_eval::Scope::new(&mut evaluator, &comp, &comp);
                let mut measure =
                    pm_eval::text_measure::CompatMeasure::new(CoreTextRegistry::new());
                let r = scope
                    .text_raster(&scope.layers()[0], 0.0, &mut measure)
                    .unwrap();
                let s = r.selection;
                // It frames resting letters, wherever an animator puts them.
                if !name.starts_with("stretched") {
                    assert!(
                        s.x0 + 320.0 <= b[0] + 1.0
                            && s.y0 + 140.0 <= b[1] + 1.0
                            && s.x1 + 320.0 >= b[2] - 1.0
                            && s.y1 + 140.0 >= b[3] - 1.0,
                        "level {level}, {name}: ink {b:?} in {s:?}"
                    );
                }
            }
        }

        // Letters fading in one by one: a letter half there shows its
        // outline around it, never through it.
        let fading = json!({"stroke": 14, "strokeColor": red,
            "animators": animator(json!({"opacity": ch(json!(50))}))});
        let fading = frame(&one(&text(fading)), 0.0);
        for i in W..W * (H - 1) - 1 {
            let near = [i, i - 1, i + 1, i - W, i + W].map(|i| plain[i * 4 + 3]);
            let b = &fading[i * 4..i * 4 + 4];
            if near.iter().all(|a| *a > 0.999) {
                assert!(
                    (b[1] - b[0]).abs() < 0.05,
                    "level {level}: {b:?} shows the outline"
                );
            }
        }
        println!("level {level}: the outline draws");
    }

    if let Some(path) = std::env::var_os("PM_TEXT_OUTLINE_PNG") {
        let cell = |i: usize, name: &str, members: Value, pose: &[(&str, f64)]| {
            let mut d = json!({"text": name, "font": "SF Pro Display", "weight": 800, "size": 92,
                "tracking": 0, "leading": 1.05, "color": "#FFFFFF", "align": "center",
                "italic": false, "strokeColor": "#101010", "stroke": 6});
            for (k, v) in members.as_object().unwrap() {
                d[k] = v.clone();
            }
            let (x, y) = (
                480.0 + 960.0 * (i % 2) as f64,
                90.0 + 215.0 * (i / 2) as f64,
            );
            let mut l = layer(&format!("t{i}"), "text", d, x, y, 1.0);
            l["compat"] = json!(2);
            for (path, v) in pose {
                set(&mut l, path, json!(v));
            }
            l
        };
        let clear = "#FFFFFF00";
        let wave = json!([{"id": "a", "mode": "wave", "unit": "characters", "shape": "square",
            "p": {"y": ch(json!(26)), "rotation": ch(json!(14)), "scaleX": ch(json!(130)),
                "tracking": ch(json!(10)), "speed": ch(json!(1)), "spread": ch(json!(20))}}]);
        let fade = json!([{"id": "a", "mode": "range", "unit": "characters", "shape": "square",
            "p": {"opacity": ch(json!(35)), "start": ch(json!(50)), "end": ch(json!(100))}}]);
        let half = json!({"stroke": 10, "color": "#FFFFFF80", "strokeColor": "#5A1E96"});
        let sheet = vec![
            cell(0, "Thin 3 px", json!({"stroke": 3}), &[]),
            cell(1, "Thick 18", json!({"stroke": 18}), &[]),
            cell(2, "Hollow 5", json!({"stroke": 5, "color": clear}), &[]),
            cell(3, "Hollow 16", json!({"stroke": 16, "color": clear}), &[]),
            cell(
                4,
                "Two lines\nWMAV&g",
                json!({"stroke": 12, "size": 80}),
                &[],
            ),
            cell(
                5,
                "Turned",
                json!({"stroke": 10}),
                &[("rotation", -9.0), ("scale.x", 150.0)],
            ),
            cell(6, "", json!({}), &[]),
            cell(7, "Wave text", json!({"stroke": 9, "animators": wave}), &[]),
            cell(8, "Half fill", half, &[]),
            cell(
                9,
                "Fading out",
                json!({"stroke": 9, "animators": fade}),
                &[],
            ),
        ];
        let sheet: Vec<Value> = sheet.into_iter().filter(|l| l["d"]["text"] != "").collect();
        let px = frame(&project(1920, 1080, 1.0, solid_fill("#E2703A"), sheet), 0.4);
        support::write_png(path.as_ref(), 1920, 1080, &support::opaque8(&px));
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}
