//! Geometry: arrow ends, curves and heads, hit testing, marquee and snapping.
use pm_storyboard::geometry::{
    self, ARROW_WIDTH, ArrowEnd, Axis, Corner, Guide, Hit, HitTest, MAX_REACH, Part, Port,
};
use pm_storyboard::kurbo::{Line, ParamCurve, PathSeg, Point, Rect, Vec2};
use pm_storyboard::{ArrowStyle, Document, End, Id, Op, Side};
use serde_json::{Value, json};

fn id(text: &str) -> Id {
    Id::parse(text).unwrap()
}

fn document(elements: Value) -> Document {
    let mut document = Document::new("Geometry");
    let adds: Vec<Value> = elements
        .as_array()
        .unwrap()
        .iter()
        .map(|e| json!({"op": "add", "element": e}))
        .collect();
    document
        .apply(&Op::list_from_value(Value::Array(adds)).unwrap())
        .unwrap();
    document
}

fn note(id: &str, x: f64, y: f64, w: f64, h: f64) -> Value {
    json!({"id": id, "type": "note", "x": x, "y": y, "w": w, "h": h, "text": id})
}

fn arrow(id: &str, from: Value, to: Value, style: &str) -> Value {
    json!({"id": id, "type": "arrow", "from": from, "to": to, "style": style})
}

fn ports(document: &Document, arrow: &str) -> (Port, Port) {
    let path = geometry::arrow_path(document, document.element(id(arrow)).unwrap()).unwrap();
    (path.from, path.to)
}

#[test]
fn auto_ends_take_the_sides_that_face_each_other() {
    let d = document(json!([
        note("A0000000", 0., 0., 200., 100.),
        note("B0000000", 400., 0., 200., 100.),
        note("C0000000", 0., 300., 200., 100.),
        note("D0000000", 500., 500., 100., 100.),
        arrow(
            "AB000000",
            json!({"element": "A0000000"}),
            json!({"element": "B0000000"}),
            "curved"
        ),
        arrow(
            "AC000000",
            json!({"element": "A0000000"}),
            json!({"element": "C0000000"}),
            "curved"
        ),
        arrow(
            "AD000000",
            json!({"element": "A0000000"}),
            json!({"element": "D0000000"}),
            "curved"
        ),
        arrow(
            "BA000000",
            json!({"element": "B0000000", "side": "top"}),
            json!({"element": "A0000000", "side": "top"}),
            "curved"
        ),
    ]));
    let (from, to) = ports(&d, "AB000000");
    assert_eq!(
        (from.side, from.point),
        (Some(Side::Right), Point::new(200., 50.))
    );
    assert_eq!(
        (to.side, to.point),
        (Some(Side::Left), Point::new(400., 50.))
    );
    let (from, to) = ports(&d, "AC000000");
    assert_eq!((from.side, to.side), (Some(Side::Bottom), Some(Side::Top)));
    assert_eq!(
        (from.point, to.point),
        (Point::new(100., 100.), Point::new(100., 300.))
    );
    // Diagonal: the ray between the centres leaves the wide A through its
    // bottom and the square D through its top.
    let (from, to) = ports(&d, "AD000000");
    assert_eq!((from.side, to.side), (Some(Side::Bottom), Some(Side::Top)));
    let (from, to) = ports(&d, "BA000000");
    assert_eq!(
        (from.point, to.point),
        (Point::new(500., 0.), Point::new(100., 0.))
    );
}

