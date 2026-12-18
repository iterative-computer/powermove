use super::*;
use crate::{Commit, Op, Props, Surface};
use accesskit::{Action, Live, NodeId, Role, Toggled};
use pm_design::{Accessibility, Material, Scheme, Tokens};
use serde_json::{Value, json};
use std::sync::Arc;

fn tokens() -> Tokens {
    Tokens::new(Scheme::Light, Accessibility::default())
}
// Synthetic host token table. Production must obtain these from the pm-design lane.
fn table(t: &Tokens) -> DesignTokenTable {
    let mut v = serde_json::to_value(t).unwrap();
    for (name, number) in [
        ("tree_indent", 16.),
        ("group_radius", 10.),
        ("form_row", 40.),
        ("gizmo_handle", 7.),
        ("gizmo_keyline", 1.),
        ("rotation_stem", 18.),
        ("anchor_mark", 11.),
        ("tangent_end", 6.),
        ("checker", 8.),
    ] {
        v["metrics"][name] = json!(number);
    }
    v["motion"]["wheel_rest"] = json!(0.5);
    v["motion"]["overlay_idle"] = json!(2.);
    DesignTokenTable::from_host(v)
}
fn props(v: Value) -> Props {
    v.as_object().unwrap().clone()
}
fn surface(kind: Component, extra: Value) -> Surface {
    let mut s = Surface::default();
    let mut patch = props(
        json!({"data-pm-component": serde_json::to_value(kind).unwrap(), "label":"Authored label", "binding":"property",
        "metadata":{"pmKit":{"kind":"transform"}},
        "style":{"minWidth":{"token":"metrics.hit"},"minHeight":{"token":"metrics.hit"}}}),
    );
    patch.extend(props(extra));
    let primitive = match kind {
        Component::ColourPopover => "anchored",
        Component::NumberField | Component::TextField => "input",
        _ => "div",
    };
    if kind == Component::ColourPopover {
        patch.insert("anchor".into(), json!(0));
    }
    s.apply(Commit {
        base_revision: 0,
        ops: vec![
            Op::Create {
                id: 1,
                r#type: primitive.into(),
            },
            Op::SetProps { id: 1, patch },
            Op::InsertBefore {
                parent: 0,
                id: 1,
                before: None,
            },
        ],
    })
    .unwrap();
    s
}
fn patch(s: &mut Surface, v: Value) {
    s.apply(Commit {
        base_revision: s.revision(),
        ops: vec![Op::SetProps {
            id: 1,
            patch: props(v),
        }],
    })
    .unwrap();
}
fn panel(s: Surface, t: &Tokens) -> Panel {
    Panel::prepare_with_token_table(Arc::new(s), t, &table(t), &Layout::new(), Some(1), true)
}
fn ax(p: &Panel, id: u64) -> &accesskit::Node {
    &p.accessibility
        .nodes
        .iter()
        .find(|(n, _)| *n == NodeId(id))
        .unwrap()
        .1
}
macro_rules! component {
    ($test:ident, $kind:ident, $role:ident, $widget:ident) => {
        #[test]
        fn $test() {
            let p = panel(surface(Component::$kind, json!({})), &tokens());
            assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
            assert_eq!(ax(&p, 1).role(), Role::$role);
            assert_eq!(ax(&p, 1).label(), Some("Authored label"));
            assert_eq!(p.components[&1].widget, Widget::$widget);
        }
    };
}
component!(secure_field_ax, SecureField, PasswordInput, SecureTextField);
component!(group_card_ax, FormGroup, Group, FormGroup);
component!(form_row_ax, FormRow, Group, FormRow);
component!(colour_popover_ax, ColourPopover, Dialog, ColourPopover);
component!(gizmo_handle_ax, ViewerGizmo, Button, ViewerGizmo);
component!(viewer_overlay_ax, ViewerOverlay, Group, ViewerOverlay);
component!(banner_ax, Banner, Status, Banner);
component!(push_button_ax, PushButton, Button, PushButton);

