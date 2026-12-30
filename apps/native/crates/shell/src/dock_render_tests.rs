//! In-memory paint and input on TestPlatform. The canvas probes read the
//! same frame and content mask used when staging an AppKit slot.
use super::*;
use gpui::{AppContext, HeadlessAppContext, TouchPhase, size};
use pm_design::{Accessibility, Scheme};
use std::{cell::Cell, sync::Arc};

const PANELS: [&str; 5] = ["ext.logos", "fxbrowser", "easing", "ext.pixel", "ext.notes"];
type Probe = (String, Bounds<Pixels>, Bounds<Pixels>);

struct DockFixture(Rc<RefCell<Vec<Probe>>>, bool, RefCell<crate::integration::HeaderPlans>);

impl crate::integration::Integration for DockFixture {
    fn observe(&self, _: &mut Context<Editor>) {}
    fn panel_header_plans(&self, _: &App) -> crate::integration::HeaderPlans {
        self.2.borrow().clone()
    }
    fn publish_panel_header_regions(&self, facts: Vec<serde_json::Value>, _: &mut App) {
        *self.2.borrow_mut() = facts.iter().map(|region| {
            let tabs: Vec<_> = region["tabs"].as_array().unwrap().iter().map(|tab| {
                (tab["id"].as_str().unwrap().to_owned(), tab["title"].as_str().unwrap().to_owned())
            }).collect();
            (region["key"].as_str().unwrap().to_owned(), (tabs.clone(), tabs))
        }).collect();
    }
    fn command(&self, _: &Command, _: &mut Window, _: &mut App) -> bool {
        false
    }
    fn panel(&self, id: &str, rect: Rect, _: &mut Window, _: &mut App) -> Option<AnyElement> {
        let index = PANELS.iter().position(|panel| *panel == id)?;
        let id = id.to_owned();
        let label = [
            "Commons Logos",
            "Search effects    ▾ All",
            "Apply Curve",
            "Mirage screen",
            "Motion Notes",
        ][index];
        let probes = self.0.clone();
        let header = Tokens::new(Scheme::Dark, Accessibility::default())
            .metrics
            .header;
        Some(
            div()
                .relative()
                .h(px((rect.h - header).max(0.)))
                .w_full()
                .child(
                    div()
                        .absolute()
                        .top(px(6.))
                        .left(px(10.))
                        .w(px(155.))
                        .h(px(24.))
                        .rounded(px(4.))
                        .bg(hsla(0.59, 0.45, 0.46, 1.0))
                        .text_color(rgb(0xffffff))
                        .child(label)
                        .child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, _, window, _| {
                                    probes.borrow_mut().push((
                                        id.clone(),
                                        bounds,
                                        window.content_mask().bounds,
                                    ));
                                },
                            )
                            .absolute()
                            .inset_0(),
                        ),
                )
                .into_any_element(),
        )
    }
    fn header(
        &self,
        id: &str,
        _: Rect,
        tabbed: bool,
        _: &mut Window,
        _: &mut App,
    ) -> Option<AnyElement> {
        if !self.1 || (!tabbed && !["scopes", "easing"].contains(&id)) {
            return None;
        }
        let controls: &[(&str, f32)] = match id {
            "agent" => &[("Threads", 94.), ("+", 26.)],
            "scopes" => &[("Waveform", 80.), ("More", 24.)],
            "easing" => &[("Easing", 60.)],
            "assets" => &[("List", 26.), ("Grid", 26.), ("Search Media", 24.), ("Add", 24.)],
            _ => return None,
        };
        let probes = self.0.clone();
        Some(
            div()
                .flex()
                .h_full()
                .children(controls.iter().map(|&(label, width)| {
                    let probes = probes.clone();
                    div()
                        .relative()
                        .flex_none()
                        .w(px(width))
                        .h_full()
                        .child(label)
                        .child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, _, window, _| {
                                    probes.borrow_mut().push((
                                        label.into(),
                                        bounds,
                                        window.content_mask().bounds,
                                    ));
                                },
                            )
                            .absolute()
                            .inset_0(),
                        )
                }))
                .into_any_element(),
        )
    }
    fn window_panel_ready(&self, id: &str, _: &App) -> bool {
        PANELS.contains(&id)
    }
    fn contributed_panels(&self, _: &App) -> Vec<(String, String)> {
        [
            ("ext.logos", "Commons Logos"),
            ("ext.pixel", "Pixel comparison"),
            ("ext.notes", "Motion Notes"),
        ]
        .map(|(id, title)| (id.into(), title.into()))
        .into()
    }
    fn project_id(&self, _: &App) -> Option<String> {
        None
    }
    fn status(&self, _: &App) -> String {
        String::new()
    }
    fn drop_paths(&self, _: Vec<std::path::PathBuf>, _: &mut App) {}
}

