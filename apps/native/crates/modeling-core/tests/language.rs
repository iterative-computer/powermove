//! The modelling language, checked against sizes and volumes worked out by hand.
use pm_modeling_core::dsl::{BuiltScene, build, eval_dsl_at};
use std::f64::consts::PI;

fn scene(src: &str) -> BuiltScene {
    eval_dsl_at(src, true).unwrap_or_else(|e| panic!("{src}\n{}", e.describe(src)))
}

fn volume(src: &str) -> f64 {
    scene(src).parts.iter().map(|p| p.volume * (p.transform.scale.x * p.transform.scale.y * p.transform.scale.z).abs()).sum()
}

fn bounds(src: &str) -> [f64; 6] {
    let b = scene(src).world_bounds();
    [b.min.x, b.min.y, b.min.z, b.max.x, b.max.y, b.max.z]
}

#[track_caller]
fn near(a: f64, b: f64) {
    assert!((a - b).abs() <= 1e-6 * b.abs().max(1.0), "{a} is not {b}");
}

#[track_caller]
fn near_all(a: [f64; 6], b: [f64; 6]) {
    a.iter().zip(b).for_each(|(a, b)| near(*a, b));
}

/// Area of a regular polygon with `n` corners on a circle.
fn disc(r: f64, n: f64) -> f64 {
    0.5 * n * r * r * (2.0 * PI / n).sin()
}

#[track_caller]
fn fails(src: &str, with: &str) {
    match eval_dsl_at(src, false) {
        Ok(_) => panic!("{src} should fail"),
        Err(e) => {
            let text = e.describe(src);
            assert!(text.contains(with), "{text:?} does not contain {with:?}");
        }
    }
}

#[test]
fn operators_go_left_to_right_and_brackets_group() {
    near(volume("B(4)-B(2)"), 56.0);
    near(volume("B(4)-B(2)+B(1)"), 57.0);
    near(volume("B(4)-(B(2)-B(1))"), 57.0);
    near(volume("B(4)&B(2,8,2)"), 16.0);
    near(volume("B(4)\n -B(2)\n +B(1)"), 57.0);
    near(volume("a=B(2)-B(1)\nB(4)-a"), 57.0);
    near(volume("D post(h)=B(1,h,1)~\npost(3)@5,,\nB(1)-B(.5)"), 3.875);
}

#[test]
fn cuts_reach_through_when_their_length_is_left_out() {
    let want = 4.0 * (100.0 - disc(1.0, 32.0));
    near(volume("B(10,4,10)-C(1,0)"), want);
    near(volume("B(10,4,10)-C(1)"), want);
    near(volume("B(10,10,4)-Cz(1)"), want);
    near(volume("B(4,10,10)-Cx(1)"), want);
    fails("C(1)", "length");
}

#[test]
fn placements_put_shapes_where_they_say() {
    near_all(bounds("B(2)@5"), [-1.0, 4.0, -1.0, 1.0, 6.0, 1.0]);
    near_all(bounds("B(2)@3,,7"), [2.0, -1.0, 6.0, 4.0, 1.0, 8.0]);
    near_all(bounds("B(2)~"), [-1.0, 0.0, -1.0, 1.0, 2.0, 1.0]);
    near_all(bounds("B(2)~5"), [-1.0, 5.0, -1.0, 1.0, 7.0, 1.0]);
    near_all(bounds("B(2,4,6)rx(90)"), [-1.0, -3.0, -2.0, 1.0, 3.0, 2.0]);
    near_all(bounds("a: B(4,1,4)~\nB(1)on(a)"), [-2.0, 0.0, -2.0, 2.0, 2.0, 2.0]);
    near_all(bounds("B(1)rep(3,2)"), [-0.5, -0.5, -0.5, 4.5, 0.5, 0.5]);
    near_all(bounds("B(1)@3,,2 mir(xz)"), [-3.5, -0.5, -2.5, 3.5, 0.5, 2.5]);
    assert_eq!(scene("B(1)@3,,2 mir(xz)").parts.len(), 4);
    assert_eq!(scene("B(1)rad(6,5)").parts.len(), 6);
}