#[test]
fn switch_requires_top_level_settings_root_and_is_a_regular_native_switch() {
    let mut s = surface(Component::Switch, json!({"value":true}));
    assert!(
        validate_panel(&s, &tokens(), &Layout::new())
            .iter()
            .any(|d| d.code == "switchOutsideSettings")
    );
    patch(&mut s, json!({"metadata":{"hostWindow":"settings"}}));
    let p = panel(s, &tokens());
    assert!(p.diagnostics.is_empty());
    assert_eq!(p.components[&1].widget, Widget::Switch);
    assert_eq!(ax(&p, 1).role(), Role::Switch);
    assert_eq!(ax(&p, 1).toggled(), Some(Toggled::True));
    assert!(ax(&p, 1).supports_action(Action::Click));
    let mut nested = surface(Component::FormGroup, json!({}));
    nested.apply(Commit {base_revision:1,ops:vec![Op::Create{id:2,r#type:"div".into()},
        Op::SetProps{id:2,patch:props(json!({"data-pm-component":"switch","label":"Bad switch","metadata":{"hostWindow":"settings"},"style":{"minWidth":{"token":"metrics.hit"},"minHeight":{"token":"metrics.hit"}}}))},
        Op::InsertBefore{parent:1,id:2,before:None}]}).unwrap();
    assert!(
        validate_panel(&nested, &tokens(), &Layout::new())
            .iter()
            .any(|d| d.id == 2 && d.code == "switchOutsideSettings")
    );
}
#[test]
fn a_sheet_row_takes_a_switch() {
    let mut sheet = surface(Component::SheetAnchor, json!({}));
    sheet.apply(Commit {base_revision:1,ops:vec![Op::Create{id:2,r#type:"div".into()},
        Op::SetProps{id:2,patch:props(json!({"data-pm-component":"switch","label":"Motion Blur","value":true,"style":{"minWidth":{"token":"metrics.hit"},"minHeight":{"token":"metrics.hit"}}}))},
        Op::InsertBefore{parent:1,id:2,before:None}]}).unwrap();
    assert!(
        !validate_panel(&sheet, &tokens(), &Layout::new())
            .iter()
            .any(|d| d.code == "switchOutsideSettings")
    );
}
#[test]
fn secure_field_never_projects_values_or_text_actions() {
    let p = panel(
        surface(
            Component::SecureField,
            json!({"value":"synthetic-sensitive-text","control":"text"}),
        ),
        &tokens(),
    );
    assert_eq!(ax(&p, 1).value(), None);
    assert!(!ax(&p, 1).supports_action(Action::SetValue));
    assert!(ax(&p, 1).supports_action(Action::Focus));
    assert!(
        p.diagnostics
            .iter()
            .any(|d| d.code == "secureValueOnSurface")
    );
}
/// A host table from an older pm-design that lacks `name` (`group.field`).
fn table_without(t: &Tokens, name: &str) -> DesignTokenTable {
    let mut v = serde_json::to_value(t).unwrap();
    let (group, field) = name.split_once('.').unwrap();
    v[group].as_object_mut().unwrap().remove(field);
    DesignTokenTable::from_host(v)
}
#[test]
fn current_design_tokens_resolve_without_a_host_table() {
    let p = Panel::prepare(
        Arc::new(surface(Component::FormGroup, json!({}))),
        &tokens(),
        &Layout::new(),
        None,
        false,
    );
    assert!(!p.diagnostics.iter().any(|d| d.code == "missingDesignToken"));
}
#[test]
fn a_zero_least_size_is_structural_and_other_literals_are_not() {
    let codes = |style: Value| {
        let mut s = surface(Component::FormGroup, json!({}));
        patch(&mut s, json!({ "style": style }));
        validate_panel(&s, &tokens(), &Layout::new())
            .into_iter()
            .filter(|d| d.code == "nonTokenValue")
            .count()
    };
    assert_eq!(codes(json!({"minWidth": 0, "minHeight": 0})), 0);
    assert_eq!(codes(json!({"minWidth": 12})), 1);
    assert_eq!(codes(json!({"maxWidth": 0})), 1);
}
#[test]
fn missing_tokens_are_explicit_and_never_replaced_with_literals() {
    let t = tokens();
    let p = Panel::prepare_with_token_table(
        Arc::new(surface(Component::FormGroup, json!({}))),
        &t,
        &table_without(&t, "metrics.group_radius"),
        &Layout::new(),
        None,
        false,
    );
    assert_eq!(p.components[&1].radius, None);
    assert!(
        p.diagnostics
            .iter()
            .any(|d| d.prop == "metrics.group_radius" && d.code == "missingDesignToken")
    );
    let Decoration::FormGroup { radius, .. } = &p.decorations[&1] else {
        panic!()
    };
    assert_eq!(radius.value, None);
    for value in [json!(-1), json!(0), json!("0.5"), Value::Null] {
        let bad = DesignTokenTable::from_host(json!({"motion":{"wheel_rest":value}}));
        assert_eq!(bad.metric(WHEEL_REST_TOKEN), None);
    }
}
#[test]
fn group_cards_follow_scheme_and_increase_contrast_without_a_normal_border() {
    for scheme in [Scheme::Light, Scheme::Dark] {
        for contrast in [false, true] {
            let t = Tokens::new(
                scheme,
                Accessibility {
                    increase_contrast: contrast,
                    ..Accessibility::default()
                },
            );
            let p = panel(surface(Component::FormGroup, json!({})), &t);
            let r = &p.components[&1];
            // A soft neutral card in both appearances (p0-decisions, design system).
            assert_eq!(r.background, t.colors.fill);
            assert_eq!(r.radius, Some(10.));
            assert_eq!(r.draw_border, contrast);
            assert_eq!(r.border, t.metrics.border);
            assert_eq!(r.border_color, t.colors.separator);
        }
    }
}
#[test]
fn all_field_borders_follow_increase_contrast() {
    for contrast in [false, true] {
        let t = Tokens::new(
            Scheme::Dark,
            Accessibility {
                increase_contrast: contrast,
                ..Accessibility::default()
            },
        );
        for kind in [
            Component::NumberField,
            Component::TextField,
            Component::SecureField,
            Component::PopUpButton,
            Component::SegmentedControl,
        ] {
            let r = Recipe::new(kind, &t, false);
            assert_eq!(r.draw_border, contrast);
            assert_eq!(r.border, t.metrics.border);
        }
    }
}
#[test]
fn colour_well_and_popover_use_native_recipe_with_exact_geometry() {
    let t = tokens();
    let p = panel(
        surface(
            Component::ColourWell,
            json!({"metadata":{"pmKit":{"minimal":true}}}),
        ),
        &t,
    );
    assert_eq!(p.components[&1].width, None);
    assert_eq!(p.components[&1].visual_height, None);
    assert_eq!(p.components[&1].radius, None);
    let standard = panel(surface(Component::ColourWell, json!({})), &t);
    assert_eq!(standard.components[&1].width, Some(t.metrics.field));
    let Decoration::ColourWell { minimal, checker } = &p.decorations[&1] else {
        panic!()
    };
    assert!(*minimal);
    assert_eq!(checker.value, Some(8.));
    let p = panel(
        surface(
            Component::ColourPopover,
            json!({"metadata":{"pmKit":{"fill":true}}}),
        ),
        &t,
    );
    let Decoration::ColourPopover(c) = &p.decorations[&1] else {
        panic!()
    };
    assert!(c.fill_modes);
    assert_eq!(c.sb_height, t.metrics.popover_width / 2.);
    assert_eq!(
        (c.thumb, c.ring, c.slider_track, c.slider_thumb, c.row_gap),
        (12., 2., 12., 16., 10.)
    );
    assert_eq!(c.recent_limit, 8);
    assert_eq!(c.sampler_label, "Pick a Colour From the Screen");
    assert_eq!(p.components[&1].material, Material::Glass);
    assert_eq!(p.components[&1].content_material, Material::Solid);
}
#[test]
fn gizmo_variants_use_dark_tokens_and_display_points_in_both_schemes() {
    for kind in ["transform", "rotation", "anchor", "path-vertex", "tangent"] {
        for scheme in [Scheme::Light, Scheme::Dark] {
            let t = Tokens::new(scheme, Accessibility::default());
            let p = panel(
                surface(
                    Component::ViewerGizmo,
                    json!({"metadata":{"pmKit":{"kind":kind,"selected":true}}}),
                ),
                &t,
            );
            assert!(p.diagnostics.is_empty());
            let Decoration::ViewerGizmo(g) = &p.decorations[&1] else {
                panic!()
            };
            assert!(g.display_scaled);
            assert_eq!(g.keyline.value, Some(1.));
            assert!(p.over_image.contains(&1));
            let dark = Tokens::new(Scheme::Dark, t.accessibility);
            if kind == "transform" {
                assert_eq!(g.fill, dark.colors.accent);
                assert_eq!(g.stroke, dark.colors.viewer);
                assert_eq!(g.size.value, Some(7.));
            }
            if kind == "rotation" {
                assert_eq!(g.stem.as_ref().unwrap().value, Some(18.));
                assert_eq!(g.accent_stroke, Some(1.5));
            }
            if kind == "anchor" {
                assert_eq!(g.inner_ring, Some(1.));
            }
        }
    }
}
#[test]
fn overlay_dark_palette_includes_plain_descendants_and_accessibility_fallbacks() {
    for contrast in [false, true] {
        for transparency in [false, true] {
            for motion in [false, true] {
                let t = Tokens::new(
                    Scheme::Light,
                    Accessibility {
                        increase_contrast: contrast,
                        reduce_transparency: transparency,
                        reduce_motion: motion,
                    },
                );
                let mut s = surface(Component::ViewerOverlay, json!({}));
                s.apply(Commit {
                    base_revision: 1,
                    ops: vec![
                        Op::Create {
                            id: 2,
                            r#type: "text".into(),
                        },
                        Op::InsertBefore {
                            parent: 1,
                            id: 2,
                            before: None,
                        },
                    ],
                })
                .unwrap();
                let p = panel(s, &t);
                let dark = Tokens::new(Scheme::Dark, t.accessibility);
                assert_eq!(p.over_image.iter().copied().collect::<Vec<_>>(), vec![1, 2]);
                assert_eq!(p.components[&1].background, dark.colors.floating);
                assert_eq!(
                    p.components[&1].material,
                    if transparency {
                        Material::Solid
                    } else {
                        Material::Glass
                    }
                );
                assert_eq!(
                    p.components[&1].motion,
                    Transition::CrossFade {
                        duration: if motion {
                            t.motion.reduced
                        } else {
                            t.motion.enter
                        }
                    }
                );
            }
        }
    }
}
#[test]
fn banners_announce_with_severity_and_inline_material() {
    for (severity, live) in [
        ("info", Live::Polite),
        ("warning", Live::Polite),
        ("error", Live::Assertive),
    ] {
        let p = panel(
            surface(
                Component::Banner,
                json!({"metadata":{"pmKit":{"severity":severity}}}),
            ),
            &tokens(),
        );
        assert_eq!(ax(&p, 1).live(), Some(live));
    }
    let p = panel(
        surface(
            Component::Banner,
            json!({"metadata":{"pmKit":{"placement":"inline"}}}),
        ),
        &tokens(),
    );
    assert_eq!(p.components[&1].material, Material::Solid);
    assert!(!p.over_image.contains(&1));
}
#[test]
fn tree_indent_resolves_named_token_and_disclosure_geometry() {
    let t = tokens();
    let p = panel(surface(Component::TreeItem, json!({})), &t);
    let Decoration::Tree {
        indent,
        disclosure_size,
        hit,
        leading,
    } = &p.decorations[&1]
    else {
        panic!()
    };
    assert_eq!(indent.name, TREE_INDENT_TOKEN);
    assert_eq!(indent.value, Some(16.));
    assert_eq!(*disclosure_size, t.metrics.symbol_inline);
    assert_eq!(*hit, t.metrics.hit);
    assert_eq!(
        *leading,
        t.metrics.inset - (t.metrics.hit - t.metrics.symbol_inline) / 2.
    );
}
#[test]
fn native_recipes_have_no_literal_visual_assignments() {
    let source = include_str!("recipe.rs");
    let literals: Vec<_> = source
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(|l| l.split(|c: char| !c.is_ascii_alphanumeric() && c != '_'))
        .filter(|w| w.starts_with(|c: char| c.is_ascii_digit()))
        .collect();
    assert!(literals.is_empty(), "{literals:?}");
    // New geometry is expressed by named tokens or the exact arithmetic approved
    // in inspector.md §7. There are no hex literals or fallback token values.
    let source = include_str!("additions.rs");
    assert!(!source.contains("0x"));
    assert!(!source.contains("unwrap_or(16"));
    assert!(!source.contains("unwrap_or(0.5"));
}

#[test]
fn empty_state_symbol_is_decorative_in_ax() {
    let mut s = surface(Component::EmptyState, json!({}));
    s.apply(Commit{base_revision:1,ops:vec![Op::Create{id:2,r#type:"div".into()},Op::SetProps{id:2,patch:props(json!({"data-pm-slot":"symbol","metadata":{"pmKit":{"symbol":"sidebar.trailing","decorative":true}}}))},Op::InsertBefore{parent:1,id:2,before:None}]}).unwrap();
    let p = panel(s, &tokens());
    assert!(ax(&p, 2).is_hidden());
    assert_eq!(ax(&p, 1).role(), Role::Group);
    let Decoration::EmptyState {
        symbol_size,
        symbol_color,
    } = &p.decorations[&1]
    else {
        panic!()
    };
    assert_eq!(*symbol_size, tokens().metrics.symbol_panel * 2.);
    assert_eq!(*symbol_color, tokens().colors.muted);
}
#[test]
fn menu_presentation_is_published_with_separators_details_and_measurement_sample() {
    let p = panel(
        surface(
            Component::PopUpButton,
            json!({"metadata":{"pmKit":{"widthSample":"Auto (Quarter)","menu":[{"v":null,"label":"Auto","detail":"Lowers resolution while playing to keep up"},{"separator":true},{"v":false,"label":"Full","keyEquivalent":"⌘1"}]}}}),
        ),
        &tokens(),
    );
    let Decoration::PopUpButton { menu, width_sample } = &p.decorations[&1] else {
        panic!()
    };
    assert_eq!(width_sample.as_deref(), Some("Auto (Quarter)"));
    assert_eq!(menu[0].value, Some(Value::Null));
    assert_eq!(
        menu[0].detail.as_deref(),
        Some("Lowers resolution while playing to keep up")
    );
    assert!(menu[1].separator && menu[1].disabled);
    assert_eq!(menu[1].value, None);
    assert_eq!(menu[2].value, Some(json!(false)));
    assert_eq!(menu[2].key_equivalent.as_deref(), Some("⌘1"));
}
#[test]
fn increase_contrast_gizmo_keylines_and_reduced_overlay_deadlines_follow_tokens() {
    let t = Tokens::new(
        Scheme::Light,
        Accessibility {
            increase_contrast: true,
            reduce_motion: true,
            reduce_transparency: false,
        },
    );
    let p = panel(surface(Component::ViewerGizmo, json!({})), &t);
    let Decoration::ViewerGizmo(g) = &p.decorations[&1] else {
        panic!()
    };
    assert_eq!(g.keyline.value, Some(f64::from(t.metrics.border)));
    let p = panel(surface(Component::ViewerOverlay, json!({})), &t);
    let Decoration::ViewerOverlay { enter, exit, .. } = &p.decorations[&1] else {
        panic!()
    };
    assert_eq!((*enter, *exit), (t.motion.reduced, t.motion.reduced));
}
#[test]
fn active_dark_theme_patches_survive_over_image_recipe_publication() {
    let t = tokens();
    let mut dark = Tokens::new(Scheme::Dark, t.accessibility);
    dark.apply_patch([("colors.floating", f64::from(0x353535))])
        .unwrap();
    let s = surface(Component::ViewerOverlay, json!({}));
    let p = Panel::prepare_with_palettes(
        Arc::new(s),
        &t,
        &dark,
        &table(&t),
        &Layout::new(),
        None,
        true,
    );
    assert_eq!(p.components[&1].background, dark.colors.floating);
    let s = surface(Component::ViewerOverlay, json!({}));
    let p = panel(s, &dark);
    assert_eq!(p.components[&1].background, dark.colors.floating);
}

#[test]
fn review_followups_use_gizmo_tokens_and_selected_tangent_colours() {
    for scheme in [Scheme::Light, Scheme::Dark] {
        for increase_contrast in [false, true] {
            let mut t = Tokens::new(
                scheme,
                Accessibility {
                    increase_contrast,
                    ..Default::default()
                },
            );
            t.metrics.gizmo_handle = 13.;
            t.metrics.tangent_end = 11.;
            t.metrics.gizmo_keyline = 3.;
            for (kind, selected, hovered, expected_size) in [
                ("path-vertex", false, false, 13.),
                ("path-vertex", true, true, 15.),
                ("tangent", false, false, 11.),
            ] {
                let s = surface(
                    Component::ViewerGizmo,
                    json!({"metadata":{"pmKit":{"kind":kind,"selected":selected,"hovered":hovered,"position":{"x":-10.25,"y":21.125}}}}),
                );
                let p = Panel::prepare(Arc::new(s), &t, &Layout::new(), None, false);
                let Decoration::ViewerGizmo(g) = &p.decorations[&1] else {
                    panic!()
                };
                assert_eq!(g.size.value, Some(expected_size));
                assert_eq!(g.keyline.value, Some(3.));
                assert_eq!(g.position, Some((-10.25, 21.125)));
                let dark = Tokens::new(Scheme::Dark, t.accessibility);
                assert_eq!(
                    g.stroke,
                    if kind == "tangent" {
                        dark.colors.secondary
                    } else if selected {
                        dark.colors.selected_text
                    } else {
                        dark.colors.accent
                    }
                );
                assert_eq!(
                    g.fill,
                    if selected {
                        dark.colors.accent
                    } else {
                        dark.colors.floating
                    }
                );
            }
        }
    }
}
#[test]
fn review_recovery_empty_symbol_uses_warning_without_changing_default_empty_states() {
    let t = tokens();
    for (metadata, expected) in [
        (json!({}), t.colors.muted),
        (json!({"pmKit":{"severity":"warning"}}), t.colors.warning),
    ] {
        let p = panel(
            surface(Component::EmptyState, json!({"metadata":metadata})),
            &t,
        );
        let Decoration::EmptyState { symbol_color, .. } = p.decorations[&1] else {
            panic!()
        };
        assert_eq!(symbol_color, expected);
    }
}
#[test]
fn review_banner_symbols_use_severity_and_dark_palette_only_over_media() {
    let t = tokens();
    let dark = Tokens::new(Scheme::Dark, t.accessibility);
    for placement in ["inline", "viewer"] {
        for severity in ["info", "warning", "error"] {
            let p = panel(
                surface(
                    Component::Banner,
                    json!({"metadata":{"pmKit":{"placement":placement,"severity":severity}}}),
                ),
                &t,
            );
            let Decoration::Banner {
                symbol_color,
                symbol_size,
                announcement,
                ..
            } = p.decorations[&1]
            else {
                panic!()
            };
            let c = if placement == "viewer" {
                &dark.colors
            } else {
                &t.colors
            };
            assert_eq!(
                symbol_color,
                match severity {
                    "warning" => c.warning,
                    "error" => c.danger,
                    _ => c.secondary,
                }
            );
            assert_eq!(symbol_size, t.metrics.symbol_inline);
            assert_eq!(
                announcement,
                if severity == "error" {
                    Announcement::High
                } else {
                    Announcement::Medium
                }
            );
        }
    }
}

#[test]
fn compact_composition_tab_hit_targets_are_scoped_to_the_tab_recipe() {
    let t = tokens();
    for (metadata, role, hit, valid) in [
        (json!({}), "button", 16., false),
        (json!({"compositionTabClose":{}}), "button", 16., true),
        (json!({"compositionTabClose":{}}), "button", 15., false),
        (json!({"compositionTab":true}), "tab", 22., true),
        (json!({"compositionTab":true}), "tab", 21., false),
    ] {
        let s = surface(
            Component::ToolbarItem,
            json!({"metadata":metadata,"role":role}),
        );
        let layout = Layout::from([(1, accesskit::Rect::new(0., 0., hit, hit))]);
        let diagnostics = validate_panel(&s, &t, &layout);
        assert_eq!(
            diagnostics.iter().any(|d| d.code == "smallHitTarget"),
            !valid,
            "{diagnostics:?}"
        );
    }
}
