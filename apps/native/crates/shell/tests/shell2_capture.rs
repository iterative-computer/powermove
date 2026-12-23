#![cfg(target_os = "macos")]
//! Shell 2 renderer captures: a drag to a dock, the docked result and the
//! mockup tab strip, on the real GPUI tree + P-HEADLESS Metal renderer.
use gpui::{AppContext, HeadlessAppContext, px, size};
use pm_design::{Accessibility, Scheme, Tokens};
use pm_shell::layout::{DropTarget, Layout};
use std::sync::Arc;

#[test]
fn drag_to_dock_preview_and_result_render() {
    objc2::rc::autoreleasepool(|_| {
        let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
        let m = tokens.metrics;
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(
                gpui_parley::ParleyTextSystem::new(gpui_parley::SystemFonts::Load)
                    .with_automatic_optical_sizing(),
            ),
            Arc::new(()),
            || {
                Some(Box::new(
                    gpui_apple::metal_renderer::MetalHeadlessRenderer::new(),
                ))
            },
        );
        let window = cx
            .open_window(size(px(m.window_width), px(m.window_height)), |_, cx| {
                cx.new(|cx| {
                    let mut v = pm_shell::view::Editor::new(tokens, None, cx);
                    v.layout = Layout::preset("design");
                    v
                })
            })
            .unwrap();
        cx.run_until_parked();
        let dir = std::path::Path::new("/tmp/pm-shell2");
        std::fs::create_dir_all(dir).unwrap();
        let before = cx.capture_screenshot(window.into()).unwrap();
        before.save(dir.join("headless-1-default.png")).unwrap();

        // The drag runs on this clock, not on how long the machine takes.
        pm_shell::drag::set_frame_time(Some(std::time::Instant::now()));
        // Drag Effects to the window's bottom edge, over the timeline.
        let (x, y) = (700., m.window_height - m.status - m.dock_gap - 2.);
        window
            .update(&mut cx, |v, _, cx| {
                v.simulate_drag("fxbrowser", x, y);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        // Anything a drag sets off has come to rest by then.
        for _ in 0..60 {
            pm_shell::drag::advance_frame_time(1. / 60.);
            cx.advance_clock(std::time::Duration::from_secs_f64(1. / 60.));
            cx.update_window(window.into(), |_, w, cx| w.simulate_next_frame(cx))
                .unwrap();
            cx.run_until_parked();
        }
        let dragging = cx.capture_screenshot(window.into()).unwrap();
        dragging
            .save(dir.join("headless-2-drag-preview.png"))
            .unwrap();
        // Where it would land shows on the drag's own window (docking_feel.rs
        // checks the place); the timeline under it stands still.
        // Only the label in the hand, with its shadow, is drawn around the
        // pointer: a headless window has no second one to carry the panel.
        let scale = before.width() as f32 / m.window_width;
        let moved = before.enumerate_pixels().find(|(px, py, was)| {
            let (dx, dy) = (*px as f32 / scale - x, *py as f32 / scale - y);
            *py >= before.height() * 6 / 10
                && !(dx.abs() < 150. && dy.abs() < 100.)
                && *was != dragging.get_pixel(*px, *py)
        });
        assert!(moved.is_none(), "a drag moved the panel under it: {moved:?}");

        let applied = window
            .update(&mut cx, |v, _, cx| {
                cx.notify();
                v.simulate_drop()
            })
            .unwrap();
        // The bottom dock stands, so the original app's rule puts the panel
        // into it, below the timeline (an edge strip only where no dock is).
        let bottom_dock = window
            .update(&mut cx, |v, _, _| v.layout.docks.iter().position(|d| d.id == "bottom"))
            .unwrap()
            .unwrap();
        assert_eq!(
            applied,
            Some(DropTarget::Split {
                dock: bottom_dock,
                group: 1
            })
        );
        cx.run_until_parked();
        let after = cx.capture_screenshot(window.into()).unwrap();
        after
            .save(dir.join("headless-3-docked-bottom.png"))
            .unwrap();
        let layout = window.update(&mut cx, |v, _, _| v.layout.clone()).unwrap();
        let bottom = layout.docks.iter().find(|d| d.id == "bottom").unwrap();
        assert_eq!(bottom.groups.len(), 2);
        assert_eq!(bottom.groups[1].tabs, ["fxbrowser"]);
        // Properties, Easing (Effects' tab neighbour) and Agent remain in the right dock.
        assert_eq!(
            layout
                .docks
                .iter()
                .find(|d| d.id == "right")
                .unwrap()
                .groups
                .len(),
            3
        );
        // Saved layout round trip through the shell command path (no AppKit host).
        window
            .update(&mut cx, |v, _, cx| {
                let edited = v.layout.clone();
                assert!(v.run_shell_command("layout:save:Bottom effects", cx));
                let saved = v.layout.workspace.clone();
                assert_ne!(saved, "design");
                assert_eq!(v.layout.docks, edited.docks);
                assert!(v.run_shell_command("layout:reset", cx));
                assert_eq!(v.layout.docks, Layout::preset("design").docks);
                assert!(v.run_shell_command("layout:delete:design", cx));
                assert!(v.status.contains("can’t be deleted"));
                assert!(v.run_shell_command("panel:close:timeline", cx));
                assert!(!v.layout.open_panels().contains(&"timeline"));
                assert!(v.run_shell_command("panel:toggle:timeline", cx));
                assert!(v.layout.open_panels().contains(&"timeline"));
                assert!(!v.run_shell_command("unknown:verb", cx));
            })
            .unwrap();
        cx.run_until_parked();
        assert_ne!(before.as_raw(), after.as_raw());
    });
}
