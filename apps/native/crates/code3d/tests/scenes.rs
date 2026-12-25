use pm_code3d::{Inputs, Knob, Scene, build};
use std::sync::Arc;

fn at(code: &str, time: f64) -> Scene {
    build(code, &Inputs { time, duration: 5., ..Inputs::default() }).unwrap_or_else(|e| panic!("{e}\n{code}"))
}
fn fails(code: &str) -> String {
    build(code, &Inputs::default()).expect_err(code).0
}
fn same(a: &Scene, b: &Scene) -> bool {
    a.parts.len() == b.parts.len()
        && a.parts.iter().zip(&b.parts).all(|(a, b)| a.geo == b.geo && a.colors == b.colors && a.places == b.places && a.faces == b.faces)
        && a.volumes.iter().zip(&b.volumes).all(|(a, b)| a.density == b.density && a.min == b.min)
}
/// Triangles that face away from their normals.
fn inside_out(s: &Scene) -> usize {
    s.parts.iter().flat_map(|p| p.geo.triangles.iter().map(move |t| (p, t))).filter(|(p, t)| {
        let [a, b, c] = t.map(|i| p.geo.positions[i as usize]);
        let (u, v): ([f32; 3], [f32; 3]) = (std::array::from_fn(|k| b[k] - a[k]), std::array::from_fn(|k| c[k] - a[k]));
        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        let m = t.iter().fold([0f32; 3], |s, i| std::array::from_fn(|k| s[k] + p.geo.normals[*i as usize][k]));
        n.iter().zip(m).map(|(a, b)| a * b).sum::<f32>() < -1e-9
    }).count()
}

#[test]
fn basic_shapes_have_their_size_and_face_out() {
    for (code, size) in [
        ("box(1, 2, 3)", [1., 2., 3.]),
        ("box([1, 2, 3], {r: .2})", [1., 2., 3.]),
        ("sphere(1)", [2., 2., 2.]),
        ("cyl(.5, 2)", [1., 2., 1.]),
        ("cone(.5, 2)", [1., 2., 1.]),
        ("torus(1, .25)", [2.5, 0.5, 2.5]),
        ("capsule(.25, 2)", [0.5, 2., 0.5]),
        ("lathe([[0, 0], [1, 0], [1, 1], [0, 1]])", [2., 1., 2.]),
        ("prism([[0, 0], [1, 0], [1, 1], [0, 1]], .5)", [1., 1., 0.5]),
        ("solid(p => length(p) - 1)", [2., 2., 2.]),
        ("lines((s, i) => [0, s, 0], {n: 1, r: .1})", [0.2, 1., 0.2]),
    ] {
        let s = at(code, 0.);
        let (lo, hi) = s.bounds().expect(code);
        for k in 0..3 {
            assert!((hi[k] - lo[k] - size[k]).abs() < 0.02, "{code}: {lo:?} {hi:?}");
        }
        assert!(!s.moves, "{code}");
        assert_eq!(inside_out(&s), 0, "{code}");
    }
}

#[test]
fn ready_made_pieces_build_and_repeat() {
    for code in [
        "fur(sphere(1), {n: 5000})",
        "grass({n: 3000})",
        "sea({n: 80})",
        "copies(box(1), i => swell(i, 0), {n: 3})",
        "rain({n: 500})",
        "splashes({n: 20})",
        "snow({n: 500})",
        "smoke({n: 24})",
        "fire({n: 24})",
        "cloud({n: 24})",
        "bolt([0, 3, 0], [0, 0, 0])",
        "cloth({n: 30})",
    ] {
        let s = at(code, 1.25);
        assert!(s.triangles() > 0 || s.volumes.iter().any(|v| v.density.iter().any(|d| *d > 0.)), "{code}");
        assert!(same(&s, &at(code, 1.25)), "{code}");
        assert!(s.parts.iter().all(|p| p.geo.positions.iter().flatten().all(|v| v.is_finite())), "{code}");
        assert!(s.parts.iter().all(|p| p.materials.len() <= 200 && p.faces.iter().all(|f| (*f as usize) < p.materials.len())));
        let sway = !code.starts_with("fur") && !code.starts_with("bolt");
        assert_eq!(s.moves, sway || code.starts_with("fur"), "{code}");
    }
}