#[test]
fn curves_leave_perpendicular_to_their_sides_and_short_ones_stay_straight() {
    let d = document(json!([
        note("A0000000", 0., 0., 200., 100.),
        note("B0000000", 400., 200., 200., 100.),
        note("C0000000", 5000., 0., 200., 100.),
        arrow(
            "AB000000",
            json!({"element": "A0000000", "side": "right"}),
            json!({"element": "B0000000", "side": "left"}),
            "curved"
        ),
        arrow(
            "AC000000",
            json!({"element": "A0000000", "side": "right"}),
            json!({"element": "C0000000", "side": "left"}),
            "curved"
        ),
        arrow(
            "BS000000",
            json!({"element": "A0000000", "side": "right"}),
            json!({"element": "B0000000", "side": "left"}),
            "straight"
        ),
    ]));
    let path = geometry::arrow_path(&d, d.element(id("AB000000")).unwrap()).unwrap();
    let PathSeg::Cubic(c) = path.curve else {
        panic!("{:?}", path.curve)
    };
    let reach = Point::new(200., 50.).distance(Point::new(400., 250.)) / 2.;
    assert_eq!(c.p1, Point::new(200. + reach, 50.));
    assert_eq!(c.p2, Point::new(400. - reach, 250.));
    let path = geometry::arrow_path(&d, d.element(id("AC000000")).unwrap()).unwrap();
    let PathSeg::Cubic(c) = path.curve else {
        panic!()
    };
    assert_eq!(c.p1 - c.p0, Vec2::new(MAX_REACH, 0.));
    let path = geometry::arrow_path(&d, d.element(id("BS000000")).unwrap()).unwrap();
    assert!(matches!(path.curve, PathSeg::Line(_)));
}

#[test]
fn the_head_sits_on_the_tip_and_the_shaft_stops_at_its_base() {
    let d = document(json!([arrow(
        "F0000000",
        json!({"x": 0, "y": 0}),
        json!({"x": 100, "y": 0}),
        "straight"
    ),]));
    let path = geometry::arrow_path(&d, d.element(id("F0000000")).unwrap()).unwrap();
    assert!(matches!(path.curve, PathSeg::Line(_)));
    let length = geometry::head_length(ARROW_WIDTH);
    assert_eq!(path.head[0], Point::new(100., 0.));
    assert!((path.shaft.end().x - (100. - length)).abs() < 1e-6);
    let base = path.head[1].midpoint(path.head[2]);
    assert!(base.distance(path.shaft.end()) < 1e-6);
    assert!((path.head[1].y + path.head[2].y).abs() < 1e-9);
    assert!(geometry::head_length(8.) > geometry::head_length(2.));
    assert!(geometry::head_length(8.) < 4. * geometry::head_length(2.));
    assert_eq!(path.label, Point::new(50., 0.));
    let arrow = d.element(id("F0000000")).unwrap();
    assert_eq!(arrow.rect(), Rect::new(-1., -6., 101., 6.));
}

#[test]
fn a_curved_arrow_between_free_points_bows_to_the_left_of_its_way() {
    let d = document(json!([
        arrow(
            "R0000000",
            json!({"x": 0, "y": 0}),
            json!({"x": 400, "y": 0}),
            "curved"
        ),
        arrow(
            "L0000000",
            json!({"x": 400, "y": 0}),
            json!({"x": 0, "y": 0}),
            "curved"
        ),
        arrow(
            "F0000000",
            json!({"x": 0, "y": 0}),
            json!({"x": 4000, "y": 0}),
            "curved"
        ),
    ]));
    let path = |arrow: &str| geometry::arrow_path(&d, d.element(id(arrow)).unwrap()).unwrap();
    // Left to right it rises (y runs down): its handles stand a fifth of its
    // length off the line, and its middle three quarters of that.
    let rising = path("R0000000");
    let PathSeg::Cubic(c) = rising.curve else {
        panic!("{:?}", rising.curve)
    };
    assert_eq!((c.p0, c.p3), (Point::new(0., 0.), Point::new(400., 0.)));
    assert!((c.eval(0.5).y + 60.).abs() < 1e-9);
    assert!((rising.label.y + 60.).abs() < 0.5 && (rising.label.x - 200.).abs() < 0.5);
    // The other way it falls: always to the left of its way.
    assert!((path("L0000000").curve.eval(0.5).y - 60.).abs() < 1e-9);
    // A long one bows no more than half the longest reach.
    let PathSeg::Cubic(c) = path("F0000000").curve else {
        panic!()
    };
    assert_eq!(c.p1.y, -MAX_REACH / 2.);
    // The head still sits on the tip, its base where the shaft stops.
    assert_eq!(rising.head[0], Point::new(400., 0.));
    let base = rising.head[1].midpoint(rising.head[2]);
    assert!(base.distance(rising.shaft.end()) < 0.05);
    assert!(d.element(id("R0000000")).unwrap().y < -55.);
}