#[test]
fn mirrored_copies_are_true_reflections() {
    // A wedge leaning to +x must lean to -x on the other side.
    let s = scene("P([0,0,3,0,0,1],1)@1,, mir(x)");
    near_all(
        { let b = s.world_bounds(); [b.min.x, b.min.y, b.min.z, b.max.x, b.max.y, b.max.z] },
        [-4.0, -0.5, -1.0, 4.0, 0.5, 0.0],
    );
    s.parts.iter().for_each(|p| near(p.volume, 1.5));
    near(volume("B(20,1,20)-P([0,0,3,0,0,1],9)@1,, mir(xz)"), 400.0 - 6.0);
}

#[test]
fn lists_run_over_ranges() {
    near(volume("P([cos(a),sin(a) for a in 0..360 by 10],2)"), 2.0 * disc(1.0, 36.0));
    near(volume("P(PO([1,a for a in 0..360 by 10]),2)"), 2.0 * disc(1.0, 36.0));
    assert_eq!(scene("for i in 0..3 { B(1)@i*3,, }").parts.len(), 3);
    assert_eq!(scene("for i in 0..=3 { B(1)@i*3,, }").parts.len(), 4);
    near(volume("D f(t)=t^2\nB(f(3),1,1)"), 9.0);
}

#[test]
fn gears_and_threads_are_sound_at_any_size() {
    for (teeth, module) in [(8, 1.0), (12, 0.3), (17, 2.0), (40, 0.01), (43, 1.0), (120, 1.0), (400, 1.0)] {
        let s = scene(&format!("G({teeth},{module},{module},{module})"));
        assert_eq!(s.parts[0].genus, 1);
        let outer = (teeth + 2) as f64 * module * 0.5;
        let size = s.world_bounds().extent();
        assert!((size.x * 0.5 - outer).abs() < 0.02 * outer, "{teeth} teeth reach {} not {outer}", size.x * 0.5);
    }
    for (r, pitch, len) in [(0.5f64, 0.2f64, 1.0), (4.0, 0.7, 20.0), (4.0, 1.25, 16.0), (4.0, 1.0, 0.5), (0.003, 0.0005, 0.01)] {
        let s = scene(&format!("TH({r},{pitch},{len})"));
        let v = s.parts[0].volume;
        let (root, crest) = (PI * (r - 0.6134 * pitch).powi(2) * len, PI * r * r * len);
        assert!(v > root * 0.98 && v < crest, "{v} is outside {root}..{crest}");
        near(s.world_bounds().extent().y, len);
    }
}

#[test]
fn shells_keep_an_even_wall() {
    near(volume("B(10)shell(1)"), 1000.0 - 512.0);
    near(volume("B(10)shell(1,1)"), 1000.0 - 8.0 * 9.0 * 8.0);
    near_all(bounds("B(10,4,6)shell(1,1)"), [-5.0, -2.0, -3.0, 5.0, 2.0, 3.0]);
}

#[test]
fn plates_cut_holes_that_overlap_or_leave_the_edge() {
    let two = |d: f64| volume(&format!("P(rect(20,10),2,hole(-{d},0,2)+hole({d},0,2))"));
    near(two(4.0), 2.0 * (200.0 - 2.0 * disc(2.0, 32.0)));
    let joined = two(1.0);
    assert!(joined > two(4.0) && joined < 2.0 * (200.0 - disc(2.0, 32.0)));
    // Half of a hole on the edge, none of one outside.
    near(volume("P(rect(20,10),2,hole(10,0,2))"), 2.0 * (200.0 - 0.5 * disc(2.0, 32.0)));
    near(volume("P(rect(20,10),2,hole(30,0,2))"), 400.0);
    near(volume("P(rect(20,10),2,hole(0,0,3)+hole(0,0,2))"), 2.0 * (200.0 - disc(3.0, 32.0)));
    let s = eval_dsl_at("P(rect(100,100),1,HG(20,20,4,4,1))", false).ok().unwrap();
    assert_eq!((s.parts.len(), s.parts[0].genus), (1, 400));
}

#[test]
fn materials_start_from_a_preset() {
    let s = scene("M red paint #c33 r.4\nB(1):red\nB(1)@3,,:steel");
    assert_eq!(s.materials[s.parts[0].material_idx].roughness, 0.4);
    assert_eq!(s.materials[s.parts[0].material_idx].clearcoat, 0.79999995);
    assert_eq!(s.materials[s.parts[1].material_idx].metallic, 1.0);
}