#[test]
fn a_simulation_is_the_same_however_the_playhead_got_there() {
    let code = "s = sim(200, i => ({p: rnd3(i) * 2, v: [0, 0, 0]}), (me, i, all, dt) => {
        v = me.v + [0, -9.8, 0] * dt
        if (me.p.y < 0) { v = [v.x, abs(v.y) * .6, v.z] }
        return {p: me.p + v * dt, v}
    })
    copies(sphere(.05), i => s(i).p, {n: 200})";
    let fresh = |t| at(&format!("{code}\n// {t}"), t);
    let last = at(code, 2.5);
    for t in [0.3, 2.5, 1.7, 0., 1.7001] {
        assert!(same(&at(code, t), &fresh(t)), "at {t}");
    }
    assert!(same(&last, &at(code, 2.5)));
    assert!(!same(&last, &at(code, 0.3)));
}

#[test]
fn particles_can_see_each_other() {
    let code = "s = sim(60, i => ({p: rnd3(i), v: [0,0,0]}), (me, i, all, dt) => {
        push = sum(60, j => { d = me.p - all(j).p; l = length(d) + .001; return d / l * max(.3 - l, 0) * 40 })
        v = (me.v + push * dt) * .98
        return {p: me.p + v * dt, v}
    })
    copies(sphere(.1), i => s(i).p, {n: 60})";
    let near = |s: &Scene| {
        let p: Vec<_> = s.parts[0].places.iter().map(|(m, _)| [m[3], m[7], m[11]]).collect();
        let mut least = f32::MAX;
        for a in 0..p.len() {
            for b in 0..a {
                least = least.min((0..3).map(|k| (p[a][k] - p[b][k]).powi(2)).sum::<f32>());
            }
        }
        least
    };
    assert!(near(&at(code, 2.)) > near(&at(code, 0.)) * 2.);
}

#[test]
fn hairs_stay_where_they_grow_when_the_body_moves() {
    let code = "b = warp(sphere(1), p => p * [1 + .5 * sin(t * 2), 1, 1])
        lines((s, i) => { a = on(b, i); return a.p + a.n * s * .1 }, {n: 300, seg: 1, r: .002})";
    let (a, b) = (at(code, 0.5), at(code, 0.52));
    let far = a.parts.iter().zip(&b.parts).flat_map(|(a, b)| a.geo.positions.iter().zip(&b.geo.positions))
        .map(|(a, b)| (0..3).map(|k| (a[k] - b[k]).abs()).fold(0., f32::max)).fold(0., f32::max);
    assert!(far < 0.05, "a hair jumped {far}");
}