#[test]
fn a_head_can_be_drawn_longer_than_the_strokes_own() {
    let curve = PathSeg::Line(Line::new(Point::new(0., 0.), Point::new(100., 0.)));
    let (shaft, head) = geometry::shaft_and_head(&curve, 40.);
    assert_eq!(head[0], Point::new(100., 0.));
    assert!((shaft.end().x - 60.).abs() < 1e-6);
    assert!((head[1].y - 16.).abs() < 1e-9 && (head[2].y + 16.).abs() < 1e-9);
    let (shaft, head) = geometry::shaft_and_head(&curve, 150.);
    assert_eq!(shaft.end(), shaft.start());
    assert_eq!(head[0], Point::new(100., 0.));
}

#[test]
fn degenerate_arrows_stay_finite() {
    let d = document(json!([
        note("A0000000", 0., 0., 200., 100.),
        arrow(
            "Z0000000",
            json!({"x": 10, "y": 10}),
            json!({"x": 10, "y": 10}),
            "curved"
        ),
        arrow(
            "L0000000",
            json!({"element": "A0000000"}),
            json!({"element": "A0000000"}),
            "curved"
        ),
        arrow(
            "S0000000",
            json!({"element": "A0000000", "side": "left"}),
            json!({"element": "A0000000", "side": "left"}),
            "curved"
        ),
    ]));
    for arrow in ["Z0000000", "L0000000", "S0000000"] {
        let element = d.element(id(arrow)).unwrap();
        let path = geometry::arrow_path(&d, element).unwrap();
        let finite = |p: Point| p.x.is_finite() && p.y.is_finite();
        assert!(
            path.head.iter().all(|p| finite(*p)) && finite(path.label),
            "{arrow}"
        );
        assert!(
            [element.x, element.y, element.w, element.h]
                .iter()
                .all(|v| v.is_finite()),
            "{arrow}"
        );
    }
    // A loop from an element to itself leaves its right side and comes back to its top.
    let (from, to) = ports(&d, "L0000000");
    assert_eq!((from.side, to.side), (Some(Side::Right), Some(Side::Top)));
}

#[test]
fn ports_resolve_for_an_arrow_being_drawn() {
    let a = Rect::new(0., 0., 100., 100.);
    let (from, to) = geometry::resolve_ports(
        &End::element(id("A0000000")),
        Some(a),
        &End::point(50., -300.),
        None,
    );
    assert_eq!(
        (from.side, from.point),
        (Some(Side::Top), Point::new(50., 0.))
    );
    assert_eq!((to.side, to.point), (None, Point::new(50., -300.)));
    let path = geometry::arrow_path_between(from, to, ArrowStyle::Curved, ARROW_WIDTH);
    assert_eq!(path.curve.start(), Point::new(50., 0.));
}

fn hit(d: &Document, x: f64, y: f64, test: &HitTest<'_>) -> Option<(String, Part)> {
    geometry::hit_test(d, Point::new(x, y), test).map(|Hit { id, part }| (id.to_string(), part))
}

fn body(id: &str) -> Option<(String, Part)> {
    Some((id.to_string(), Part::Body))
}