#[gpui::test]
fn solo_scopes_header_shows_the_shell_title_and_custom_controls(cx: &mut gpui::TestAppContext) {
    let probes = Rc::new(RefCell::new(Vec::new()));
    let recorded = probes.clone();
    let (view, cx) = cx.add_window_view(|_, cx| {
        let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
        let mut editor = Editor::new(tokens, None, cx);
        editor.integration = Some(Rc::new(DockFixture(recorded, true, RefCell::default())));
        let right = editor
            .layout
            .docks
            .iter_mut()
            .find(|dock| dock.id == "right")
            .unwrap();
        right.groups = vec![layout::Group {
            tabs: vec!["scopes".into()],
            active: 0,
            size: None,
            collapsed: false,
        }];
        editor
    });
    cx.run_until_parked();
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    view.read_with(cx, |editor, _| {
        let (dock, group, _) = editor.layout.find("scopes").unwrap();
        assert_eq!(editor.rendered_tab_labels[&(dock, group)].len(), 1);
        assert!(editor.painted_header_tabs.borrow().contains_key(&(dock, group)));
    });
    assert!(probes.borrow().iter().any(|(label, _, _)| label == "Waveform"));
}

/// An extension's panel has the whole window: nothing of the standard
/// interface is laid out, and its layout is as it was when it returns,
/// whether the interface was ended or its extension went away.
#[gpui::test]
fn a_custom_interface_has_the_whole_window_and_leaves_the_layout_alone(cx: &mut gpui::TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
        let mut editor = Editor::new(tokens, None, cx);
        editor.integration = Some(Rc::new(DockFixture(Rc::default(), true, RefCell::default())));
        editor
    });
    cx.run_until_parked();
    let standard = view.read_with(cx, |editor, _| (editor.layout.clone(), editor.panel_order.clone()));
    let show = |panel: Option<&str>, cx: &mut gpui::VisualTestContext| {
        view.update(cx, |editor, cx| {
            editor.chrome.window = panel.map(|panel| crate::control_plane::WindowInterface {
                panel: panel.into(),
                navigation: true,
            });
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            (editor.window_owned.clone(), editor.panel_order.clone(), editor.layout.clone())
        })
    };
    let (owner, order, layout) = show(Some("ext.notes"), cx);
    assert_eq!(owner.as_deref(), Some("ext.notes"));
    assert_eq!(order, ["ext.notes"]);
    assert_eq!(layout, standard.0);
    // It is where agents read, press and capture it; what it covers is not.
    view.read_with(cx, |editor, cx| {
        let rect = editor.panel_rect("ext.notes").unwrap();
        assert!(rect == editor.dock_bounds && rect.w > 0. && rect.h > 0.);
        assert!(editor.panel_rect("viewer").is_none() && editor.panel_rect("timeline").is_none());
        assert_eq!(editor.layout_digest(cx)["window"], "ext.notes");
    });
    // Removed, turned off or broken: never an empty window.
    let (owner, order, _) = show(Some("ext.gone"), cx);
    assert_eq!((owner, order), (None, standard.1.clone()));
    show(Some("ext.notes"), cx);
    let (owner, order, layout) = show(None, cx);
    assert_eq!((owner, order, layout), (None, standard.1, standard.0));
    view.read_with(cx, |editor, _| assert!(editor.panel_rect("viewer").is_some()));
}