#[test]
fn choices_and_early_returns_work_for_each_point() {
    let s = at("f = x => { if (x < .25) return 1; y = 5; if (x > .75) { y = 2 } else if (x > .5) { y = 3 }; return y }
        surf((u, v) => [u, f(u), v], {n: [8, 1]})", 0.);
    let mut got: Vec<_> = s.parts[0].geo.positions.iter().take(9).map(|p| p[1]).collect();
    got.dedup();
    assert_eq!(got, [1., 5., 3., 2.]);
}

#[test]
fn controls_are_listed_and_obeyed() {
    let code = "size = 2\ntint = #f00\nk = 1\nk = k + 1\nbox(size, {color: tint})";
    let s = at(code, 0.);
    assert_eq!(s.knobs, [("size".into(), Knob::Number(2.)), ("tint".into(), Knob::Color("#f00".into()))]);
    let mut inputs = Inputs::default();
    inputs.knobs.insert("size".into(), Knob::Number(3.));
    let s = build(code, &inputs).unwrap();
    assert_eq!(s.bounds().unwrap().1, [1.5; 3]);
    assert!(!s.moves);
    // A control that moves is read at each step of a simulation.
    let code = "wind = 0\ns = sim(1, i => [0, 0, 0], (p, i, all, dt) => p + [wind * dt, 0, 0])\ncopies(box(.1), i => s(i), {n: 1})";
    let mut inputs = Inputs { time: 2., moving: vec!["wind".into()], ..Inputs::default() };
    inputs.knobs.insert("wind".into(), Knob::Number(2.));
    inputs.track = Some(Arc::new(|_, t| Some(Knob::Number(t))));
    let x = build(code, &inputs).unwrap().parts[0].places[0].0[3];
    assert!((x - 2.).abs() < 0.03, "{x}");
}

#[test]
fn colours_and_surfaces_vary() {
    let s = at("sphere(1, {color: p => p.y > 0 ? #fff : #000, rough: p => p.x * .5 + .5})", 0.);
    assert!(s.parts[0].colors.contains(&[1.; 3]) && s.parts[0].colors.contains(&[0.; 3]));
    assert!(s.parts[0].materials.len() > 5);
    let s = at("copies(sphere(1), i => ({at: [i, 0, 0], color: hsv(i / 9, 1, 1)}), {n: 9, mat: \"gold\"})", 0.);
    assert_eq!(s.parts[0].materials.len(), 9);
    assert_eq!(s.parts[0].materials[0].unwrap().metal, 1.);
    assert_eq!(s.parts[0].geo.triangles.len() * 9, s.triangles());
    assert!(at("sphere(1)", 0.).parts[0].materials[0].is_none());
}

#[test]
fn mistakes_say_what_to_do() {
    for (code, words) in [
        ("spher(1)", "did you mean sphere"),
        ("\n\nbox(1, {colr: #fff})", "line 3: Unknown option colr"),
        ("fur(sphere(1), {length: 2})", "Unknown option length; use n, len"),
        ("random()", "rnd(i)"),
        ("copies(box(1), i => ({pose: [0,0,0]}))", "not pose"),
        ("surf((u, v) => { for (i of 0..u) {}; return [u, 0, v] })", "same for every point"),
        ("lines((s, i) => box(1), {n: 3})", "make it before"),
        ("for (i of 0..1e9) {}", "Too much work"),
        ("f = () => f()\nf()", "too deeply"),
        ("box(1", "line 1"),
        ("layer(\"Cap\")", "No 3D model layer is named Cap"),
        ("import x from 'y'", "line 1"),
        ("k = t * 2\ns = sim(1, i => [0,0,0], p => p + k)", "read t inside"),
    ] {
        let e = fails(code);
        assert!(e.contains(words), "{code}\n  gave: {e}");
    }
}

#[test]
fn values_can_be_written_back_into_the_code() {
    let code = "a = 1.5\nb = -2 // two\nc = #abc; d = '#ff0000'\nbox(a, {color: c})\ncopies(layer(\"Cap\"), i => [i, 0, 0])";
    let set = |v: &[(&str, &str)]| pm_code3d::with_knobs(code, &v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>());
    let out = set(&[("a", "3"), ("b", "0.25"), ("c", "#112233"), ("d", "#00ff00")]);
    assert_eq!(out, code.replace("1.5", "3").replace("-2 //", "0.25 //").replace("#abc", "#112233").replace("'#ff0000'", "#00ff00"));
    assert_eq!(pm_code3d::knobs(code).unwrap()[1].1, Knob::Number(-2.));
    assert_eq!(pm_code3d::layers(code), ["Cap"]);
}

#[test]
fn an_empty_shape_leaves_a_note() {
    assert!(at("solid(p => 1)", 0.).log[0].contains("negative inside"));
    assert!(at("volume(p => 0)", 0.).log[0].contains("empty"));
}

/// Speed on this machine; run with `--release -- --ignored --nocapture`.
#[test]
#[ignore = "prints timings"]
fn speed() {
    for code in [
        "fur(sphere(1))", "grass({})", "sea({})", "rain({})", "snow({})", "smoke({})", "fire({})", "cloud({})",
        "solid(p => smin(length(p) - 1, length(p - [1, .5, 0]) - .6, .3) + .05 * fbm(p * 4 + t), {n: 128})",
        "s = sim(20000, i => ({p: rnd3(i), v: [0,0,0]}), (me, i, all, dt) => { v = me.v + curl(me.p) * dt; return {p: me.p + v * dt, v} })\ncopies(sphere(.01, {n: 6}), i => s(i).p, {n: 20000})",
    ] {
        at(code, 0.5);
        let start = std::time::Instant::now();
        let s = at(code, 1.);
        println!("{:>7.1} ms {:>8} tris  {}", start.elapsed().as_secs_f64() * 1e3, s.triangles(), &code[..code.len().min(60)]);
    }
}

#[test]
fn a_painted_sky_is_seen_in_the_right_direction() {
    let s = at("sky(d => d.y > .9 ? #ffffff : d.x > .9 ? [4, 0, 0] : #000000)", 0.);
    let sky = s.sky.expect("a sky");
    let pixel = |x: f32, y: f32| sky.pixels[(y * sky.height as f32) as usize * sky.width + (x * sky.width as f32) as usize];
    // +x is a quarter of the way around from +z, and rows start straight up.
    assert_eq!(pixel(0.5, 0.01), [1.; 3]);
    assert!(pixel(0.25, 0.5)[0] > 20. && pixel(0.25, 0.5)[1] == 0., "{:?}", pixel(0.25, 0.5));
    assert_eq!(pixel(0.75, 0.5), [0.; 3]);
    assert!(!s.moves && s.parts.is_empty());
    let s = at("cover = .6\nsky(skies({cover, sun: [30, 20], stars: 1}))\nsphere(1)", 1.);
    assert!(s.sky.is_some() && s.moves && s.parts.len() == 1);
    assert!(s.sky.unwrap().pixels.iter().flatten().all(|v| v.is_finite() && *v >= 0.));
    assert!(pm_code3d::paints_sky("f = () => { sky(#fff) }\nf()") && !pm_code3d::paints_sky("box(1)"));
    assert!(fails("sky()").contains("d => colour"));
}
#[test]
fn copies_of_round_shapes_stay_light_unless_their_sides_were_chosen() {
    let light = at("copies(sphere(1), i => ({at: [i, 0, 0], size: .1}), {n: 4000})", 0.);
    assert!(light.triangles() < 1_600_000, "{}", light.triangles());
    assert!(at("copies(sphere(1), i => [i, 0, 0], {n: 20})", 0.).parts[0].geo.triangles.len() > 8000);
    assert!(fails("copies(sphere(1, {n: 96}), i => [i, 0, 0], {n: 4000})").contains("lower n"));
}
#[test]
fn fields_after_an_arrow_need_no_brackets() {
    let a = at("copies(box(1), i => {at: [i, 0, 0], size: .1}, {n: 9})", 0.);
    let b = at("copies(box(1), i => ({at: [i, 0, 0], size: .1}), {n: 9})", 0.);
    assert!(same(&a, &b));
}

#[test]
fn every_cell_of_a_volume_holds_its_own_place() {
    for (n, lo, hi) in [(64, [-7., 0.08, -4.], [7., 10., 4.]), (120, [-2., 0., -2.], [8., 4., 2.]), (90, [-1.; 3], [1.; 3])] {
        let s = at(&format!("volume(p => 100 + p.x + 0.01 * p.y + 0.0001 * p.z, {{n: {n}, box: [{lo:?}, {hi:?}]}})"), 0.);
        let v = &s.volumes[0];
        let [nx, ny, nz] = v.dims;
        assert_eq!(v.density.len(), nx * ny * nz);
        for (k, d) in v.density.iter().enumerate() {
            let i = [k % nx, k / nx % ny, k / nx / ny];
            let p: [f32; 3] = std::array::from_fn(|a| v.min[a] + (v.max[a] - v.min[a]) * (i[a] as f32 + 0.5) / v.dims[a] as f32);
            let want = 100. + p[0] + 0.01 * p[1] + 0.0001 * p[2];
            assert!((d - want).abs() < 2e-4, "{n} {:?} {i:?}: {d} {want}", v.dims);
        }
    }
}

#[test]
fn a_functions_last_value_is_its_answer() {
    assert!(same(&at("solid(p => { d = length(p)\n d - 1 })", 0.), &at("solid(p => length(p) - 1)", 0.)));
}
#[test]
fn ready_made_pieces_take_the_options_every_shape_has() {
    assert_eq!(at("bolt([0,2,0],[0,0,0],{hide:1})\nbox(1)", 0.).parts.len(), 1);
    for code in ["cloth({at: [5, 0, 0], rough: .1})", "snow({n: 50, at: [100, 0, 0]})"] {
        let (a, b) = (at(code, 0.), at(&code.replace("[5, 0, 0]", "[0, 0, 0]").replace("[100, 0, 0]", "[0, 0, 0]"), 0.));
        let shift = a.bounds().unwrap().0[0] - b.bounds().unwrap().0[0];
        assert!((shift - 5.).abs() < 1e-3 || (shift - 100.).abs() < 1e-3, "{code}: {shift}");
    }
    assert!(fails("cloth({colour: #f00})").contains("Unknown option colour"));
}
#[test]
fn the_sea_reaches_the_horizon_but_the_camera_frames_the_near_part() {
    let s = at("sea({w: 20, n: 200})", 1.);
    let (lo, hi) = s.bounds().unwrap();
    assert!(hi[0] - lo[0] > 400., "{lo:?} {hi:?}");
    assert_eq!(s.field(), Some(20.));
    assert_eq!(inside_out(&s), 0);
}

#[test]
fn options_given_in_two_parts_all_count() {
    assert!(same(&at("box(1, {r: .1}, {rot: [0, t, 0], mat: 'gold'})", 1.), &at("box(1, {r: .1, rot: [0, t, 0], mat: 'gold'})", 1.)));
    assert!(fails("sphere(1, 2, {n: 9}, 5)").contains("options"));
}

#[test]
fn a_colour_given_for_an_amount_is_how_bright_it_is() {
    let made = at("sphere(1,{sheen:#80ff00})\nsnow({n:10,wind:2})", 0.);
    assert_eq!(made.parts[0].materials[0].as_ref().unwrap().sheen, 1.);
}

#[test]
fn if_may_be_a_value() {
    let made = at("box(if(t < 1, 2, 4), 1, 1)", 2.);
    assert!(made.parts[0].geo.positions.iter().any(|p| p[0] == 2.));
}
#[test]
fn smoke_scatters_enough_to_look_its_colour() {
    let grey = |glow: f32| at(&format!("volume(p=>1,{{box:[[-1,-1,-1],[1,1,1]],n:8,color:#8d8d8d,glow:{glow}}})"), 0.).volumes[0].color[0][0];
    assert!((0.7..0.85).contains(&grey(0.)), "{}", grey(0.));
    assert!((0.25..0.28).contains(&grey(1.)), "{}", grey(1.));
}
#[test]
fn a_helper_with_its_own_names_works_inside_a_choice() {
    let s = at("half = a => {\n q = a * 2\n return q / 4 }\ncopies(box(1), i => {\n y = 0\n if (rnd(i) < .5) { f = half(i)\n y = y + f }\n return {at: [i * 2, y, 0]} }, {n: 8})", 0.);
    let ys: Vec<f32> = s.parts[0].places.iter().map(|(m, _)| m[7]).collect();
    assert!(ys.iter().enumerate().all(|(i, y)| *y == 0. || (*y - i as f32 / 2.).abs() < 1e-5), "{ys:?}");
    assert!(ys.iter().any(|y| *y > 0.));
}
#[test]
fn a_shapes_options_may_be_set_afterwards() {
    let s = at("b = box(1)\nb.at = [3, 0, 0]\nb.metal = 1\nsphere(1)", 0.);
    let x = |k: usize| s.parts[k].geo.positions.iter().map(|p| p[0]).fold(0., f32::max);
    assert_eq!((x(0), x(1)), (3.5, 1.));
    assert_eq!(s.parts[0].materials[0].map(|m| m.metal), Some(1.));
    assert!(fails("b = box(1)\nb.color = p => p").contains("among the shape's options"));
}
#[test]
fn trying_out_endless_work_gives_up() {
    let code = "s = sim(2000, i => ({p: rnd3(i)}), (me, i, all, dt) => ({p: me.p + sum(2000, j => all(j).p - me.p) * dt * .001}), {dt: 1/600})\ncopies(box(1), i => s(i).p, {n: 2000})";
    let until = Some(std::time::Instant::now() + std::time::Duration::from_millis(300));
    let said = build(code, &Inputs { time: 60., until, ..Inputs::default() }).expect_err("too slow").0;
    assert!(said.contains("too long"), "{said}");
}
#[test]
fn a_flames_glow_may_change_from_place_to_place() {
    let flame = at("volume(p => 1, {box: [[0, 0, 0], [1, 1, 1]], n: 8, color: #000000, glow: p => p.y < .5 ? #ff8000 * 3 : #ff0000})", 0.);
    let v = &flame.volumes[0];
    assert!(v.glow > 1., "{}", v.glow);
    let (low, high) = (v.color[0], v.color[v.color.len() - 1]);
    assert!(low[0] > high[0] && low[1] > 0. && high[1] == 0., "{low:?} {high:?}");
    // Smoke that glows a little keeps its own colour.
    let smoke = at("volume(p => 1, {box: 1, n: 8, color: #8b8d92, glow: p => #201008})", 0.);
    assert!(smoke.volumes[0].glow < 0.2 && smoke.volumes[0].color.len() == 1);
}
#[test]
fn a_tree_is_light_enough_to_copy_into_a_forest() {
    let s = at("copies(pine({n: 500}), i => ({at: [i % 50 * 4, 0, floor(i / 50) * 4]}), {n: 1500})\ntree({h: 5, at: [0, 0, 9]})", 1.);
    assert_eq!(s.parts[0].places.len(), 1500);
    let (lo, hi) = s.parts[1].geo.positions.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[1]), b.max(p[1])));
    assert!(lo > -0.2 && (4.5..6.).contains(&hi), "{lo} {hi}");
}

