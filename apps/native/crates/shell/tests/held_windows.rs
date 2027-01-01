//! P-HELD-FRAMES: the app's own window opens behind the first run and the
//! agent works in it (`hold_windows`). Until the hold ends it stands off
//! every display, still draws, keeps a restored place for later, and a sheet
//! asked for on it waits (AppKit would slide the window on screen for one).
//!
//! Its own process (GPUI needs its NSApplication), activation prohibited;
//! its windows stand far off screen throughout. Exits when done.
#[cfg(not(target_os = "macos"))]
fn main() {}
#[cfg(target_os = "macos")]
fn main() {
    use gpui::{
        AppContext as _, Application, Bounds, Context, IntoElement, MacActivationPolicy, Render,
        Window, WindowBounds, WindowKind, WindowOptions, div, point, px, size,
    };
    use gpui_macos::{child_window::sheet_pending, held_place, set_held_place};
    use objc2_app_kit::{NSView, NSWindow};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::{cell::Cell, rc::Rc, time::Duration};

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayIsAsleep(display: u32) -> u32;
    }
    /// Asks for the next frame each time it draws, as an animation does.
    struct Moving(Rc<Cell<u32>>);
    impl Render for Moving {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.set(self.0.get() + 1);
            window.request_animation_frame();
            div()
        }
    }
    fn native(window: &Window) -> objc2::rc::Retained<NSWindow> {
        let RawWindowHandle::AppKit(handle) =
            HasWindowHandle::window_handle(window).unwrap().as_raw()
        else {
            panic!("AppKit window")
        };
        let view = unsafe { &*(handle.ns_view.as_ptr() as *const NSView) };
        view.window().expect("a window")
    }
    let options = |kind| WindowOptions {
        kind,
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(-20000.), px(-20000.)),
            size(px(200.), px(200.)),
        ))),
        ..Default::default()
    };
    Application::with_platform(Rc::new(gpui_macos::MacPlatform::new(false)))
        .with_activation_policy(MacActivationPolicy::Prohibited)
        .run(move |cx| {
            gpui_macos::hold_windows();
            let frames = Rc::new(Cell::new(0));
            let drawn = frames.clone();
            let editor = cx
                .open_window(options(WindowKind::Normal), move |_, cx| cx.new(|_| Moving(drawn)))
                .unwrap();
            let ns = editor.update(cx, |_, w, _| native(w)).unwrap();
            let held = ns.frame().origin;
            assert!(held.x < -30000., "held off every display: {held:?}");
            assert!(held_place(&ns).is_some(), "its place is kept for later");
            assert!(set_held_place(&ns, -21000., -21000.), "a restored place");
            assert_eq!(ns.frame().origin.x, held.x, "which moves nothing yet");

            // Cancelled with its owner gone; the next one waits for the end.
            let mut sheet = options(WindowKind::Dialog);
            sheet.parent = Some(editor.into());
            let dialog = |cx: &mut gpui::App, sheet: WindowOptions| {
                let window = cx.open_window(sheet, |_, cx| cx.new(|_| Moving(Rc::default()))).unwrap();
                let ns = window.update(cx, |_, w, _| native(w)).unwrap();
                (window, ns)
            };
            let (first, _first_ns) = dialog(cx, sheet);
            assert!(sheet_pending(&ns) && ns.attachedSheet().is_none(), "the sheet waits");
            first.update(cx, |_, w, _| w.remove_window()).unwrap();

            cx.spawn(async move |cx| {
                let before = frames.get();
                cx.background_executor().timer(Duration::from_millis(600)).await;
                assert!(!sheet_pending(&ns), "a sheet that closed no longer waits");
                // A sleeping display gives no window frames.
                if unsafe { CGDisplayIsAsleep(CGMainDisplayID()) } == 0 {
                    let drawn = frames.get() - before;
                    assert!(drawn >= 5, "a held window draws: {drawn} frames in 0.6 s");
                }
                let (asked, sheet_ns) = cx.update(|cx| {
                    let mut sheet = options(WindowKind::Dialog);
                    sheet.parent = Some(editor.into());
                    dialog(cx, sheet)
                });
                cx.background_executor().timer(Duration::from_millis(200)).await;
                assert_eq!(ns.frame().origin.x, held.x, "the sheet moved nothing");
                assert!(sheet_ns.sheetParent().is_none() && sheet_pending(&ns));

                cx.update(|cx| asked.update(cx, |_, w, _| w.remove_window())).unwrap();
                cx.background_executor().timer(Duration::from_millis(200)).await;
                assert!(!sheet_pending(&ns));
                assert_eq!(held_place(&ns), Some((-21000., -21000.)), "kept to the end");
                // The end of the hold is left out: AppKit pulls a window it
                // shows onto a display, and nothing here may reach one.
                println!("held_windows: ok");
                std::process::exit(0);
            })
            .detach();
        });
}