#[test]
fn hit_testing_finds_the_front_element_and_the_part() {
    let d = document(json!([
        {"id": "F0000000", "type": "frame", "x": 0, "y": 0, "w": 1000, "h": 600, "title": "Scene"},
        {"id": "C0000000", "type": "note", "x": 100, "y": 100, "w": 200, "h": 200, "frame": "F0000000", "locked": true},
        {"id": "E0000000", "type": "shape", "x": 500, "y": 100, "w": 200, "h": 100, "shape": "ellipse"},
        {"id": "D0000000", "type": "shape", "x": 500, "y": 300, "w": 200, "h": 100, "shape": "diamond"},
        {"id": "K0000000", "type": "sketch", "x": 1200, "y": 0, "w": 100, "h": 100,
         "strokes": [{"points": [[0, 0, 0.5], [100, 100, 0.5]], "color": "#FFFFFF", "width": 4}]},
        arrow("R0000000", json!({"x": 1200, "y": 400}), json!({"x": 1600, "y": 400}), "straight"),
    ]));
    let test = HitTest::new(1.);
    assert_eq!(
        hit(&d, 150., 150., &test),
        body("C0000000"),
        "an element in a frame wins, locked or not"
    );
    assert_eq!(
        hit(&d, 900., 500., &test),
        body("F0000000"),
        "a frame's empty area hits it"
    );
    assert_eq!(
        hit(&d, 10., -10., &test),
        Some(("F0000000".into(), Part::Title))
    );
    assert_eq!(hit(&d, 10., -30., &test), None);
    assert_eq!(hit(&d, 600., 150., &test), body("E0000000"));
    assert_eq!(
        hit(&d, 505., 105., &test),
        body("F0000000"),
        "an ellipse's corner is outside it"
    );
    assert_eq!(hit(&d, 600., 305., &test), body("D0000000"));
    assert_eq!(
        hit(&d, 510., 310., &test),
        body("F0000000"),
        "a diamond's corner is outside it"
    );
    assert_eq!(
        hit(&d, 1250., 252. - 200., &test),
        body("K0000000"),
        "on the stroke"
    );
    assert_eq!(
        hit(&d, 1280., 20., &test),
        None,
        "inside a sketch's box, off its strokes"
    );
    assert_eq!(hit(&d, 1400., 404., &test), body("R0000000"));
    assert_eq!(hit(&d, 1400., 408.5, &test), None);
    // Tolerance is in screen points: zoomed out, the same screen distance reaches further.
    assert_eq!(hit(&d, 1400., 408.5, &HitTest::new(0.5)), body("R0000000"));
    let under: Vec<String> = geometry::hits(&d, Point::new(150., 150.), &test)
        .iter()
        .map(|h| h.id.to_string())
        .collect();
    assert_eq!(under, ["C0000000", "F0000000"]);
}

#[test]
fn selected_elements_show_corner_and_end_handles() {
    let d = document(json!([
        note("A0000000", 0., 0., 200., 100.),
        arrow(
            "R0000000",
            json!({"element": "A0000000", "side": "right"}),
            json!({"x": 400, "y": 50}),
            "curved"
        ),
    ]));
    let selected = [id("A0000000"), id("R0000000")];
    let test = HitTest::new(1.).with_selection(&selected);
    assert_eq!(
        hit(&d, 197., 96., &test),
        Some(("A0000000".into(), Part::Corner(Corner::BottomRight)))
    );
    assert_eq!(
        hit(&d, 3., 2., &test),
        Some(("A0000000".into(), Part::Corner(Corner::TopLeft)))
    );
    assert_eq!(
        hit(&d, 398., 51., &test),
        Some(("R0000000".into(), Part::End(ArrowEnd::To)))
    );
    // The arrow is in front, so its start handle wins over the note's edge.
    assert_eq!(
        hit(&d, 201., 50., &test),
        Some(("R0000000".into(), Part::End(ArrowEnd::From)))
    );
    assert_eq!(
        hit(&d, 197., 96., &HitTest::new(1.)),
        body("A0000000"),
        "no handles unless selected"
    );
    assert_eq!(
        geometry::corner_at(Rect::new(0., 0., 10., 10.), Point::new(9., 1.), 3.),
        Some(Corner::TopRight)
    );
}

#[test]
fn a_marquee_selects_what_it_fully_contains() {
    let d = document(json!([
        {"id": "F0000000", "type": "frame", "x": 0, "y": 0, "w": 500, "h": 500},
        {"id": "C0000000", "type": "note", "x": 100, "y": 100, "w": 100, "h": 100, "frame": "F0000000"},
        note("A0000000", 600., 0., 100., 100.),
        note("B0000000", 650., 50., 100., 100.),
        {"id": "L0000000", "type": "note", "x": 610, "y": 10, "w": 10, "h": 10, "locked": true},
    ]));
    let ids = |r: Rect| {
        geometry::elements_in(&d, r)
            .iter()
            .map(Id::to_string)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(Rect::new(-10., -10., 720., 520.)),
        ["F0000000", "A0000000"]
    );
    assert_eq!(ids(Rect::new(50., 50., 250., 250.)), ["C0000000"]);
    assert!(ids(Rect::new(590., -10., 700., 700.)).contains(&"A0000000".to_string()));
}