/// A full HD picture shows each texel of the sky some pixels wide, so a sun
/// that ends within one is a stack of blocks.
#[test]
fn the_sun_fades_over_several_texels() {
    let s = at("sky(skies({sun: [0, 0]}))\nsphere(1)", 0.);
    let sky = s.sky.unwrap();
    // Straight ahead is column 0, halfway down; the row above the horizon.
    let row = (sky.height / 2 - 1) * sky.width;
    let light: Vec<f32> = (0..24).map(|x| sky.pixels[row + x][1]).collect();
    assert!(light[0] > 20., "{light:?}");
    for pair in light.windows(2) {
        assert!(pair[0] / pair[1] < 8., "{light:?}");
    }
}

#[test]
fn an_empty_list_says_so() {
    for (code, says) in [
        ("a = []\ncopies(box(1), i => [a[i], 0, 0], {n: 3})", "empty"),
        ("box(min())", "min needs"),
        ("box(max())", "max needs"),
    ] {
        assert!(fails(code).contains(says), "{code}: {}", fails(code));
    }
}

#[test]
fn a_list_cannot_grow_until_the_memory_is_gone() {
    for grow in ["a = [...a, ...a]", "a = a.concat(a)"] {
        let e = fails(&format!("a = [1, 2]\nfor (let i = 0; i < 40; i++) {{ {grow} }}\nbox(1)"));
        assert!(e.contains("at most") || e.contains("Too much work"), "{grow}: {e}");
    }
    // Ordinary lists are far from either limit.
    at("a = []\nfor (let i = 0; i < 5000; i++) { a.push([i, 0, 0]) }\ncopies(box(1), i => a[i], {n: 5000})", 0.);
}

