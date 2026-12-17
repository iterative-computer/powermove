//! The perfect-freehand port against outlines perfect-freehand 1.2.3 itself
//! drew (tests/fixtures/freehand.json), and the compaction of stored strokes.
use pm_storyboard::freehand::{self, Options, Taper};
use pm_storyboard::kurbo::{Line, ParamCurveNearest, Point};
use serde_json::Value;

const REFERENCE: &str = include_str!("fixtures/freehand.json");

fn options(value: &Value) -> Options {
    let mut options = Options::default();
    let number = |key: &str| value.get(key).and_then(Value::as_f64);
    options.size = number("size").unwrap_or(options.size);
    options.thinning = number("thinning").unwrap_or(options.thinning);
    options.smoothing = number("smoothing").unwrap_or(options.smoothing);
    options.streamline = number("streamline").unwrap_or(options.streamline);
    options.simulate_pressure = value
        .get("simulatePressure")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    options.last = value.get("last").and_then(Value::as_bool).unwrap_or(false);
    for (key, end) in [("start", &mut options.start), ("end", &mut options.end)] {
        let Some(e) = value.get(key) else { continue };
        end.cap = e.get("cap").and_then(Value::as_bool).unwrap_or(true);
        end.taper = match e.get("taper") {
            Some(Value::Bool(true)) => Taper::Full,
            Some(Value::Number(n)) => Taper::Length(n.as_f64().unwrap()),
            _ => Taper::None,
        };
    }
    options
}

#[test]
fn outlines_match_perfect_freehand() {
    let cases: Vec<Value> = serde_json::from_str(REFERENCE).unwrap();
    assert_eq!(cases.len(), 7);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let points: Vec<[f64; 3]> = serde_json::from_value(case["points"].clone()).unwrap();
        let expected: Vec<[f64; 2]> = serde_json::from_value(case["outline"].clone()).unwrap();
        let outline = freehand::outline(&points, &options(&case["options"]));
        assert_eq!(outline.len(), expected.len(), "{name}: point count");
        for (i, (got, want)) in outline.iter().zip(&expected).enumerate() {
            let close = |a: f64, b: f64| (a - b).abs() <= 1e-9 * (1. + b.abs());
            assert!(
                close(got.x, want[0]) && close(got.y, want[1]),
                "{name}: point {i} is {got:?}, not {want:?}"
            );
        }
    }
}

#[test]
fn outlines_stay_finite_for_awkward_input() {
    let awkward: [&[[f64; 3]]; 5] = [
        &[],
        &[[0., 0., 0.5]; 6],
        &[[0., 0., -1.], [0., 0., -1.], [1e-9, 0., -1.]],
        &[[0., 0., 0.], [100., 0., 1.], [0., 0., 0.], [100., 0., 1.]],
        &[[1e6, -1e6, 0.5], [1e6 + 3., -1e6, 0.5]],
    ];
    for points in awkward {
        for options in [
            Options::default(),
            Options::live(3., points),
            Options::stored(3.),
        ] {
            let outline = freehand::outline(points, &options);
            assert!(
                outline.iter().all(|p| p.x.is_finite() && p.y.is_finite()),
                "{points:?}"
            );
        }
    }
    assert!(freehand::outline(&[], &Options::default()).is_empty());
}

#[test]
fn simplify_keeps_the_ends_and_the_corners() {
    let line: Vec<[f64; 3]> = (0..=100)
        .map(|i| [f64::from(i), 0.001 * f64::from(i % 2), 0.5])
        .collect();
    assert_eq!(
        freehand::simplify(&line, 4., 0.25),
        [[0., 0., 0.5], [100., 0., 0.5]]
    );
    let corner = [
        [0., 0., 0.5],
        [5., 0.1, 0.5],
        [10., 0., 0.6],
        [10., 5., 0.7],
        [10., 10., 0.8],
    ];
    assert_eq!(
        freehand::simplify(&corner, 4., 0.25),
        [[0., 0., 0.5], [10., 0., 0.6], [10., 10., 0.8]]
    );
    assert_eq!(freehand::simplify(&corner[..2], 4., 0.25), corner[..2]);
}

/// The farthest a point of either outline is from the other's edges.
fn distance_between(a: &[Point], b: &[Point]) -> f64 {
    let to = |p: Point, polygon: &[Point]| {
        (0..polygon.len())
            .map(|i| {
                Line::new(polygon[i], polygon[(i + 1) % polygon.len()])
                    .nearest(p, 1e-6)
                    .distance_sq
                    .sqrt()
            })
            .fold(f64::MAX, f64::min)
    };
    let one_way = |a: &[Point], b: &[Point]| a.iter().map(|p| to(*p, b)).fold(0., f64::max);
    one_way(a, b).max(one_way(b, a))
}

#[test]
fn a_baked_and_compacted_stroke_draws_like_the_live_one() {
    let mouse: Vec<[f64; 3]> = (0..240)
        .map(|i| f64::from(i) / 8.)
        .map(|t| [t * 9., (t / 2.).sin() * 40. + t, 0.5])
        .collect();
    let pen: Vec<[f64; 3]> = mouse
        .iter()
        .enumerate()
        .map(|(i, p)| [p[0], p[1], 0.3 + 0.002 * i as f64])
        .collect();
    for (live, simulated) in [(mouse, true), (pen, false)] {
        let options = Options::live(4., &live);
        assert_eq!(options.simulate_pressure, simulated);
        let stored = freehand::compact(&freehand::bake(&live, &options), 4.);
        assert!(
            stored.len() < live.len() / 3,
            "{} of {} points kept",
            stored.len(),
            live.len()
        );
        let rounded = |v: f64, scale: f64| ((v * scale) - (v * scale).round()).abs() < 1e-6;
        assert!(
            stored
                .iter()
                .all(|p| rounded(p[0], 100.) && rounded(p[1], 100.) && rounded(p[2], 1000.))
        );
        let drawn = freehand::outline(
            &live,
            &Options {
                last: true,
                ..options
            },
        );
        let kept = freehand::outline(&stored, &Options::stored(4.));
        let apart = distance_between(&drawn, &kept);
        assert!(
            apart < 0.5,
            "the stored stroke strays {apart} from the live one"
        );
    }
}

#[test]
fn a_compacted_stroke_keeps_the_width_its_pressure_gave_it() {
    let straight = |count: u32, pressure: fn(f64) -> f64| -> Vec<[f64; 3]> {
        (0..=count)
            .map(|i| f64::from(i) / f64::from(count))
            .map(|t| [t * 300., 20., pressure(t)])
            .collect()
    };
    let strokes = [
        (
            "pressed in the middle",
            vec![[0., 20., 0.2], [150., 20., 1.], [300., 20., 0.2]],
        ),
        (
            "pressed in the middle, finely sampled",
            straight(240, |t| 0.2 + 0.8 * (t * std::f64::consts::PI).sin()),
        ),
        (
            "pressed harder as it goes",
            straight(100, |t| 0.2 + 0.6 * t),
        ),
        ("a quick mouse line", straight(40, |_| 0.5)),
        ("a light tap", vec![[5., 5., 0.2]]),
    ];
    for (name, live) in strokes {
        let options = Options::live(4., &live);
        let stored = freehand::compact(&freehand::bake(&live, &options), 4.);
        let drawn = freehand::outline(
            &live,
            &Options {
                last: true,
                ..options
            },
        );
        let kept = freehand::outline(&stored, &Options::stored(4.));
        let apart = distance_between(&drawn, &kept);
        assert!(
            apart < 0.5,
            "{name}: the stored stroke ({} points) strays {apart} from the live one",
            stored.len()
        );
    }
}