/// All windows write one live file, so each change to a project's own
/// interface asks to be put on its shelf, once, whether or not the window is
/// ever in front.
#[gpui::test]
fn a_changed_project_interface_asks_for_its_shelf_once(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("pm-unshelved-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (view, cx) = cx.add_window_view(|_, cx| {
        let mut editor = Editor::new(Tokens::new(Scheme::Dark, Accessibility::default()), None, cx);
        editor.session_path = Some(dir.join("session.json"));
        editor
    });
    view.update(cx, |editor, _| {
        assert!(!editor.interface_to_shelve(), "no project");
        editor.open_project = Some("a".into());
        assert!(!editor.interface_to_shelve(), "Powermove's own");
        editor.interface_project = Some("b".into());
        assert!(!editor.interface_to_shelve(), "another project's, on its way out");
        editor.interface_project = Some("a".into());
        assert!(editor.interface_to_shelve() && !editor.interface_to_shelve());
        editor.persist_interface_mod();
        assert!(editor.interface_to_shelve() && !editor.interface_to_shelve());
    });
    let _ = std::fs::remove_dir_all(dir);
}

/// A panel alone in its place shows the tab about to join it, also when it
/// draws its own header.
#[gpui::test]
fn a_lone_panel_with_its_own_header_takes_a_tab(cx: &mut gpui::TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
        let mut editor = Editor::new(tokens, None, cx);
        editor.integration = Some(Rc::new(DockFixture(Rc::default(), true, RefCell::default())));
        let right = editor.layout.docks.iter_mut().find(|dock| dock.id == "right").unwrap();
        right.groups = ["easing", "agent"]
            .map(|id| layout::Group { tabs: vec![id.into()], active: 0, size: None, collapsed: false })
            .into();
        editor
    });
    cx.run_until_parked();
    view.read_with(cx, |editor, _| {
        for id in ["easing", "agent"] {
            let (dock, group, _) = editor.layout.find(id).unwrap();
            let strip = editor.strips.get(&(dock, group)).unwrap_or_else(|| panic!("{id} takes no tab"));
            assert!(strip.lone.is_some() && strip.tabs.len() == 1, "{id}");
        }
    });
}

#[gpui::test]
fn narrow_agent_stack_keeps_both_header_controls_inside_the_panel(cx: &mut gpui::TestAppContext) {
    assert_tabbed_header_fits(cx, 0, "agent", &["Threads", "+"]);
}

#[gpui::test]
fn tabbed_project_header_keeps_all_four_controls_visible(cx: &mut gpui::TestAppContext) {
    assert_tabbed_header_fits(cx, 1, "assets", &["List", "Grid", "Search Media", "Add"]);
}