#[test]
fn errors_say_where_and_why() {
    fails("B(1)\nC(1,2)\nQ(3)", "3:1: unknown shape");
    fails("B(1)@a,,", "1:6: ");
    fails("B(1) - B(3)", "nothing is left");
    fails("P([0,0,1,1,1,0,0,1],1)", "crosses itself");
    fails("B(1", "at the end of the line");
    fails("for i in 0..9999999 { B(1) }", "1024");
}

#[test]
fn likely_mistakes_come_with_a_warning() {
    let warned = |src: &str| -> Vec<String> { scene(src).warnings.iter().map(|w| w.describe(src)).collect() };
    let w = warned("B(4)-C(.2,3)@9,,-C(.3,0)");
    assert_eq!(w.len(), 1);
    assert!(w[0].starts_with("1:5: this cut misses"), "{w:?}");
    assert!(warned("B(4)-C(1)-B(1)@2,,").is_empty());
    assert!(warned("B(1):stel")[0].contains("no material of this name"));
    assert!(warned("M body #c33\nB(1):body\nB(1):steel").is_empty());
    assert_eq!(scene("B(1)+B(1)@5,,").parts[0].pieces, 2);
    assert_eq!(scene("B(1)+B(1)@.5,,").parts[0].pieces, 1);
}

#[test]
fn exported_triangles_enclose_the_same_volume() {
    let src = "u cm\nB(4,2,3)-C(1,0)\nP([0,0,3,0,0,1],1)@5,,rx(30)mir(x)scale(2)\nB(1)scale(-2,1,1)@20";
    let (scene, glb) = build(src, false, Some(true), true).unwrap_or_else(|e| panic!("{}", e.describe(src)));
    assert_eq!(&glb.unwrap().to_vec()[..4], b"glTF");
    let stl = pm_modeling_core::export::stl(&scene);
    let count = u32::from_le_bytes(stl[80..84].try_into().unwrap()) as usize;
    assert_eq!((count, stl.len()), (scene.total_triangles, 84 + 50 * count));
    let mut six = 0.0;
    for t in stl[84..].chunks_exact(50) {
        let f = |i: usize| f32::from_le_bytes(t[12 + i * 4..16 + i * 4].try_into().unwrap()) as f64;
        six += f(0) * (f(4) * f(8) - f(5) * f(7)) - f(1) * (f(3) * f(8) - f(5) * f(6)) + f(2) * (f(3) * f(7) - f(4) * f(6));
    }
    let want = 24.0 - 2.0 * disc(1.0, 32.0) + 2.0 * 1.5 * 8.0 + 2.0;
    assert!((six / 6.0 / 1000.0 - want).abs() < 1e-4, "{} cm3, not {want}", six / 6000.0);
    let obj = String::from_utf8(pm_modeling_core::export::obj(&scene)).unwrap();
    assert_eq!(obj.lines().filter(|l| l.starts_with("f ")).count(), count);
}

#[test]
fn previews_are_small_and_valid() {
    let png = scene("B(1)-S(.6)").preview_png("quad", 256).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    assert!(png.len() < 256 * 256 * 3 / 10, "{} bytes", png.len());
}

#[test]
fn bevels_follow_the_edges_of_cut_and_joined_bodies() {
    let volume = |src: &str| {
        let s = scene(src);
        assert_eq!(s.parts.len(), 1, "{src}");
        s.parts[0].volume
    };
    // A chamfer takes a triangle off every edge; the corners differ little.
    let hole = volume("(B(4,1,4)-C(1,0))");
    let cut = hole - volume("(B(4,1,4)-C(1,0))bev(all,.05,1)");
    let edges = 8.0 * 4.0 + 4.0 + 2.0 * core::f64::consts::TAU;
    assert!((cut / (edges * 0.05 * 0.05 / 2.0) - 1.0).abs() < 0.04, "{cut}");
    // Rounding takes less off than a chamfer, and more steps take less.
    for body in [
        "(B(4,1,4)-C(1,0))",
        "(B(4,2,4)-B(1)@,1,)",
        "(B(4,1,2)+B(1,4,2)@-1.5,1.5,)",
        "(B(4,1,2)+C(.5,3)@,1,)",
        "(B(2)-B(1)@.5,.5,.5)",
        "(Cx(1,4)-C(.4,0))",
        "(B(2)-B(3,1,1)@,.6,)",
    ] {
        let sizes: Vec<f64> = ["", "bev(all,.05,1)", "bev(all,.05,2)", "bev(all,.05,4)"].iter().map(|b| volume(&format!("{body}{b}"))).collect();
        assert!(sizes[1] < sizes[2] && sizes[2] < sizes[3] && sizes[3] < sizes[0], "{body} {sizes:?}");
    }
    // Only the chosen edges.
    let top = volume("(B(4,1,4)-C(1,0))bev(top,.05,1)");
    let both = volume("(B(4,1,4)-C(1,0))bev(rim,.05,1)");
    assert!(((hole - both) - 2.0 * (hole - top)).abs() < 1e-9);
    fails("(B(1)-C(.1,0))bev(sides,.1)", "unknown");
    fails("B(1)bev(all,.6,1)", "wider than the body");
    fails("B(1,2,3", "expected )");
    // Three crossed cylinders.
    assert!((volume("B(1)bev(all,.5,8)") - (2.0 - 2.0f64.sqrt())).abs() < 0.02);
}

