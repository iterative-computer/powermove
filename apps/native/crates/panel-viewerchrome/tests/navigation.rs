use pm_panel_viewerchrome::*;
fn viewport() -> Viewport {
    Viewport {
        stage: Size {
            width: 800.0,
            height: 600.0,
        },
        composition: Size {
            width: 1920.0,
            height: 1080.0,
        },
        fit_inset: 8.0,
    }
}
fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} != {b}");
}
#[test]
fn presets_and_custom_selection_are_semantic() {
    let nav = Navigation::default();
    assert_eq!(nav.choice(viewport()).unwrap(), ZoomChoice::Fit);
    for &zoom in ZOOM_PRESETS {
        assert_eq!(
            nav.set_zoom(zoom).unwrap().choice(viewport()).unwrap(),
            ZoomChoice::Preset(zoom)
        );
    }
    assert_eq!(
        nav.set_zoom(0.73).unwrap().choice(viewport()).unwrap(),
        ZoomChoice::Custom(0.73)
    );
}
#[test]
fn fit_tracks_resize_and_ignores_old_pan() {
    let nav = Navigation {
        pan: Point { x: 999.0, y: 222.0 },
        ..Navigation::default()
    };
    near(nav.shown(viewport()).unwrap(), 784.0 / 1920.0);
    near(nav.origin(viewport()).unwrap().x, 8.0);
    let mut v = viewport();
    v.stage.width = 400.0;
    near(nav.shown(v).unwrap(), 384.0 / 1920.0);
    assert_eq!(nav.set_zoom(1.0).unwrap().pan, Point::default());
}
#[test]
fn zoom_clamps_and_rejects_nonfinite_without_changing_state() {
    let nav = Navigation::default();
    assert_eq!(nav.set_zoom(-1.0).unwrap().zoom, 0.05);
    assert_eq!(nav.set_zoom(100.0).unwrap().zoom, 8.0);
    for z in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(nav.set_zoom(z).is_err());
    }
    assert_eq!(nav, Navigation::default());
}
#[test]
fn pointer_anchored_zoom_preserves_composition_point_and_is_reversible() {
    let v = viewport();
    let nav = Navigation::default();
    let pointer = Point {
        x: 124.25,
        y: 520.5,
    };
    let original = nav.composition_point(v, pointer).unwrap();
    let zoomed = nav.zoom_at(v, pointer, 1.25).unwrap();
    let after = zoomed.composition_point(v, pointer).unwrap();
    near(original.x, after.x);
    near(original.y, after.y);
    let reversed = zoomed.zoom_at(v, pointer, 0.8).unwrap();
    near(reversed.shown(v).unwrap(), nav.shown(v).unwrap());
    near(reversed.pan.x, 0.0);
    near(reversed.pan.y, 0.0);
}
#[test]
fn wheel_pan_shift_remap_and_zoom_step_bounds() {
    let v = viewport();
    let nav = Navigation::default();
    let pan = nav
        .scroll(
            v,
            Point::default(),
            Scroll::Pan {
                delta: Point { x: 0.0, y: 20.5 },
                shift: true,
            },
        )
        .unwrap();
    assert!(!pan.fit);
    assert_eq!(pan.pan, Point { x: -20.5, y: 0.0 });
    near(pan.zoom, nav.shown(v).unwrap());
    let pan2 = pan
        .scroll(
            v,
            Point::default(),
            Scroll::Pan {
                delta: Point { x: 4.5, y: -10.0 },
                shift: true,
            },
        )
        .unwrap();
    assert_eq!(pan2.pan, Point { x: -25.0, y: 10.0 });
    let zoom = nav
        .scroll(v, Point::default(), Scroll::ZoomPixels(-10000.0))
        .unwrap();
    near(zoom.zoom, nav.shown(v).unwrap() * 2.0);
    let zoom = nav
        .scroll(v, Point::default(), Scroll::ZoomPixels(10000.0))
        .unwrap();
    near(zoom.zoom, nav.shown(v).unwrap() * 0.5);
}
#[test]
fn recovery_is_shown_only_for_fully_offscreen_manual_composition() {
    let v = viewport();
    let nav = Navigation::default().set_zoom(1.0).unwrap();
    assert!(!nav.out_of_view(v, false).unwrap());
    let off = nav.pan_by(v, Point { x: 2000.0, y: 0.0 }).unwrap();
    assert!(off.out_of_view(v, false).unwrap());
    assert!(!off.out_of_view(v, true).unwrap());
    assert!(!off.fit().out_of_view(v, false).unwrap());
    assert_eq!(off.fit().pan, Point::default());
}
#[test]
fn invalid_geometry_and_overflow_are_rejected() {
    let nav = Navigation::default();
    let mut v = viewport();
    v.stage.width = 0.0;
    assert!(nav.shown(v).is_err());
    v = viewport();
    v.fit_inset = f64::NAN;
    assert!(nav.shown(v).is_err());
    assert!(
        nav.zoom_at(
            viewport(),
            Point {
                x: f64::NAN,
                y: 0.0
            },
            2.0
        )
        .is_err()
    );
    assert!(nav.zoom_at(viewport(), Point::default(), 0.0).is_err());
}