/// Showing another tab moves nothing: neither the tabs nor the “…” that ends
/// their row, whatever tools the panel shown has and however narrow it is.
#[gpui::test]
fn showing_another_tab_moves_none(cx: &mut gpui::TestAppContext) {
    for width in [480., 330., 220.] {
        let probes = Rc::new(RefCell::new(Vec::new()));
        let (view, cx) = cx.add_window_view(|_, cx| {
            let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
            let mut editor = Editor::new(tokens, None, cx);
            editor.integration = Some(Rc::new(DockFixture(probes, true, RefCell::default())));
            editor.layout.close_panel("assets").unwrap();
            let right = editor.layout.docks.iter_mut().find(|dock| dock.id == "right").unwrap();
            right.size = Some(width);
            right.groups = vec![layout::Group {
                tabs: ["agent", "assets", "notes"].map(str::to_owned).into(),
                active: 0,
                size: None,
                collapsed: false,
            }];
            editor
        });
        let mut rows = vec![];
        for active in [0, 1, 2, 0] {
            view.update(cx, |editor, cx| {
                let (dock, group, _) = editor.layout.find("agent").unwrap();
                editor.layout.docks[dock].groups[group].active = active;
                cx.notify();
            });
            for _ in 0..3 {
                cx.run_until_parked();
                view.update(cx, |_, cx| cx.notify());
            }
            cx.run_until_parked();
            let tabs: Vec<_> = view.read_with(cx, |editor, _| {
                let (dock, group, _) = editor.layout.find("agent").unwrap();
                editor.rendered_tab_labels[&(dock, group)]
                    .iter()
                    .map(|label| (label.left, label.tab_width))
                    .collect()
            });
            rows.push((tabs, cx.debug_bounds("panel-options-agent")));
            assert!(rows[0].1.is_some(), "“…” shows for every panel");
        }
        if width > 300. {
            assert!(rows.iter().all(|row| *row == rows[0]), "{width} pt: {rows:?}");
        } else {
            // A strip that scrolls brings the tab shown into view; its tabs
            // keep their widths.
            let widths = |row: usize| rows[row].0.iter().map(|tab| tab.1).collect::<Vec<_>>();
            assert!((0..4).all(|row| widths(row) == widths(0) || widths(row).len() != widths(0).len()));
            assert!(rows.iter().all(|row| row.1 == rows[0].1));
        }
    }
}

fn assert_tabbed_header_fits(cx: &mut gpui::TestAppContext, active: usize, id: &str, labels: &[&str]) {
    let probes = Rc::new(RefCell::new(Vec::new()));
    let recorded = probes.clone();
    let (view, cx) = cx.add_window_view(|_, cx| {
        let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
        let mut editor = Editor::new(tokens, None, cx);
        editor.integration = Some(Rc::new(DockFixture(recorded, true, RefCell::default())));
        editor.layout.close_panel("assets").unwrap();
        let right = editor
            .layout
            .docks
            .iter_mut()
            .find(|dock| dock.id == "right")
            .unwrap();
        right.size = Some(220.);
        right.groups = vec![layout::Group {
            tabs: vec!["agent".into(), "assets".into()],
            active,
            size: None,
            collapsed: false,
        }];
        editor
    });
    cx.run_until_parked();
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let panel = view.read_with(cx, |editor, _| {
        let (dock, group, _) = editor.layout.find(id).unwrap();
        assert!(editor.painted_header_tabs.borrow().contains_key(&(dock, group)));
        editor.panel_rect(id).unwrap()
    });
    assert!(panel.w <= 250.);
    let frames = probes.borrow();
    for &label in labels {
        let mut matching = frames.iter().filter(|(id, _, _)| id == label).peekable();
        assert!(matching.peek().is_some(), "{label} never painted");
        for (_, frame, clip) in matching {
            assert!(frame.size.width > px(0.));
            assert!(frame.left() >= px(panel.x));
            assert!(
                frame.right() <= px(panel.x + panel.w),
                "{label}: {frame:?} outside {panel:?}",
            );
            assert!(frame.right() <= clip.right());
        }
    }
}

