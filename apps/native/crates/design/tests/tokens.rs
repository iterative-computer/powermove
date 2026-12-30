use pm_design::*;
#[test]
fn snapshot() {
    let all: Vec<_> = [Scheme::Light, Scheme::Dark]
        .into_iter()
        .flat_map(|scheme| {
            [false, true]
                .into_iter()
                .flat_map(move |increase_contrast| {
                    [false, true].map(move |reduce_transparency| {
                        Tokens::new(
                            scheme,
                            Accessibility {
                                increase_contrast,
                                reduce_transparency,
                                reduce_motion: false,
                            },
                        )
                    })
                })
        })
        .collect();
    let json = serde_json::to_string_pretty(&all).unwrap() + "\n";
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tokens.snapshot.json");
    if std::env::var_os("PM_UPDATE_DESIGN_SNAPSHOT").is_some() {
        std::fs::write(&p, &json).unwrap();
    }
    assert_eq!(json, std::fs::read_to_string(p).unwrap());
}
#[test]
fn placement_accessibility_and_motion_contract() {
    let mut t = Tokens::new(Scheme::Dark, Accessibility::default());
    for s in [
        Surface::Viewer,
        Surface::Timeline,
        Surface::InspectorRow,
        Surface::List,
        Surface::Panel,
    ] {
        assert_eq!(t.material(s), Material::Solid);
    }
    assert_eq!(t.material(Surface::Menu), Material::Glass);
    t.accessibility.reduce_transparency = true;
    assert_eq!(t.material(Surface::Menu), Material::Solid);
    assert_eq!(
        (
            t.motion.enter,
            t.motion.bounce,
            t.motion.exit,
            t.motion.reduced,
            t.motion.start_scale
        ),
        (0.32, 0.15, 0.12, 0.15, 0.96)
    );
    assert!(t.typography.minimum >= 11.);
    assert_eq!(t.metrics.gap, 6.);
    assert_eq!(t.metrics.panel_radius, 12.);
    assert_eq!((t.metrics.header, t.metrics.status), (38., 24.));
    let mut themed = t.clone();
    themed.apply_patch([("metrics.gap", 10.)]).unwrap();
    assert_eq!(
        themed.metrics.dock_gap, 10.,
        "a theme's gap spaces the docks"
    );
    assert!(Tokens::new(Scheme::Dark, Accessibility::default()).translucent());
    let solid = Tokens::new(
        Scheme::Dark,
        Accessibility {
            reduce_transparency: true,
            ..Default::default()
        },
    );
    assert!(
        !solid.translucent(),
        "Reduce Transparency makes the window solid"
    );
    assert_eq!(solid.translucency.panel, 1.);
    assert_eq!(t.colors.accent, 0xfa6310);
}
fn contrast(a: u32, b: u32) -> f64 {
    let lum = |c: u32| {
        let f = |v: u32| {
            let v = v as f64 / 255.;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * f((c >> 16) & 255) + 0.7152 * f((c >> 8) & 255) + 0.0722 * f(c & 255)
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}
const STATES: [StripState; 5] = [
    StripState::Rest,
    StripState::Hover,
    StripState::Selected,
    StripState::Dragging,
    StripState::Disabled,
];
#[test]
fn the_editor_has_its_own_panels_and_no_other_window_does() {
    for scheme in [Scheme::Light, Scheme::Dark] {
        let t = Tokens::editor(scheme, Accessibility::default());
        let m = t.metrics;
        // Sheets, Settings and the first run keep every other window's sizes.
        let app = Tokens::new(scheme, Accessibility::default());
        assert_eq!((t.settings, t.welcome), (app.settings, app.welcome));
        assert_eq!((m.sheet_width, m.form_row), (app.metrics.sheet_width, app.metrics.form_row));
        assert!(!app.aqua());
        assert_eq!(t.radius.nested(m.panel_radius, 10.), 6.);
        let panel = t.elevation(Elevation::Panel);
        // A panel lies on the window as everywhere in the app: the same small
        // step and hairline, with nothing cast on the ground around it.
        // (Its ink is the editor's own.)
        let shape = |s: &Shadow| (s.alpha, s.y, s.blur, s.spread, s.inset);
        assert!(panel.iter().map(shape).eq(app.elevation(Elevation::Panel).iter().map(shape)));
        assert!(panel.iter().all(|s| s.inset), "{panel:?}");
        assert_eq!(t.colors.panel, app.colors.panel);
        assert!(contrast(t.colors.panel, t.colors.window) < 1.15);
        assert_ne!(t.form_card(), t.colors.panel);
    }
}

#[test]
fn editor_geometry_and_gradient_strips() {
    let t = Tokens::editor(Scheme::Dark, Accessibility::default());
    let m = t.metrics;
    assert_eq!((m.dock_gap, m.panel_radius), (8., 12.));
    assert_eq!((m.layer_column, m.property_row), (380., 28.));
    // The ruler's band is a header like every other panel's.
    assert_eq!(m.ruler, m.header);
    assert_eq!(t.colors.window, 0x0e0d0c);
    assert_eq!(t.viewer_surround(), t.colors.panel);
    assert_eq!(t.form_card(), 0x211f1e);
    assert_eq!(t.colors.timeline_selected, 0x2f2d2c);
    assert!(contrast(t.colors.accent_text, t.colors.timeline_selected_hover) >= 4.5);
    let mut stock = Tokens::new(Scheme::Dark, Accessibility::default());
    // Disabled strips preblend against the editor's canvas.
    stock.colors.panel = t.colors.panel;
    for fill in t.colors.labels.all() {
        for state in STATES {
            let strip = t.strip(fill, state);
            assert_ne!(strip.top, strip.bottom);
            // The body is translucent: judged as it lands on the canvas.
            let landed = mix(t.colors.panel, strip.under_label, strip.opacity);
            assert!(contrast(strip.foreground, landed) >= floor(state), "{fill:06x} {state:?}");
        }
    }
    let mut themed = t.clone();
    themed.apply_patch([("colors.clip", 0x3a6ec4 as f64)]).unwrap();
    let custom = themed.strip(themed.colors.labels.blue, StripState::Rest);
    assert_eq!(custom, t.strip(0x3a6ec4, StripState::Rest));

    // The editor's strips are the app's own material in every hue: selection
    // is the rim, and no kind has colours of its own.
    for fill in stock.colors.labels.all() {
        // (Its lighter veil lets a name keep a shade of the hue.)
        let body = |t: &Tokens| {
            let m = t.strip(fill, StripState::Rest);
            (m.top, m.bottom, m.opacity, m.ring, m.light, m.shadow)
        };
        assert_eq!(body(&t), body(&stock));
        let (rest, selected) = (t.strip(fill, StripState::Rest), t.strip(fill, StripState::Selected));
        assert!(selected.ring.1 > rest.ring.1);
    }
    assert_eq!(t.strip_radius(24.), stock.strip_radius(24.));
}

/// Strip names are semibold (large-bold text): 3:1 in every state, a
/// hidden or muted layer's included.
fn floor(_state: StripState) -> f64 {
    3.
}
#[test]
fn strip_labels_read_on_every_layer_colour_and_state() {
    for scheme in [Scheme::Light, Scheme::Dark] {
        for increase_contrast in [false, true] {
            let accessibility = Accessibility { increase_contrast, ..Default::default() };
            let windows = [Tokens::new, Tokens::editor].map(|tokens| tokens(scheme, accessibility));
            for (t, fill) in windows.iter().flat_map(|t| t.colors.labels.all().map(|fill| (t, fill))) {
                for state in STATES {
                    let m = t.strip(fill, state);
                    // A translucent body is judged as it lands on the canvas,
                    // from its top to the foot of a name's descenders: the
                    // luminous foot below that carries no text.
                    for ground in [m.top, m.under_label].map(|c| mix(t.colors.panel, c, m.opacity))
                    {
                        assert!(
                            contrast(m.foreground, ground) >= floor(state),
                            "{scheme:?} {fill:06x} {state:?}: {:.2}",
                            contrast(m.foreground, ground)
                        );
                    }
                    // Outside the work area the body is veiled and the name
                    // is not: it reads there too.
                    let (veil, alpha) = t.work_area_veil();
                    for ground in [m.top, m.under_label].map(|c| mix(t.colors.panel, c, m.opacity))
                    {
                        let veiled = mix(ground, veil, alpha);
                        assert!(
                            contrast(m.foreground, veiled) >= floor(state),
                            "{scheme:?} {fill:06x} {state:?} veiled: {:.2}",
                            contrast(m.foreground, veiled)
                        );
                    }
                    if increase_contrast {
                        assert_eq!((m.top, m.opacity, m.shadow.1), (m.bottom, 1., 0.));
                    }
                }
            }
        }
    }
    assert_eq!(mix(0x000000, 0xffffff, 0.5), 0x808080);
}
#[test]
fn a_strip_keeps_its_layer_hue_and_its_states_differ_by_the_rim() {
    let dark = Tokens::new(Scheme::Dark, Accessibility::default());
    let green = dark.colors.labels.green;
    let m = dark.strip(green, StripState::Rest);
    for colour in [m.top, m.bottom, m.primary] {
        let [r, g, b] = [16, 8, 0].map(|s| (colour >> s) & 255);
        assert!(g > r && g > b, "green stays green: {colour:06x}");
    }
    let lightness = |c| pm_design::color::to_oklch(c).0;
    assert!(
        lightness(m.top) < lightness(m.bottom),
        "as the reference: deep at the top, more luminous toward the foot"
    );
    assert!(m.opacity < 1., "glass: the grid and the row behind show through");
    let hover = dark.strip(green, StripState::Hover);
    assert_eq!(
        (hover.top, hover.bottom),
        (m.top, m.bottom),
        "hover is the rim alone"
    );
    assert!(hover.ring.1 > m.ring.1 && hover.light.1 > m.light.1);
    assert!(dark.strip(green, StripState::Dragging).shadow.1 > 0.);
    // Selection is a 2 px ring at the edge: white on the dark canvas, the
    // hue's deepest shade on the light one.
    let light = Tokens::new(Scheme::Light, Accessibility::default());
    let selected = dark.strip(green, StripState::Selected);
    assert_eq!((selected.ring.0, selected.ring_width), (0xffffff, 2.));
    let pale = light.strip(light.colors.labels.green, StripState::Rest);
    let ringed = light.strip(light.colors.labels.green, StripState::Selected);
    assert_eq!(ringed.ring_width, 2.);
    assert!(lightness(ringed.ring.0) < 0.5 && ringed.ring.1 == 1.);
    // The light canvas's strip is a pale tint of the hue under a dark name,
    // never the dark canvas's slab.
    assert!(lightness(pale.top) > 0.8 && lightness(pale.bottom) > lightness(pale.top));
    assert!(lightness(pale.foreground) < 0.45);
    // The dark canvas's slab: vivid glass, never the light canvas's pale
    // tint. Green is a light hue: as bright as the reference's amber, under a
    // dark name and over a waveform in a deeper shade of the hue; violet
    // stays the deeper slab under a pale name.
    assert!(lightness(m.top) < 0.8 && lightness(m.bottom) > 0.7);
    assert!(lightness(m.foreground) < 0.3 && lightness(m.primary) < lightness(m.bottom));
    let violet = dark.strip(dark.colors.labels.violet, StripState::Rest);
    assert!(lightness(violet.top) < 0.6 && lightness(violet.foreground) > 0.8);
    assert!(
        lightness(ringed.top) < lightness(pale.top),
        "selected is a step deeper"
    );
    let [r, g, b] = [16, 8, 0].map(|s| (pale.top >> s) & 255);
    assert!(g > r && g > b, "green stays green: {:06x}", pale.top);
    let none = light.strip(light.colors.labels.gray, StripState::Rest);
    assert!(
        lightness(none.top) > 0.8,
        "a neutral strip is light grey glass"
    );
    assert!(light.trim_grip().color != dark.trim_grip().color);
    assert!(m.shadow.1 > 0. && m.shadow.3 <= 2., "a resting strip only touches the canvas");
    let gray = dark.strip(dark.colors.labels.gray, StripState::Rest);
    assert!(
        pm_design::color::to_oklch(gray.bottom).1 < 0.01,
        "neutral stays neutral"
    );
    for t in [dark, Tokens::new(Scheme::Light, Accessibility::default())] {
        for fill in t.colors.labels.all() {
            let m = t.strip(fill, StripState::Rest);
            assert!(
                contrast(m.primary, m.bottom) >= 2.4,
                "{fill:06x} {:06x}",
                m.primary
            );
        }
        assert!(t.strip_radius(22.) >= t.radius.sm && t.strip_radius(200.) <= t.radius.lg);
        assert_eq!(t.playhead().line, t.metrics.border);
        // v1's playhead: the accent, under an 11 pt pin resting on the ruler.
        assert_eq!(t.playhead().color, t.colors.accent);
        assert_eq!((t.playhead().head, t.playhead().head_foot), (11., 1.));
    }
}
/// The dark canvas's slab glows at its foot where its name is dark: its own
/// hue a step more luminous than the body, only in the band under a name,
/// fainter on a disabled strip, and absent under a pale name and from the
/// light canvas's pale tint.
#[test]
fn a_dark_strip_glows_at_its_foot_under_the_name() {
    let oklch = pm_design::color::to_oklch;
    let dark = Tokens::new(Scheme::Dark, Accessibility::default());
    let light = Tokens::new(Scheme::Light, Accessibility::default());
    let l = &dark.colors.labels;
    for hue in [l.red, l.orange, l.yellow, l.green, l.teal, l.blue, l.violet] {
        let m = dark.strip(hue, StripState::Rest);
        let (body, glow) = (oklch(m.bottom), oklch(m.glow.0));
        let step = glow.0 - body.0;
        assert!((0.05..0.16).contains(&step), "{hue:06x}: {step}");
        let turn = (glow.2 - body.2).abs();
        assert!(turn.min(360. - turn) < 12., "{hue:06x}: its own hue");
        // A collapsed layer's summary marks stand in the band in the name's
        // ink: the glow never costs them contrast, so it is a dark name's.
        let dark_name = oklch(m.foreground).0 < 0.5;
        if dark_name {
            assert!(m.glow.1 > 0.4 && m.glow.1 < 0.8, "{hue:06x}");
        } else {
            assert_eq!(m.glow.1, 0., "{hue:06x}");
        }
        let lit = pm_design::mix(m.bottom, m.glow.0, m.glow.1);
        let (was, is) = (
            contrast(m.foreground, m.bottom),
            contrast(m.foreground, lit),
        );
        assert!(is >= was, "{hue:06x}: marks {was:.2} -> {is:.2}");
        let off = dark.strip(hue, StripState::Disabled);
        assert!(
            off.glow.1 <= m.glow.1 / 3.,
            "{hue:06x}: a disabled strip is dim"
        );
        let chosen = dark.strip(hue, StripState::Selected);
        assert!(oklch(chosen.glow.0).0 >= glow.0, "{hue:06x}");
    }
    for hue in [light.colors.labels.green, light.colors.labels.violet] {
        assert_eq!(light.strip(hue, StripState::Rest).glow.1, 0., "{hue:06x}");
    }
    // The band ends where a name's foot is measured: no name stands on it.
    assert!(pm_design::GLOW_REACH > 0.15 && pm_design::GLOW_REACH < 0.3);
    // Green is the brightest of the slabs, never muted.
    let (green, blue) = (
        dark.strip(l.green, StripState::Rest),
        dark.strip(l.blue, StripState::Rest),
    );
    assert!(oklch(green.bottom).0 > oklch(blue.bottom).0);
    assert!(oklch(green.bottom).1 > 0.16, "vivid: {:06x}", green.bottom);
}

/// A waveform is light caught inside the glass (the owner's reference: pale
/// peach on amber, about 0.09 lighter than the slab once laid on it): on
/// the dark canvas a pale tint lighter than the slab's foot for every hue;
/// on the light canvas a soft mid-tone about 0.12 under it, never dark. The
/// level line is the hue's light tone, never dark either.
#[test]
fn a_waveform_is_light_inside_the_glass() {
    let lightness = |c| pm_design::color::to_oklch(c).0;
    let laid = |m: &Strip, (c, a): (u32, f32)| mix(m.bottom, c, a);
    for scheme in [Scheme::Dark, Scheme::Light] {
        let t = Tokens::new(scheme, Accessibility::default());
        let l = &t.colors.labels;
        for hue in [l.red, l.orange, l.yellow, l.green, l.teal, l.blue, l.violet] {
            let m = t.strip(hue, StripState::Rest);
            let step = lightness(laid(&m, m.wave)) - lightness(m.bottom);
            if scheme == Scheme::Dark {
                assert!((0.06..0.16).contains(&step), "{hue:06x}: {step}");
                assert!(lightness(m.level.0) > 0.85, "{hue:06x}: a pale line");
            } else {
                assert!((-0.16..-0.09).contains(&step), "{hue:06x}: {step}");
                assert!(lightness(m.wave.0) > 0.65 && lightness(m.level.0) > 0.55, "{hue:06x}");
            }
        }
    }
}
/// Two surface tones per appearance (owner, 2026-11-26): the chrome is the
/// window colour as the ground (title bar and sidebar draw that same ground),
/// and light content is solid paper, so Home's sheet, the editor's panels and
/// the viewer's surround are one tone.
#[test]
fn two_surface_tones() {
    for scheme in [Scheme::Light, Scheme::Dark] {
        let t = Tokens::new(scheme, Accessibility::default());
        assert_eq!(
            t.ground(),
            (t.colors.window, t.translucency.window),
            "{scheme:?}"
        );
    }
    let light = Tokens::new(Scheme::Light, Accessibility::default());
    assert_eq!(light.translucency.panel, 1., "light content is solid");
    assert_eq!(
        light.viewer_surround(),
        light.colors.panel,
        "the viewer's surround is the content tone"
    );
}

#[test]
fn strip_radius_does_not_panic_when_panel_radius_is_zero() {
    let mut t = Tokens::new(Scheme::Dark, Accessibility::default());
    t.apply_patch([("metrics.panel_radius", 0.0), ("metrics.inner_radius", 4.0)])
        .unwrap();
    assert_eq!(t.metrics.panel_radius, 0.0);
    assert!(t.metrics.inner_radius > 0.0);
    assert_eq!(t.strip_radius(26.0), 0.0);
}

#[test]
fn window_color_syncs_translucent_ground_and_viewer_surround_honors_patch() {
    let mut t = Tokens::new(Scheme::Dark, Accessibility::default());
    assert!(t.translucent());
    t.apply_patch([("colors.window", 0x121314 as f64)]).unwrap();
    assert_eq!(t.translucency.ground, 0x121314);
    assert_eq!(t.ground().0, 0x121314);

    t.apply_patch([("colors.viewer", 0x223344 as f64)]).unwrap();
    assert_eq!(t.viewer_surround(), 0x223344);

    // Explicit patch to default dark viewer color still uses colors.viewer.
    let mut exact = Tokens::new(Scheme::Dark, Accessibility::default());
    let default_viewer = exact.colors.viewer;
    exact
        .apply_patch([("colors.viewer", default_viewer as f64)])
        .unwrap();
    assert_eq!(exact.viewer_surround(), default_viewer);
}

#[test]
fn extended_patchable_tokens_apply_and_appear_in_schema() {
    let mut t = Tokens::new(Scheme::Dark, Accessibility::default());
    t.apply_patch([
        ("translucency.window", 0.65),
        ("translucency.panel", 0.85),
        ("metrics.dock_gap", 12.0),
        ("metrics.status", 28.0),
        ("metrics.ruler", 20.0),
        ("metrics.playhead", 2.0),
        ("metrics.clip_radius", 6.0),
        ("colors.viewer_guide", 0x11AAFF as f64),
        ("colors.viewer_grid", 0x445566 as f64),
    ])
    .unwrap();
    assert!((t.translucency.window - 0.65).abs() < 1e-6);
    assert!((t.translucency.panel - 0.85).abs() < 1e-6);
    assert_eq!(t.metrics.dock_gap, 12.0);
    assert_eq!(t.metrics.status, 28.0);
    assert_eq!(t.metrics.ruler, 20.0);
    assert_eq!(t.metrics.playhead, 2.0);
    assert_eq!(t.metrics.clip_radius, 6.0);
    assert_eq!(t.colors.viewer_guide, 0x11AAFF);
    assert_eq!(t.colors.viewer_grid, 0x445566);

    assert!(t.apply_patch([("translucency.window", 1.5)]).is_err());
    assert!(t.apply_patch([("translucency.panel", -0.1)]).is_err());

    let schema = t.schema();
    for key in [
        "translucency.window",
        "translucency.panel",
        "metrics.dock_gap",
        "metrics.status",
        "metrics.ruler",
        "metrics.playhead",
        "metrics.clip_radius",
        "colors.viewer_guide",
        "colors.viewer_grid",
    ] {
        assert!(
            schema.iter().any(|e| e.name == key),
            "missing {key} from schema"
        );
    }
}
