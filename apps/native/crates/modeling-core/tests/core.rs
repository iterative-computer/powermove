use pm_modeling_core::dsl::eval_dsl;

#[test]
fn plate_with_91_holes_is_watertight_genus_91() {
    let src = r#"
units mm
mat steel #c8ccd0 m1 r.22
grate: plate(rrect(160, 110, 14, 6), 2.5, holes=hgrid(13, 7, 10.2, 11.5, r=2.4, seg=12)) floor :steel
"#;
    let scene = eval_dsl(src, false).expect("eval");
    assert_eq!(scene.parts.len(), 1);
    assert_eq!(scene.total_holes, 91);
    assert_eq!(scene.parts[0].genus, 91);
    assert!(scene.all_watertight);
    let glb = scene.to_glb(true);
    assert!(glb.starts_with(b"glTF"));
    let png = scene.preview_png("quad", 640).expect("preview");
    assert!(png.starts_with(b"\x89PNG"));
}

#[test]
fn full_dsl_features_def_loops_mirror_radial_csg() {
    let src = r#"
units mm
mat chrome #e6eaee m1 r.05
mat walnut #7a421e m0 r.36 cc.35
mat brass #dab25c m1 r.14

def bolt(r=3, h=6) {
  cyl(r, h, 12) :chrome
  cyl(r*1.6, h*0.4, 6) @ 0,h*0.5,0 :brass
}

base: rbox(160, 16, 220, 4, 4) floor :chrome
boiler: rev(fillet([0,0 50,0 50,120 42,140 16,150 0,150], 4, 3), 36) @ 0,16,-20 :chrome
cut_test: box(40, 20, 40) | cut(cyl(8, 30, 16)) @ 0,16,60 :walnut
bolt(2.5, 5) @ 0,18,-20 radial(8, 56)
knob: sphere(8, 16) @ 55,100,0 mirror(x) :walnut
wand: tube(spline([0,120,0 25,110,15 35,70,25 32,35,30], 5), 3.5, 12) :chrome
"#;
    let scene = eval_dsl(src, false).expect("eval");
    assert!(scene.all_watertight);
    assert!(scene.parts.len() >= 20);
    // Repeated bolts share meshes!
    assert!(scene.meshes.len() < scene.parts.len());
    let glb = scene.to_glb(true);
    let raw = scene.to_glb(false);
    assert!(glb.len() < raw.len(), "meshopt glb {} should be smaller than raw {}", glb.len(), raw.len());
}

#[test]
fn circular_holes_are_round_by_default_and_respect_authored_facets() {
    for spec in ["HG(2,2,10,10,2", "HH(2,2,10,10,2", "HR(4,10,2", "HC(0,0,2"] {
        let plate = |suffix: &str| {
            eval_dsl(&format!("P(RR(40,40,2),2,{spec}{suffix}))"), false).unwrap()
        };
        let default = plate("");
        let coarse = plate(",12");
        assert!(default.all_watertight && coarse.all_watertight);
        assert_eq!(default.total_triangles, plate(",32").total_triangles);
        assert_eq!(default.total_holes, coarse.total_holes);
        assert!(default.total_triangles > coarse.total_triangles);
        if !spec.starts_with("HC") {
            assert_eq!(plate(",seg=12").total_triangles, coarse.total_triangles);
        }
    }
}

#[test]
fn foam_and_glaze_have_distinct_highlights_unless_overridden() {
    use pm_modeling_core::material::Material;
    let glaze = Material::preset("ceramic");
    let foam = Material::preset("crema");
    assert!(foam.roughness > 0.4 && foam.roughness > Material::preset("espresso").roughness);
    assert!(glaze.clearcoat_roughness < 0.1 && glaze.clearcoat > 0.5);
    let scene = eval_dsl("M{crema #123456 0 .07} C(5,1):crema", false).unwrap();
    let custom = &scene.materials[scene.parts[0].material_idx];
    assert_eq!(custom.preview_rgb, [18, 52, 86]);
    assert!((custom.roughness - 0.07).abs() < 1e-5);
}

/// Scripts come from agents: a runaway one must fail, not take the app with it.
#[test]
fn runaway_scripts_end_in_an_error() {
    let deep = format!("x = {}1{}\nC(5,1)", "(".repeat(50_000), ")".repeat(50_000));
    let negated = format!("x = {}1\nC(5,1)", "-".repeat(50_000));
    let scripts = [
        "def a = a\na",
        "def a { a }\na",
        "def a { b }\ndef b { a }\na",
        &deep,
        &negated,
        "for i in 0..1000 { for j in 0..1000 { for k in 0..1000 { x = 1 } } }\nC(5,1)",
        "for i in -1e300..1e300 { x = 1 }\nC(5,1)",
        "for i in 0..=1e300 { x = 1 }\nC(5,1)",
        "C(5,1) repeat(512,1,0,0) grid(64,64,1,1) radial(512,5)",
        "for i in 0..1000 { C(5,1) repeat(512,1,0,0) }",
        "P(RR(40,40,2),2,hgrid(1000000,1000000,1,1,0.1))",
        "P(RR(40,40,2),2,hradial(1e18,5,0.1))",
    ];
    for script in scripts {
        let head: String = script.chars().take(60).collect();
        assert!(eval_dsl(script, false).is_err(), "{head}");
    }
}

#[test]
fn ordinary_nesting_still_builds() {
    let src = "def leaf(r=1) { cyl(r, ((2 + 1) * (1 + 1)), 8) }\ndef twig { leaf(2) \n leaf(3) @ 9,0,0 }\nfor i in 0..4 { for j in 0..4 { grp { twig } } }";
    assert_eq!(eval_dsl(src, false).expect("eval").parts.len(), 32);
}