#[::core::prelude::v1::test]
fn dock_render_follows_wheel_and_momentum() {
    let mut header_overlaps = Vec::new();
    for (theme, scheme) in [("dark", Scheme::Dark), ("light", Scheme::Light)] {
        let probes = Rc::new(RefCell::new(Vec::new()));
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_parley::ParleyTextSystem::new(
                gpui_parley::SystemFonts::Load,
            )),
            Arc::new(()),
            || {
                Some(Box::new(
                    gpui_apple::metal_renderer::MetalHeadlessRenderer::new(),
                ))
            },
        );
        let tokens = Tokens::new(scheme, Accessibility::default());
        let header = tokens.metrics.header;
        let window = cx
            .open_window(size(px(1000.), px(600.)), |_, cx| {
                cx.new(|cx| {
                    let mut editor = Editor::new(tokens, None, cx);
                    editor.integration = Some(Rc::new(DockFixture(probes.clone(), false, RefCell::default())));
                    let right = editor
                        .layout
                        .docks
                        .iter_mut()
                        .find(|dock| dock.id == "right")
                        .unwrap();
                    right.groups = PANELS
                        .iter()
                        .map(|id| layout::Group {
                            tabs: vec![(*id).to_owned()],
                            active: 0,
                            size: Some(245.),
                            collapsed: false,
                        })
                        .collect();
                    editor
                })
            })
            .unwrap();
        cx.run_until_parked();
        window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();
        cx.run_until_parked();
        let start = window
            .update(&mut cx, |e, _, _| e.panel_rect("fxbrowser").unwrap())
            .unwrap();
        for (frame, (delta, touch_phase, is_momentum)) in [
            (0., TouchPhase::Started, false),
            (-16., TouchPhase::Moved, false),
            (-44., TouchPhase::Moved, false),
            (-85., TouchPhase::Moved, true),
            (-180., TouchPhase::Moved, true),
            (-300., TouchPhase::Moved, true),
            (-300., TouchPhase::Ended, true),
            (195., TouchPhase::Moved, false),
            (1000., TouchPhase::Ended, false),
        ]
        .into_iter()
        .enumerate()
        {
            probes.borrow_mut().clear();
            cx.update_window(window.into(), |_, w, cx| {
                if delta != 0. {
                    w.dispatch_event(
                        ScrollWheelEvent {
                            position: point(px(start.x + 80.), px(180.)),
                            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(delta))),
                            modifiers: Default::default(),
                            touch_phase,
                            is_momentum,
                        }
                        .to_platform_input(),
                        cx,
                    );
                }
                w.refresh();
            })
            .unwrap();
            cx.run_until_parked();
            let image = cx.capture_screenshot(window.into()).unwrap();
            let rects = window
                .update(&mut cx, |editor, _, _| {
                    assert!(!editor.painted_header_tabs.borrow().is_empty());
                    PANELS.map(|id| {
                        (
                            id,
                            editor.panel_rect(id).unwrap(),
                            editor.panel_header_rect(id).unwrap(),
                        )
                    })
                })
                .unwrap();
            let paints = probes.borrow();
            assert!(!paints.is_empty());
            for (id, control, mask) in &*paints {
                let (_, panel, heading) = rects.iter().find(|(panel, _, _)| *panel == id).unwrap();
                assert_eq!(
                    control.origin,
                    point(px(panel.x + 10.), px(panel.y + header + 6.)),
                    "{theme} frame {frame}: {id}"
                );
                let visible = control.intersect(mask);
                if visible.size.height > px(0.) && visible.top() < px(heading.y + heading.h) {
                    header_overlaps.push(format!("{theme} frame {frame}: {id}"));
                }
                if control.bottom() <= px(0.) || control.top() >= px(600.) {
                    assert!(
                        visible.size.height <= px(0.),
                        "{id} staged outside the window"
                    );
                }
            }
            let (_, effects, _) = rects[1];
            if frame == 2 {
                assert_eq!(effects.y, start.y - 60.);
            }
            if let Some(dir) = std::env::var_os("PM_DOCK_RENDER_CAPTURE") {
                let dir = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                let scale = image.width() / 1000;
                let x = (start.x.round() as u32).saturating_sub(4) * scale;
                image::imageops::crop_imm(&image, x, 0, image.width() - x, image.height())
                    .to_image()
                    .save(dir.join(format!("{theme}-{frame:02}.png")))
                    .unwrap();
            }
        }
    }
    assert!(
        header_overlaps.is_empty(),
        "control paints over a sticky header: {header_overlaps:?}"
    );
}

struct BodyFadeProbe {
    scroll: ScrollHandle,
    fade: Rc<Cell<[f64; 2]>>,
}