#[test]
fn a_scene_says_when_it_depends_on_how_long_its_layer_is() {
    assert!(!at("box(1)", 0.).lasts);
    let s = at("box(dur, 1, 1)", 0.);
    assert!(s.lasts && !s.moves);
}

#[test]
fn a_sim_chosen_by_the_time_keeps_its_own_steps() {
    // The same place in the code is one sim early on and another later.
    let code = "far = t > 1 ? 100 : 1
        s = sim(3, i => [far, 0, 0], p => p + [far, 0, 0], {dt: .5})
        copies(box(1), i => s(i), {n: 3})";
    let fresh = |t| at(&format!("{code}\n// {t}"), t);
    for t in [1., 1.5, 0.5, 2.] {
        assert!(same(&at(code, t), &fresh(t)), "at {t}");
    }
}

#[test]
fn a_look_keeps_its_own_program_and_the_place_it_was_made_for() {
    let part = |code: &str| pm_code3d::build(code, &Default::default()).unwrap_or_else(|e| panic!("{code}: {e}")).parts.remove(0);
    // A point after ? belongs to the number, as in JavaScript.
    let p = part("warp(box(2,2,2,{color:p=>p.x>0?.5:1,rough:p=>p.y,shade:s=>s.color*(s.light>.5?1:.4)}),p=>[p.x*3,p.y,p.z])");
    let look = p.look.expect("a look");
    assert_eq!(look.paints, [("color", 3), ("rough", 1)]);
    assert!(look.paint.is_some() && look.shade.is_some());
    // Bent after it was painted, so the pattern still sees the box.
    let widest = |g: &pm_code3d::Geo| g.positions.iter().map(|p| p[0]).fold(0f32, f32::max);
    assert!((widest(&p.geo) - 3.).abs() < 1e-3 && (widest(&p.rest.expect("its corners")) - 1.).abs() < 1e-3);
    // A plain colour needs none; reading a table is left to the corners.
    assert!(part("sphere(1,{color:#f00})").look.is_none());
    let error = pm_code3d::build("sphere(1,{shade:5})", &Default::default()).unwrap_err().to_string();
    assert!(error.contains("shade is a function"), "{error}");
}