#[test]
fn unified_navigation_matches_legacy_place_point_and_gizmo_equations_across_generated_inputs() {
    let mut state: u64 = 0x5eed_cafe_1234_5678;
    let mut next_u64 = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state
    };
    let mut next_range = |lo: f64, hi: f64| {
        let u = (next_u64() >> 11) as f64 / ((1u64 << 53) as f64);
        lo + u * (hi - lo)
    };

    for i in 0..4_000 {
        let stage_w = next_range(200.0, 3840.0);
        let stage_h = next_range(200.0, 2160.0);
        let comp_w = next_range(64.0, 7680.0);
        let comp_h = next_range(64.0, 4320.0);
        let fit_inset = next_range(0.0, (stage_w.min(stage_h) * 0.25).min(64.0));
        let v = Viewport {
            stage: Size {
                width: stage_w,
                height: stage_h,
            },
            composition: Size {
                width: comp_w,
                height: comp_h,
            },
            fit_inset,
        };
        let fit = i % 3 == 0;
        let zoom = next_range(0.02, 8.0);
        let pan = Point {
            x: next_range(-2000.0, 2000.0),
            y: next_range(-2000.0, 2000.0),
        };
        let nav = Navigation { fit, zoom, pan };
        let pointer = Point {
            x: next_range(-500.0, stage_w + 500.0),
            y: next_range(-500.0, stage_h + 500.0),
        };
        let factor = next_range(0.05, 16.0);

        // Old viewerchrome place_point equation
        let shown = nav.shown(v).unwrap();
        let comp_pt = nav.composition_point(v, pointer).unwrap();
        let old_zoom = (shown * factor).clamp(ZOOM_MIN, ZOOM_MAX);
        let old_pan = Point {
            x: pointer.x - v.stage.width / 2.0 - (comp_pt.x - v.composition.width / 2.0) * old_zoom,
            y: pointer.y - v.stage.height / 2.0 - (comp_pt.y - v.composition.height / 2.0) * old_zoom,
        };
        let unified = nav.zoom_at(v, pointer, factor).unwrap();
        assert!(!unified.fit);
        assert_eq!(unified.zoom.to_bits(), old_zoom.to_bits());
        assert!(
            (unified.pan.x - old_pan.x).abs() < 1e-8,
            "case {i}: {} vs {}",
            unified.pan.x,
            old_pan.x
        );
        assert!(
            (unified.pan.y - old_pan.y).abs() < 1e-8,
            "case {i}: {} vs {}",
            unified.pan.y,
            old_pan.y
        );

        // Old gizmo.rs::navigated equation (including display limit)
        let limit = match i % 5 {
            0 => f64::INFINITY,
            1 => 100.0,
            2 => 0.01,
            _ => next_range(0.05, 12.0),
        };
        let center = Point {
            x: next_range(-400.0, 2000.0),
            y: next_range(-400.0, 2000.0),
        };
        let at = Point {
            x: next_range(-400.0, 2000.0),
            y: next_range(-400.0, 2000.0),
        };
        let gizmo_next = (zoom * factor).clamp(ZOOM_MIN, ZOOM_MAX.min(limit).max(ZOOM_MIN));
        let kept = 1.0 - gizmo_next / zoom;
        let gizmo_pan = Point {
            x: pan.x + (at.x - center.x - pan.x) * kept,
            y: pan.y + (at.y - center.y - pan.y) * kept,
        };
        let via_nav = Navigation {
            fit: false,
            zoom,
            pan,
        }
        .zoom_at_offset(
            Point {
                x: at.x - center.x,
                y: at.y - center.y,
            },
            factor,
            limit,
        )
        .unwrap();
        assert_eq!(via_nav.zoom.to_bits(), gizmo_next.to_bits());
        assert_eq!(via_nav.pan.x.to_bits(), gizmo_pan.x.to_bits());
        assert_eq!(via_nav.pan.y.to_bits(), gizmo_pan.y.to_bits());

        // Wheel zoom factor (both DOM deltaY and GPUI -dy signs)
        let dy = next_range(-1000.0, 1000.0);
        let old_gizmo_wheel = (dy * 0.006).exp().clamp(0.5, 2.0);
        assert_eq!(
            wheel_zoom_factor(-dy).unwrap().to_bits(),
            old_gizmo_wheel.to_bits()
        );
        let old_dom_wheel = (-dy * 0.006).exp().clamp(0.5, 2.0);
        assert_eq!(
            wheel_zoom_factor(dy).unwrap().to_bits(),
            old_dom_wheel.to_bits()
        );
    }
}

/// Fit draws a 100 px composition at about 9x and a huge one under 2%.
#[test]
fn panning_and_zooming_start_from_a_fit_outside_the_stored_range() {
    let by = Point { x: 10.0, y: -4.0 };
    for (zoom, factor, next) in [(9.0, 0.5, 4.5), (9.0, 1.25, ZOOM_MAX), (0.01, 2.0, ZOOM_MIN)] {
        let nav = Navigation { fit: false, zoom, pan: Point { x: 1.0, y: 2.0 } };
        let panned = nav.pan_offset(by).unwrap();
        assert_eq!((panned.zoom, panned.pan), (zoom, Point { x: 11.0, y: -2.0 }));
        assert_eq!(nav.zoom_at_offset(by, factor, f64::INFINITY).unwrap().zoom, next);
    }
}