impl Render for BodyFadeProbe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let fade = self.fade.clone();
        div()
            .id("scrolling-panel-body")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .scroll_edge_fade_y(px(pm_design::DOCK_SCROLL_FADE))
            .child(
                div().w_full().h(px(300.)).child(
                    canvas(
                        |_, _, _| (),
                        move |_, _, w, _| {
                            let mask = w.content_mask().fade_out;
                            fade.set([mask.top, mask.bottom].map(|v| f64::from(f32::from(v))))
                        },
                    )
                    .absolute()
                    .inset_0(),
                ),
            )
    }
}

#[::core::prelude::v1::test]
fn dock_render_body_fades_only_edges_with_more_content() {
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_parley::ParleyTextSystem::new(
            gpui_parley::SystemFonts::Load,
        )),
        Arc::new(()),
        || {
            Some(Box::new(
                gpui_apple::metal_renderer::MetalHeadlessRenderer::new(),
            ))
        },
    );
    let scroll = ScrollHandle::new();
    let fade = Rc::new(Cell::new([0., 0.]));
    let window = cx
        .open_window(size(px(160.), px(100.)), |_, cx| {
            cx.new(|_| BodyFadeProbe {
                scroll: scroll.clone(),
                fade: fade.clone(),
            })
        })
        .unwrap();
    for (offset, expected) in [(0., [0., 28.]), (56., [28., 28.]), (200., [28., 0.])] {
        window
            .update(&mut cx, |_, w, _| {
                scroll.set_offset(point(px(0.), px(-offset)));
                w.refresh();
            })
            .unwrap();
        cx.run_until_parked();
        cx.capture_screenshot(window.into()).unwrap();
        assert_eq!(fade.get(), expected);
    }
}

/// The last row of a panel's own scrolling content is anchored to the body's
/// bottom. When the group stood taller than its dock the row painted under
/// the status bar's position and the panel's bottom edge was cut; bounded to
/// the column it ends above the status bar, corners and inset intact.
struct BottomRowFixture(Rc<RefCell<Vec<Probe>>>);

const LIST_EXTENSIONS: [(&str, &str); 4] = [
    ("background-remover.panel", "Remove Background"),
    ("pexels", "Pexels"),
    ("split-text.panel", "Split Text"),
    ("motion-notes", "Motion Notes"),
];

impl crate::integration::Integration for BottomRowFixture {
    fn observe(&self, _: &mut Context<Editor>) {}
    fn command(&self, _: &Command, _: &mut Window, _: &mut App) -> bool {
        false
    }
    fn panel(&self, id: &str, rect: Rect, _: &mut Window, _: &mut App) -> Option<AnyElement> {
        LIST_EXTENSIONS
            .iter()
            .any(|(panel, _)| *panel == id)
            .then(|| {
                let probes = self.0.clone();
                let header = Tokens::new(Scheme::Dark, Accessibility::default())
                    .metrics
                    .header;
                let id = id.to_owned();
                div()
                    .relative()
                    .h(px((rect.h - header).max(0.)))
                    .w_full()
                    .child(
                        div()
                            .absolute()
                            .bottom(px(6.))
                            .left(px(10.))
                            .w(px(155.))
                            .h(px(24.))
                            .rounded(px(4.))
                            .bg(hsla(0.59, 0.45, 0.46, 1.0))
                            .text_color(rgb(0xffffff))
                            .child("Last row")
                            .child(
                                canvas(
                                    |_, _, _| (),
                                    move |bounds, _, window, _| {
                                        probes.borrow_mut().push((
                                            id.clone(),
                                            bounds,
                                            window.content_mask().bounds,
                                        ));
                                    },
                                )
                                .absolute()
                                .inset_0(),
                            ),
                    )
                    .into_any_element()
            })
    }
    fn contributed_panels(&self, _: &App) -> Vec<(String, String)> {
        LIST_EXTENSIONS
            .map(|(id, title)| (id.into(), title.into()))
            .into()
    }
    fn project_id(&self, _: &App) -> Option<String> {
        None
    }
    fn status(&self, _: &App) -> String {
        "Playback paused · 1920×1080 · 30 fps · Default".into()
    }
    fn drop_paths(&self, _: Vec<std::path::PathBuf>, _: &mut App) {}
}

