//! Looks slice 3: one public AppKit knob, the slider's track fill
//! (`controls.slider.native.fill` → `trackFillColor`), on the V4 kit's own
//! slider. The real control, drawn by AppKit: the recipe changes visible
//! pixels, nothing else (size, focus); clearing it gives the stock bytes back
//! in light and dark; an inactive window draws its stock track, as AppKit
//! does the accent. Runs on the main thread with activation prohibited; no
//! window is ordered in. `PM_KNOB_CAPTURE=<dir>` keeps the pictures.
#[cfg(target_os = "macos")]
fn main() {
    use objc2::{MainThreadMarker, MainThreadOnly, Message, rc::Retained};
    use objc2_app_kit::{
        NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication,
        NSAppearanceCustomization, NSApplicationActivationPolicy, NSBackingStoreType, NSBitmapImageFileType, NSColorSpace,
        NSSlider, NSView, NSWindow, NSWindowStyleMask,
    };
    use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize};
    use pm_design::{Accessibility, Scheme, Tokens, look::Recipes};
    use pm_shell::native_control::{ControlSpec, FormControl, Kind, wear_slider_knobs};
    use serde_json::json;
    use std::sync::Arc;

    let mtm = MainThreadMarker::new().expect("runs on the main thread (harness = false)");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    let out = std::env::var_os("PM_KNOB_CAPTURE").map(std::path::PathBuf::from);

    struct Picture {
        bytes: Vec<u8>,
        red: usize,
        green: usize,
    }
    let draw = |view: &NSView, name: &str| -> Picture {
        let bounds = view.bounds();
        let rep = view.bitmapImageRepForCachingDisplayInRect(bounds).unwrap();
        view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
        let (mut bytes, mut red, mut green) = (vec![], 0, 0);
        for y in 0..rep.pixelsHigh() {
            for x in 0..rep.pixelsWide() {
                let c = rep.colorAtX_y(x, y).unwrap();
                let c = c.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace()).unwrap();
                let (r, g, b, a) = (c.redComponent(), c.greenComponent(), c.blueComponent(), c.alphaComponent());
                bytes.extend([r, g, b, a].map(|v| (v * 255.).round() as u8));
                red += usize::from(a > 0.5 && r > 0.7 && g < 0.45 && b < 0.45);
                green += usize::from(a > 0.5 && g > r + 0.2 && g > b + 0.15);
            }
        }
        if let Some(dir) = &out {
            std::fs::create_dir_all(dir).unwrap();
            let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) }
                .unwrap();
            std::fs::write(dir.join(format!("{name}.png")), png.to_vec()).unwrap();
        }
        Picture { bytes, red, green }
    };

    // A pop-up keeps its rows and follows the value: Export's preset chooses
    // another format for it.
    {
        let (mp4, hevc) = (json!("mp4"), json!("hevc"));
        let rows = vec![json!({"v": mp4, "label": "H.264"}), json!({"v": hevc, "label": "HEVC"})];
        let spec = ControlSpec {
            kind: Kind::Popup, label: "Format", identifier: "format", value: &mp4, options: rows.clone(),
            disabled: false, default: false, destructive: false, inline: false, quiet: false, pull: false,
            tint: None, symbol: None, glass: false, well: false,
        };
        let control = FormControl::new_callback(&spec, &Tokens::new(Scheme::Light, Accessibility::default()), |_| {});
        let shown = || {
            let popup = control.view().downcast_ref::<objc2_app_kit::NSPopUpButton>().expect("a pop-up");
            popup.titleOfSelectedItem().map(|t| t.to_string()).unwrap_or_default()
        };
        control.update(&mp4, &rows, false);
        assert_eq!(shown(), "H.264");
        control.update(&hevc, &rows, false);
        assert_eq!(shown(), "HEVC");
    }

    for (scheme, appearance) in [(Scheme::Dark, unsafe { NSAppearanceNameDarkAqua }), (Scheme::Light, unsafe { NSAppearanceNameAqua })] {
        let tag = if scheme == Scheme::Dark { "dark" } else { "light" };
        let stock_tokens = Tokens::new(scheme, Accessibility::default());
        let look = |theme: serde_json::Value| {
            Tokens::new(scheme, Accessibility::default())
                .with_recipes(Arc::new(Recipes::parse(&theme).unwrap()))
                .panel("com.example.meter")
                .look
                .styles
                .slider()
        };
        let (tx, _rx) = async_channel::unbounded();
        let control = FormControl::new(
            &ControlSpec {
                kind: Kind::Slider,
                label: "Level",
                identifier: "v4.com.example.meter.level",
                value: &json!(0.62),
                options: vec![json!({"min": 0., "max": 1., "step": 0., "log": false})],
                disabled: false,
                default: false,
                destructive: false,
                inline: false,
                quiet: false,
                pull: false,
                tint: None,
                symbol: None,
                glass: false,
                well: false,
            },
            &stock_tokens,
            tx,
        );
        control.update(&json!(0.62), &[json!({"min": 0., "max": 1., "step": 0., "log": false})], false);
        let view: Retained<NSView> = control.view().retain();
        view.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(130., 30.)));
        view.setAppearance(NSAppearance::appearanceNamed(appearance).as_deref());
        let slider = view.downcast_ref::<NSSlider>().expect("the kit's slider is an NSSlider");
        let size = view.fittingSize();
        let focus = (view.acceptsFirstResponder(), view.focusRingType(), view.canBecomeKeyView());

        // Stock: the kit sets nothing (the system's own fill).
        assert_eq!(look(json!({})), Default::default());
        assert!(slider.trackFillColor().is_none(), "{tag}: stock leaves the knob unset");
        let stock = draw(&view, &format!("{tag}-01-stock"));
        assert_eq!(stock.red, 0, "{tag}");

        // A recipe: visible pixels, the same size and focus.
        let red = look(json!({"controls": {"slider": {"native": {"fill": "#ff3b30"}}}}));
        assert_eq!(red.fill, Some(0xff3b30));
        wear_slider_knobs(slider, red);
        let drawn = draw(&view, &format!("{tag}-02-red"));
        assert!(drawn.red > 300, "{tag}: the fill shows ({} red px)", drawn.red);
        let red_px = drawn.red;
        assert_ne!(drawn.bytes, stock.bytes);
        assert_eq!(view.fittingSize(), size, "{tag}: paint only, the size is the same");
        assert_eq!((view.acceptsFirstResponder(), view.focusRingType(), view.canBecomeKeyView()), focus, "{tag}: focus");

        // A scope in this panel beats the root (a green over 3:1 on both
        // panels; a paint under the floor keeps the system's fill).
        let green = look(json!({"controls": {"slider": {"native": {"fill": "#ff3b30"}}},
            "scopes": {"panel:com.example.meter": {"controls": {"slider": {"native": {"fill": "#248a3d"}}}}}}));
        wear_slider_knobs(slider, green);
        let drawn = draw(&view, &format!("{tag}-03-scoped-green"));
        assert!(drawn.green > 300 && drawn.red == 0, "{tag}: green {} red {}", drawn.green, drawn.red);

        // Cleared (removed, disabled, reset): the stock bytes again.
        wear_slider_knobs(slider, look(json!({})));
        assert!(slider.trackFillColor().is_none());
        assert_eq!(draw(&view, &format!("{tag}-04-cleared")).bytes, stock.bytes, "{tag}: stock pixels");

        // In a window that is not active AppKit draws the stock track, as it
        // does the accent: the knob is the system's to show.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(-20000., -20000.), NSSize::new(200., 60.)),
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.contentView().unwrap().addSubview(&view);
        let inactive_stock = draw(&view, &format!("{tag}-05-inactive-stock"));
        wear_slider_knobs(slider, red);
        let inactive_red = draw(&view, &format!("{tag}-06-inactive-red"));
        assert_eq!(inactive_red.red, 0, "{tag}: inactive draws no fill");
        assert_eq!(inactive_red.bytes, inactive_stock.bytes, "{tag}: inactive is the stock track");
        view.removeFromSuperview();
        println!("{tag}: stock 0 red px, recipe {red_px} red px, size {size:?} unchanged, cleared = stock bytes, inactive = stock");
    }
    println!("native_knobs: ok");
}
#[cfg(not(target_os = "macos"))]
fn main() {}