#[test]
fn walls_are_even_on_cut_and_joined_bodies() {
    let part = |src: &str| {
        let mut s = scene(src);
        assert_eq!(s.parts.len(), 1, "{src}");
        s.parts.remove(0)
    };
    let near = |src: &str, want: f64| {
        let p = part(src);
        assert!((p.volume - want).abs() < 1e-9 * want, "{src}: {} not {want}", p.volume);
        assert_eq!(p.pieces, 1, "{src}");
    };
    // An L: the inside is an L again, a wall thickness away on every side.
    near("(B(4,1,2)+B(1,4,2)@-1.5,1.5,)shell(.1)", 14.0 - (3.8 * 0.8 + 0.8 * 3.0) * 1.8);
    // A notch, open at the top; the step below it stays closed.
    near("(B(4,2,3)-B(1)@2,1,1.5)shell(.1,1)", (24.0 - 0.125) - (3.8 * 1.9 * 2.8 - 0.5 * 0.5 * 0.6));
    // A plate with a square hole through it.
    near("(B(4,1,4)-B(1,2,1))shell(.1)", 15.0 - (3.8 * 3.8 - 1.2 * 1.2) * 0.8);
    // Slanted walls keep their thickness too.
    let cone = part("K(1,.5,2,64)shell(.1,1)").volume;
    let (slant, pi) = ((4.0f64 + 0.25).sqrt(), core::f64::consts::PI);
    let gap = 0.1 * slant / 2.0;
    let (r0, r1) = (1.0 - gap - 0.05 * 0.5, 0.5 - gap);
    let inside = pi * 1.9 * (r0 * r0 + r0 * r1 + r1 * r1) / 3.0;
    let all = pi * 2.0 * (1.0 + 0.5 + 0.25) / 3.0;
    assert!((cone / (all - inside) - 1.0).abs() < 0.01, "{cone} {}", all - inside);
    part("(B(4,2,3)-C(1,1)@,1,)shell(.1)");
    // The facets of the round end are shorter than the wall is thick.
    part("(B(12,5,8)+C(3,5,64)@6,,)shell(.35,1)");
    part("(B(12,5,8)+C(3,5,64)@6,,)bev(vertical,.8,6)shell(.35,1)");
    part("(B(12,5,8)-B(3,5,3)@6,,)bev(vertical,.4,3)shell(.2,1)");
    part("(C(2,1)-C(.5,0)-C(.3,0)rad(6,1.2))shell(.1)");
}

#[test]
fn copies_share_a_line_in_the_report() {
    let s = scene("plate: B(9,1,9)\npin: C(.2,2)@,1,rep(4,2)\nlone_0: S(1)@,9,");
    assert_eq!(s.parts.len(), 6);
    let lines = s.part_lines();
    let lines: Vec<&str> = lines.lines().collect();
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[1].starts_with("pin *4 x -0.2..6.2 y 0..2") && lines[1].contains(" each"), "{lines:?}");
    assert!(lines[2].starts_with("lone_0 x"), "{lines:?}");
}