#[::core::prelude::v1::test]
fn dock_render_bounds_a_tall_extension_body_above_the_status_bar() {
    let mut failures = Vec::new();
    for (theme, scheme) in [("dark", Scheme::Dark), ("light", Scheme::Light)] {
        for (tag, window_h, saved_height) in [("tall", 760., 2400.), ("short", 430., 900.)] {
            let probes = Rc::new(RefCell::new(Vec::new()));
            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(gpui_parley::ParleyTextSystem::new(
                    gpui_parley::SystemFonts::Load,
                )),
                Arc::new(()),
                || {
                    Some(Box::new(
                        gpui_apple::metal_renderer::MetalHeadlessRenderer::new(),
                    ))
                },
            );
            let tokens = Tokens::new(scheme, Accessibility::default());
            let m = tokens.metrics;
            let window = cx
                .open_window(size(px(1000.), px(window_h)), |_, cx| {
                    cx.new(|cx| {
                        let mut editor = Editor::new(tokens, None, cx);
                        editor.integration = Some(Rc::new(BottomRowFixture(probes.clone())));
                        let right = editor
                            .layout
                            .docks
                            .iter_mut()
                            .find(|dock| dock.id == "right")
                            .unwrap();
                        right.groups = vec![layout::Group {
                            tabs: vec![LIST_EXTENSIONS[0].0.to_owned()],
                            active: 0,
                            size: Some(saved_height),
                            collapsed: false,
                        }];
                        editor
                    })
                })
                .unwrap();
            cx.run_until_parked();
            // The shipped long-list extensions share this geometry.
            for (panel_id, _) in LIST_EXTENSIONS {
                window
                    .update(&mut cx, |editor, _, cx| {
                        let right = editor
                            .layout
                            .docks
                            .iter_mut()
                            .find(|dock| dock.id == "right")
                            .unwrap();
                        right.groups[0].tabs[0] = panel_id.to_owned();
                        cx.notify();
                    })
                    .unwrap();
                cx.run_until_parked();
                let image = cx.capture_screenshot(window.into()).unwrap();
                let panel = window
                    .update(&mut cx, |editor, _, _| editor.panel_rect(panel_id).unwrap())
                    .unwrap();
                if let Some(dir) = std::env::var_os("PM_DOCK_RENDER_CAPTURE") {
                    let dir = std::path::PathBuf::from(dir);
                    std::fs::create_dir_all(&dir).unwrap();
                    let scale = image.width() / 1000;
                    let x = (panel.x.round() as u32).saturating_sub(4) * scale;
                    let y = (window_h as u32 - 140).min(image.height()) * scale;
                    image::imageops::crop_imm(&image, x, y, image.width() - x, image.height() - y)
                        .to_image()
                        .save(dir.join(format!("{theme}-{tag}-{panel_id}.png")))
                        .unwrap();
                }
                let dock_bottom = window_h - m.status - m.dock_gap;
                let status_top = window_h - m.status;
                if panel.y + panel.h > dock_bottom + 0.01 {
                    failures.push(format!(
                        "{theme}/{tag}/{panel_id}: panel bottom {} below the column viewport {dock_bottom}",
                        panel.y + panel.h,
                    ));
                }
                let body_bottom = panel.y + panel.h - m.border.max(m.splitter_reach);
                if body_bottom > status_top - m.inset + 0.01 {
                    failures.push(format!(
                        "{theme}/{tag}/{panel_id}: content bottom {body_bottom} inside the status inset {}",
                        status_top - m.inset,
                    ));
                }
                let row = probes
                    .borrow()
                    .iter()
                    .filter(|(id, _, _)| id == panel_id)
                    .last()
                    .map(|(_, bounds, mask)| (*bounds, *mask));
                if !row.is_some_and(|(bounds, mask)| {
                    bounds.intersect(&mask).size.height == bounds.size.height
                }) {
                    failures.push(format!("{theme}/{tag}/{panel_id}: the last row is clipped"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