#[test]
fn a_moving_picture_takes_coarser_shapes() {
    let get = |code: &str, light| build(code, &Inputs { time: 1., duration: 5., light, ..Inputs::default() }).unwrap();
    // The sea keeps its extent and its colour, on a small part of the triangles.
    let sea = "surf((u,v)=>[u*20-10,sin(u*9+t)*cos(v*7)*.5,v*20-10],{n:[640,960],color:p=>mix(#123,#eef,p.y+.5)})";
    let (full, light) = (get(sea, false), get(sea, true));
    assert!(full.heavy && light.heavy);
    assert_eq!(full.triangles(), 640 * 960 * 2);
    assert!((40_000..=48_000).contains(&light.triangles()), "{}", light.triangles());
    let ((a, b), (c, d)) = (full.bounds().unwrap(), light.bounds().unwrap());
    assert!((0..3).all(|k| (a[k] - c[k]).abs() < 0.01 && (b[k] - d[k]).abs() < 0.01), "{a:?} {c:?} {b:?} {d:?}");
    // What is light already stays as it is.
    for code in ["sphere(1)", "surf((u,v)=>[u,sin(u+t),v])", "copies(box(1),i=>({at:[i*2,0,0]}),{n:50})"] {
        let (full, light) = (get(code, false), get(code, true));
        assert!(!full.heavy && !light.heavy && same(&full, &light), "{code}");
    }
}