#[test]
fn moving_boxes_snap_to_edges_and_centres_with_guides() {
    let others = [
        Rect::new(0., 0., 100., 100.),
        Rect::new(300., 200., 400., 260.),
    ];
    // The left edge is 3 from the first box's right edge; the bottom 2 from the second's top.
    let snap = geometry::snap(Rect::new(103., 120., 203., 198.), &others, 5.);
    assert_eq!(snap.offset, Vec2::new(-3., 2.));
    assert_eq!(
        snap.guides,
        [
            Guide {
                axis: Axis::X,
                at: 100.,
                from: 0.,
                to: 200.
            },
            Guide {
                axis: Axis::Y,
                at: 200.,
                from: 100.,
                to: 400.
            },
        ]
    );
    // Centres line up too; beyond the threshold nothing snaps.
    let snap = geometry::snap(Rect::new(20., 300., 82., 340.), &others, 5.);
    assert_eq!(snap.offset, Vec2::new(-1., 0.));
    assert_eq!(
        snap.guides,
        [Guide {
            axis: Axis::X,
            at: 50.,
            from: 0.,
            to: 340.
        }]
    );
    assert_eq!(
        geometry::snap(Rect::new(500., 500., 600., 600.), &others, 5.).offset,
        Vec2::ZERO
    );
    let (rect, guides) = geometry::snap_resize(
        Rect::new(150., 150., 297., 236.),
        Corner::BottomRight,
        &others,
        5.,
    );
    assert_eq!(rect, Rect::new(150., 150., 300., 236.));
    assert_eq!(
        guides,
        [Guide {
            axis: Axis::X,
            at: 300.,
            from: 150.,
            to: 260.
        }]
    );
}

#[test]
fn a_free_place_is_the_nearest_spot_a_gutter_clear_of_the_work_there() {
    let d = document(json!([
        {"id": "F0000000", "type": "frame", "x": 0, "y": 0, "w": 1600, "h": 900},
        {"id": "C0000000", "type": "note", "x": 100, "y": 100, "w": 300, "h": 200, "frame": "F0000000"},
        note("A0000000", 1700., 0., 300., 200.),
        arrow("R0000000", json!({"element": "A0000000"}), json!({"x": 3000, "y": 1500}), "straight"),
    ]));
    let clear = Rect::new(0., 1200., 480., 1470.);
    assert_eq!(geometry::free_place(&d, clear, &[]), clear, "a clear spot stays");
    let crossed = Rect::new(2400., 600., 2880., 870.);
    assert_eq!(geometry::free_place(&d, crossed, &[]), crossed, "arrows pass over");
    // Over the frame's middle: the gutter under it, in the column asked
    // for (above is as near; under comes first).
    let middle = Rect::from_center_size((800., 450.), (480., 270.));
    let placed = geometry::free_place(&d, middle, &[]);
    assert_eq!(placed, Rect::new(560., 924., 1040., 1194.));
    assert_eq!(placed.y0 - 900., geometry::GUTTER);
    // That place spoken for, the next goes above the frame.
    let next = geometry::free_place(&d, middle, &[placed]);
    assert_eq!(next, Rect::new(560., -294., 1040., -24.));
    // Over the note's edge: the gutter beside it, in the row asked for.
    let by_note = geometry::free_place(&d, Rect::new(1900., 10., 2100., 110.), &[]);
    assert_eq!(by_note, Rect::new(2024., 10., 2224., 110.));
}

#[test]
fn snap_targets_leave_out_what_moves() {
    let d = document(json!([
        {"id": "F0000000", "type": "frame", "x": 0, "y": 0, "w": 500, "h": 500},
        {"id": "C0000000", "type": "note", "x": 100, "y": 100, "w": 100, "h": 100, "frame": "F0000000"},
        note("A0000000", 600., 0., 100., 100.),
        arrow("R0000000", json!({"element": "A0000000"}), json!({"x": 900, "y": 0}), "curved"),
    ]));
    assert_eq!(
        geometry::snap_targets(&d, &[id("F0000000")]),
        [Rect::new(600., 0., 700., 100.)]
    );
}