#[test]
fn bevels_cope_with_copies_short_edges_and_crowded_corners() {
    near(volume("(B(1.5,1,1)rep(3,.5))bev(all,.1)"), volume("B(2.5,1,1)bev(all,.1)"));
    // Small chamfers at the corners barely matter to a wide bevel over them.
    let (plain, cut) = (volume("(B(4,1,4)-C(1,0))bev(top,.1,1)"), volume("(B(4,1,4)-C(1,0))bev(vertical,.02,1)bev(top,.1,1)"));
    assert!(cut < plain && cut > plain - 0.002, "{plain} {cut}");
    // Three sharp edges at a corner, some shorter than the bevel is wide.
    let body = "(C(.5,1,16)rz(-30)@-.25,.25,.5-C(.5,2,24)@-.75,.75,0)";
    let sizes = ["", "bev(all,.005,1)", "bev(all,.02,1)", "bev(all,.05,1)", "bev(all,.1,1)"].map(|b| volume(&format!("{body}{b}")));
    assert!(sizes.windows(2).all(|w| w[1] < w[0] && w[1] > w[0] * 0.9), "{sizes:?}");
}

#[test]
fn walls_thicker_than_a_part_fill_it() {
    // A fin as thin as the walls stays solid beside the hollow box.
    near(volume("(B(4,1,4)+B(4,.1,1)@2,,)shell(.1)"), 16.0 + 0.2 - 3.8 * 0.8 * 3.8);
    near(volume("(B(4,1,4)+B(4,.1,1)@2,,)shell(.1,1)"), 16.0 + 0.2 - 3.8 * 0.9 * 3.8);
    // Two boxes that touch along an edge.
    near(volume("(B(1)+B(1)@1,1,0)shell(.1)"), 2.0 * (1.0 - 0.8f64.powi(3)));
    for body in ["(B(1.75,1.75,2.125)-Cx(.375,1.875,12)@-.75,.3,-.75)", "(B(2,1,2)@-.75,-.5,+B(.25,1,1.25)@.25,.5,-.5)", "(B(2.75,1,1.375)+S(.625,12)@.125,.5,.875)"] {
        let (thin, wide) = (volume(&format!("{body}shell(.02)")), volume(&format!("{body}shell(.05)")));
        assert!(0.0 < thin && thin < wide && wide < 0.5 * volume(body), "{body} {thin} {wide}");
    }
    fails("(B(1)-B(.4)@.5,.5,.5)shell(.6)", "no room");
}

#[test]
fn one_line_sets_units_and_roundness() {
    let short = scene("cm 48\nC(3,2)\nS(1)@9");
    assert_eq!(short.unit_scale, 0.01);
    assert_eq!(short.total_triangles, scene("u cm\nseg 48\nC(3,2)\nS(1)@9").total_triangles);
    assert_eq!(scene("mm\nC(3,2)").total_triangles, scene("C(3,2)").total_triangles);
    // The same letters still work as names.
    assert_eq!(scene("m=2;B(m)").unit_scale, 1.0);
    assert_eq!(scene("D in=B(1)\nin").parts.len(), 1);
}

#[test]
fn printers_get_closed_named_coloured_parts() {
    let s = scene("cm\nlid: B(2)-C(.5,0)\npin: C(.5,3)@4");
    let file = pm_modeling_core::export::three_mf(&s);
    assert!(file.starts_with(b"PK\x03\x04"));
    let at = file.len() - 22;
    let word = |i: usize| u32::from_le_bytes(file[i..i + 4].try_into().unwrap()) as usize;
    assert_eq!((&file[at..at + 4], word(at + 12) + word(at + 16)), (&b"PK\x05\x06"[..], at));
}

#[test]
fn placements_do_not_leak_into_each_other() {
    let reach = |src: &str| {
        let s = scene(src);
        let b = s.world_bounds().extent();
        (s.parts.len(), [b.x, b.y, b.z].map(|v| (v * 1000.0).round() / 1000.0))
    };
    assert_eq!(reach("B(1)grid(1,2,3,3)rep(4,1.5)"), (8, [5.5, 1.0, 4.0]));
    assert_eq!(reach("B(1)grid(1,1,3,3)"), (1, [1.0; 3]));
    assert_eq!(reach("B(1)grid(40,1,2,2)"), (40, [79.0, 1.0, 1.0]));
    assert_eq!(reach("B(1)rep(2,3,3,3)scale(2)"), reach("B(1)scale(2)rep(2,3,3,3)"));
}
