use pm_scene3d::{light_tool::*, navigation::*, presentation::*};
fn pose() -> Pose {
    Pose {
        ortho: false,
        roll: 0.,
        position: [3., 2., 6.],
        target: [0.; 3],
        zoom: 1.,
    }
}
fn lens() -> Lens {
    Lens::Perspective {
        fov: 45.,
        aspect: 16. / 9.,
        near: 0.01,
        far: 1000.,
    }
}
fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-10, "{a} != {b}");
}
#[test]
fn orbit_preserves_target_and_distance() {
    let p = pose();
    let end = orbit(p, 100., -30.);
    assert_eq!(end.target, p.target);
    near(length(sub(end.position, end.target)), 7.);
}
#[test]
fn pan_moves_eye_and_target_equally() {
    let p = pose();
    let end = pan(p, 30., -10., lens(), 1080., [1., 0., 0.], [0., 1., 0.]);
    assert_eq!(end.position, add(p.position, end.target));
    assert!(end.position[0] < p.position[0]);
}
#[test]
fn dolly_handles_zero_distance_and_clamps_orthographic_zoom() {
    let p = Pose {
        position: [0.; 3],
        ..pose()
    };
    let end = dolly(p, 100., lens());
    assert!(length(sub(end.position, end.target)) >= 0.05);
    let end = dolly(
        p,
        -1e20,
        Lens::Orthographic {
            width: 6.,
            height: 6.,
        },
    );
    assert!((0.01..=1000.).contains(&end.zoom));
}
#[test]
fn frame_fits_portrait_and_landscape() {
    for aspect in [0.5, 2.] {
        let b = Bounds {
            min: [-1., -1., -1.],
            max: [1., 1., 1.],
        };
        let l = Lens::Perspective {
            fov: 45.,
            aspect,
            near: 0.01,
            far: 1000.,
        };
        let end = frame(pose(), b, l);
        assert_eq!(end.target, [0.; 3]);
        let vertical = (22.5f64.to_radians().tan()).atan();
        let horizontal = (vertical.tan() * aspect).atan();
        assert!(length(end.position) * vertical.min(horizontal).sin() >= b.radius() * 1.25 - 1e-12);
    }
}
fn light() -> Snapshot {
    Snapshot {
        position: [0., 3., 4.],
        target: [0.; 3],
        intensity: 6.,
        width: 2.,
        height: 1.2,
        angle: 45.,
    }
}
#[test]
fn reflect_obeys_reflection_law() {
    let p = [0.; 3];
    let n = [0., 1., 0.];
    let eye = [0., 3., 4.];
    let at = highlight_placement(p, n, eye, 5.).unwrap();
    near(length(at), 5.);
    near(at[1], 3.);
    near(at[2], -4.);
    assert!(highlight_placement(p, [0.; 3], eye, 5.).is_err());
}
#[test]
fn upright_glass_highlight_stays_above_the_floor_on_the_same_reflection_ray() {
    let point = [0., 1., 0.];
    let normal = [0., 0., 1.];
    let eye = [0., 4., 6.];
    let requested = 6.;
    let original = highlight_placement(point, normal, eye, requested).unwrap();
    assert!(original[1] < 0., "reproduce the reported below-floor placement");
    for size in [None, Some(0.2)] {
        let (at, width) = highlight_above_floor(point, normal, eye, requested, size, 0.).unwrap();
        assert!(at[1] - width * 0.31 > 0., "whole panel clears the floor");
        assert!(length(sub(at, point)) < requested);
        let direction = normalize(sub(at, point));
        let reflected = normalize(sub(original, point));
        for i in 0..3 { near(direction[i], reflected[i]); }
        if let Some(size) = size { near(width, size); }
    }
    assert!(highlight_above_floor([0.;3], normal, eye, requested, None, 0.).is_err());
    let (at, width) = highlight_above_floor([0.;3], [0.,1.,0.], eye, requested, None, 0.).unwrap();
    assert!(at[1] - width * 0.31 > 0.);
}
#[test]
fn distance_adjustment_preserves_inverse_square_brightness() {
    let end = adjust(light(), Kind::Area, Adjust::Distance, 10.).unwrap();
    near(length(sub(end.position, end.target)), 10.);
    near(end.intensity, 24.);
}
#[test]
fn size_preserves_softbox_aspect_ratio() {
    let end = adjust(light(), Kind::Area, Adjust::Size, 10.).unwrap();
    near(end.width / end.height, 2. / 1.2);
    near(end.width, 10.);
    assert!(adjust(light(), Kind::Area, Adjust::Size, f64::NAN).is_err());
}
#[test]
fn design_names_are_canonical_with_stored_types_unchanged() {
    assert_eq!(
        [Kind::Area, Kind::Spot, Kind::Point, Kind::Sun].map(light_name),
        ["Softbox", "Spotlight", "Bulb", "Sun"]
    );
}