#[test]
fn things_strewn_over_a_fine_surface_stay_where_they_are() {
    let code = "g=surf((u,v)=>[u*20-10,sin(u*9+t)*.5,v*20-10],{n:600})\ncopies(box(.1),i=>{ s=on(g,i); return {at:s.p,dir:s.n} },{n:40})";
    let get = |light| build(code, &Inputs { time: 1., duration: 5., light, ..Inputs::default() }).unwrap();
    // The second time it is known not to be made coarser from the start.
    for _ in 0..2 {
        let (full, light) = (get(false), get(true));
        assert!(!full.heavy && !light.heavy);
        assert!(same(&full, &light));
    }
}

#[test]
fn only_a_moving_sky_is_painted_smaller() {
    let get = |code: &str, light| build(code, &Inputs { time: 1., duration: 5., light, ..Inputs::default() }).unwrap();
    let moving = "sky(d=>[.4+.2*sin(d.x*3+t),.5,.6])";
    let (full, light) = (get(moving, false), get(moving, true));
    assert!(full.heavy && light.heavy);
    let mean = |s: &Scene| s.sky.as_ref().map(|s| s.pixels.iter().map(|p| p[0]).sum::<f32>() / s.pixels.len() as f32).unwrap();
    assert_eq!(light.sky.as_ref().unwrap().width * 2, full.sky.as_ref().unwrap().width);
    assert!((mean(&full) - mean(&light)).abs() < 1e-3);
    let still = "sky(d=>[.4+.2*sin(d.x*3),.5,.6])\nbox(1+t)";
    let (full, light) = (get(still, false), get(still, true));
    assert!(!light.heavy);
    assert_eq!(full.sky.as_ref().unwrap().pixels, light.sky.as_ref().unwrap().pixels);
}
