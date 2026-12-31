//! Frames that carry hosted AppKit views (vendor/gpui-ce POWERMOVE.md, P-120):
//! the main thread never waits for a drawable, a scene is never drawn into a
//! drawable of another size, a view staged by a paint that was never shown is
//! not placed over a later scene, and a pop-up's rows follow a publication
//! without destroying the items of an open menu, and the viewer's picture
//! shows in a window that opened on Home. Runs on the main thread
//! with activation prohibited and never orders a window on screen.
#[cfg(target_os = "macos")]
fn main() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    let mtm = MainThreadMarker::new().expect("runs on the main thread (harness = false)");
    NSApplication::sharedApplication(mtm)
        .setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    macos::policy();
    macos::drawables();
    macos::paints(mtm);
    macos::rows();
    macos::popup_keys(mtm);
    macos::host_rows();
    macos::form_value();
    macos::viewer_slot(mtm);
    macos::held_picture();
    macos::hidden_moves(mtm);
    macos::hidden_in_region_no_transaction(mtm);
    macos::regions(mtm);
    macos::unprepared_frames(mtm);
    macos::present_modes();
    macos::leaving_a_region(mtm);
    macos::editing_across_regions(mtm);
    macos::scrolled_out(mtm);
    macos::lazy_in_regions(mtm);
    macos::vanished_region(mtm);
    macos::occluded_native_control(mtm);
    macos::display_pass(mtm);
    println!("hosted_present: ok");
}
#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    /// A window's content view that fails the test when a view joins or
    /// leaves it inside AppKit's layer display pass (GitHub #272: on macOS
    /// 27.2 a text field added there asserts in AppKit).
    mod watched {
        use objc2::{define_class, msg_send, MainThreadOnly};
        use objc2_app_kit::{NSResponder, NSView};
        use objc2_foundation::NSObject;
        define_class!(
            #[unsafe(super(NSView, NSResponder, NSObject))]
            #[thread_kind = MainThreadOnly]
            #[name = "PMTestDisplayPassWatchedContent"]
            pub struct Watched;
            impl Watched {
                #[unsafe(method(didAddSubview:))]
                fn did_add(&self, view: &NSView) {
                    assert!(!gpui_macos::hierarchy::in_display_pass(), "a view joined the window inside a display pass");
                    let _: () = unsafe { msg_send![super(self), didAddSubview: view] };
                }
                #[unsafe(method(willRemoveSubview:))]
                fn will_remove(&self, view: &NSView) {
                    assert!(!gpui_macos::hierarchy::in_display_pass(), "a view left the window inside a display pass");
                    let _: () = unsafe { msg_send![super(self), willRemoveSubview: view] };
                }
            }
        );
        impl Watched {
            pub fn new(mtm: objc2::MainThreadMarker, frame: objc2_foundation::NSRect) -> objc2::rc::Retained<NSView> {
                let this = Self::alloc(mtm).set_ivars(());
                let view: objc2::rc::Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
                objc2::rc::Retained::into_super(view)
            }
        }
    }

    /// GitHub #272: a window's first paint comes from `displayLayer:`, inside
    /// CA's commit. A text field, a control and a native text slot shown by
    /// that paint (the sign-in sheet's fields) join the window after the
    /// pass, already framed, and one dropped then leaves after it; outside a
    /// pass they join in the present itself, as before.
    pub fn display_pass(mtm: MainThreadMarker) {
        use gpui_macos::hierarchy::{self, DisplayPass};
        use gpui_macos::native_text::{NativeTextSlot, TextKind};
        use objc2_app_kit::NSTextField;
        let rect =
            |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(-20000., -20000., 400., 300.),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let content = watched::Watched::new(mtm, rect(0., 0., 400., 300.));
        window.setContentView(Some(&content));
        let gpui = NSView::initWithFrame(NSView::alloc(mtm), content.bounds());
        content.addSubview(&gpui);
        let field = NSTextField::initWithFrame(NSTextField::alloc(mtm), NSRect::ZERO);
        let slot = NativeControlSlot::new(&gpui, field.into_super().into_super());
        let text = {
            let _pass = DisplayPass::enter();
            let text = NativeTextSlot::new(&gpui, TextKind::Primary, "Email", "");
            slot.stage(rect(20., 30., 200., 24.), rect(0., 0., 400., 300.));
            probe::painted(&gpui);
            probe::place(&gpui);
            assert!(unsafe { slot.wrapper().superview() }.is_none(), "the field waits for the pass to end");
            text
        };
        assert!(hierarchy::has_deferred());
        // The main queue's next turn, right after the commit.
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.05));
        assert!(!hierarchy::has_deferred());
        let parent = unsafe { slot.wrapper().superview() }.expect("joined after the pass");
        assert!(std::ptr::eq(&*parent, &*content), "in GPUI's view's parent");
        let subviews = content.subviews();
        let at = |v: &NSView| subviews.iter().position(|s| std::ptr::eq(&*s, v));
        assert!(at(slot.wrapper()) > at(&gpui), "above GPUI's view");
        assert!(!slot.wrapper().isHidden(), "shown");
        let frame = slot.wrapper().frame();
        assert!(frame.size.width > 200. && frame.size.height > 24., "framed by the present: {frame:?}");
        assert!(text.native_view().window().is_some(), "the text slot made in the pass joined too");
        // Dropped inside a pass: hidden now, out of the window after it.
        let wrapper = unsafe { Retained::retain(slot.wrapper() as *const NSView as *mut NSView) }.unwrap();
        {
            let _pass = DisplayPass::enter();
            drop(slot);
            assert!(wrapper.isHidden() && unsafe { wrapper.superview() }.is_some());
        }
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.05));
        assert!(unsafe { wrapper.superview() }.is_none(), "left after the pass");
        // Outside a pass a control joins in the present itself.
        let field = NSTextField::initWithFrame(NSTextField::alloc(mtm), NSRect::ZERO);
        let slot = NativeControlSlot::new(&gpui, field.into_super().into_super());
        slot.stage(rect(20., 80., 200., 24.), rect(0., 0., 400., 300.));
        probe::painted(&gpui);
        probe::place(&gpui);
        assert!(unsafe { slot.wrapper().superview() }.is_some());
        drop(slot);
        drop(text);
        window.close();
    }
    use foreign_types::ForeignType;
    use gpui_apple::metal_renderer::{DrawableSource, new_window_layer};
    use gpui_macos::composition::{
        DIRECT_LINGER, LinkDrawable, Pace, Step, leaves_direct, probe, step,
    };
    use gpui_macos::native_control::NativeControlSlot;
    use objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained, runtime::AnyObject};
    use objc2_app_kit::{
        NSBackingStoreType, NSButton, NSMenuDidBeginTrackingNotification,
        NSMenuDidEndTrackingNotification, NSView, NSWindow, NSWindowStyleMask,
    };
    use objc2_foundation::{NSDate, NSNotificationCenter, NSPoint, NSRect, NSRunLoop, NSSize};
    use pm_shell::native_control::PopupRows;
    use serde_json::json;
    use std::time::{Duration, Instant};

    /// PM-696 review: a slot kept for a region the last draw no longer made
    /// (its panel closed while its handles live on) hides, and the region's
    /// container leaves the window in the same present.
    pub fn vanished_region(mtm: MainThreadMarker) {
        use gpui::{Bounds, SlotRegionGeometry, point, px, size};
        use gpui_macos::slot_region::probe as regions;
        let rect =
            |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(-20000., -20000., 400., 600.),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let content = window.contentView().expect("a content view");
        let gpui = NSView::initWithFrame(NSView::alloc(mtm), content.bounds());
        content.addSubview(&gpui);
        let button: Retained<NSView> = unsafe {
            let raw: *mut AnyObject = msg_send![objc2::class!(NSButton), alloc];
            let raw: *mut NSView = msg_send![raw, initWithFrame: rect(0., 0., 80., 20.)];
            Retained::from_raw(raw).expect("a button")
        };
        let slot = NativeControlSlot::new(&gpui, button);
        regions::set(
            &gpui,
            &[SlotRegionGeometry {
                id: 1,
                parent: None,
                frame: Bounds::new(point(px(0.), px(50.)), size(px(200.), px(300.))),
                origin: point(px(0.), px(0.)),
                fade: [px(0.), px(0.)],
            }],
        );
        slot.stage_in_region(1, rect(10., 10., 80., 20.), rect(-1.0e6, -1.0e6, 2.0e6, 2.0e6));
        probe::painted(&gpui);
        probe::place(&gpui);
        let clip = regions::clip(&gpui, 1).expect("its container");
        assert!(clip.window().is_some() && !slot.wrapper().isHiddenOrHasHiddenAncestor());
        // A window made shorter keeps it as far from its top edge.
        let from_top = || content.bounds().size.height - clip.frame().origin.y - clip.frame().size.height;
        assert_eq!(from_top(), 50.);
        window.setContentSize(NSSize::new(400., 480.));
        assert_eq!((content.bounds().size.height, from_top()), (480., 50.));
        // The next draw makes no such region; the slot is kept as painted.
        regions::set(&gpui, &[]);
        slot.keep();
        probe::painted(&gpui);
        assert!(probe::place(&gpui));
        assert!(slot.wrapper().isHiddenOrHasHiddenAncestor(), "the kept slot does not show");
        assert!(clip.window().is_none(), "the container left the window");
        assert!(regions::clip(&gpui, 1).is_none(), "and is gone");
        drop(slot);
        window.close();
    }

    /// P-SLOT-LAZY in a scrolling region (PM-696 review): a long panel staged
    /// at rest puts in the window only the controls its region's view shows
    /// (not those staged for the rows a scroll layer records past its edges);
    /// one joins when the scroll first reveals it.
    pub fn lazy_in_regions(mtm: MainThreadMarker) {
        use gpui::{Bounds, SlotRegionGeometry, point, px, size};
        use gpui_macos::slot_region::probe as regions;
        let rect =
            |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(-20000., -20000., 400., 600.),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let content = window.contentView().expect("a content view");
        let gpui = NSView::initWithFrame(NSView::alloc(mtm), content.bounds());
        content.addSubview(&gpui);
        let button = || -> Retained<NSView> {
            unsafe {
                let raw: *mut AnyObject = msg_send![objc2::class!(NSButton), alloc];
                let raw: *mut NSView = msg_send![raw, initWithFrame: rect(0., 0., 80., 20.)];
                Retained::from_raw(raw).expect("a button")
            }
        };
        let slots: Vec<_> = (0..60).map(|_| NativeControlSlot::new(&gpui, button())).collect();
        let open = rect(-1.0e6, -1.0e6, 2.0e6, 2.0e6);
        // A 300-point view over rows 40 points apart.
        let at = |offset: f32, first: bool| {
            regions::set(
                &gpui,
                &[SlotRegionGeometry {
                    id: 1,
                    parent: None,
                    frame: Bounds::new(point(px(0.), px(50.)), size(px(200.), px(300.))),
                    origin: point(px(0.), px(offset)),
                    fade: [px(0.), px(0.)],
                }],
            );
            for (i, slot) in slots.iter().enumerate() {
                if first {
                    slot.stage_in_region(1, rect(10., 40. * i as f64, 80., 20.), open);
                } else {
                    slot.keep();
                }
            }
            probe::painted(&gpui);
            probe::place(&gpui);
        };
        let joined = |slots: &[NativeControlSlot]| {
            slots
                .iter()
                .map(|s| unsafe { s.wrapper().superview() }.is_some())
                .collect::<Vec<_>>()
        };
        at(0., true);
        let now = joined(&slots);
        // Rows 0..7 show (0..300); row 8 starts at 320.
        assert!(now[..8].iter().all(|&j| j), "the rows shown join");
        assert!(now[8..].iter().all(|&j| !j), "rows staged but not shown stay out");
        // Scrolled 200: rows up to 12 show; 13 on stay out.
        at(-200., false);
        let now = joined(&slots);
        assert!(now[..13].iter().all(|&j| j), "revealed rows join");
        assert!(now[13..].iter().all(|&j| !j), "the rest stay out");
        drop(slots);
        window.close();
    }

    /// PM-696 review: a field scrolled wholly out of its region's view
    /// (the container clips it) hides, so it takes no keys (the shell's
    /// stray-responder check hands the keyboard back to GPUI) and is not read
    /// out; partly out, it stays shown and edited; scrolled back, it shows.
    pub fn scrolled_out(mtm: MainThreadMarker) {
        use gpui::{Bounds, SlotRegionGeometry, point, px, size};
        use gpui_macos::slot_region::probe as regions;
        use objc2_app_kit::NSTextField;
        let rect =
            |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(-20000., -20000., 400., 600.),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let content = window.contentView().expect("a content view");
        let gpui = NSView::initWithFrame(NSView::alloc(mtm), content.bounds());
        content.addSubview(&gpui);
        let field = NSTextField::initWithFrame(NSTextField::alloc(mtm), rect(0., 0., 120., 22.));
        let slot = NativeControlSlot::new(&gpui, field.clone().into_super().into_super());
        let open = rect(-1.0e6, -1.0e6, 2.0e6, 2.0e6);
        // Region at (0, 50), 200 x 100; the field at content y 40.
        let at = |offset: f32| {
            regions::set(
                &gpui,
                &[SlotRegionGeometry {
                    id: 1,
                    parent: None,
                    frame: Bounds::new(point(px(0.), px(50.)), size(px(200.), px(100.))),
                    origin: point(px(0.), px(offset)),
                    fade: [px(0.), px(0.)],
                }],
            );
            slot.keep();
            probe::painted(&gpui);
            probe::place(&gpui);
        };
        slot.stage_in_region(1, rect(10., 40., 120., 22.), open);
        at(0.);
        assert!(window.makeFirstResponder(Some(&field)));
        let held = || {
            window
                .firstResponder()
                .and_then(|r| r.downcast::<NSView>().ok())
                .is_some_and(|r| r.isDescendantOf(slot.wrapper()))
        };
        assert!(held(), "edited");
        // Partly out (the field spans 40..62 of the content; the view shows 50..150).
        at(-50.);
        assert!(!slot.wrapper().isHiddenOrHasHiddenAncestor(), "partly shown: shown");
        assert!(held(), "still edited");
        // Wholly out above the view.
        at(-70.);
        assert!(slot.wrapper().isHiddenOrHasHiddenAncestor(), "scrolled away: hidden, not read out");
        let stray = !held() || field.isHiddenOrHasHiddenAncestor();
        assert!(stray, "no keys go to it");
        // Back in view.
        at(0.);
        assert!(!slot.wrapper().isHiddenOrHasHiddenAncestor(), "back: shown");
        drop(slot);
        window.close();
    }

    /// PM-696 review: a field being edited keeps its edit (field editor,
    /// selection, first responder) while its row moves into a scrolling
    /// region, while that region's container changes parent, and while the
    /// row moves out again; it shows where its row is throughout, and joins
    /// its new parent once the edit ends.
    pub fn editing_across_regions(mtm: MainThreadMarker) {
        use gpui::{Bounds, SlotRegionGeometry, point, px, size};
        use gpui_macos::slot_region::probe as regions;
        use objc2_app_kit::{NSTextField, NSTextView};
        use objc2_foundation::{NSRange, NSString};
        let rect =
            |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(-20000., -20000., 400., 600.),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let content = window.contentView().expect("a content view");
        let gpui = NSView::initWithFrame(NSView::alloc(mtm), content.bounds());
        content.addSubview(&gpui);
        let field = NSTextField::initWithFrame(NSTextField::alloc(mtm), rect(0., 0., 120., 22.));
        field.setStringValue(&NSString::from_str("hello world"));
        let field_view: Retained<NSView> = field.clone().into_super().into_super();
        let slot = NativeControlSlot::new(&gpui, field_view);
        let shown = |slot: &NativeControlSlot| {
            // The control, inside its wrapper's bleed (P-SLOT-BLEED).
            let w = slot
                .wrapper()
                .subviews()
                .firstObject()
                .expect("the control");
            let r = w.convertRect_toView(w.bounds(), Some(&gpui));
            (r.origin.x, gpui.bounds().size.height - r.origin.y - r.size.height)
        };
        let region = |id, parent, frame: (f32, f32, f32, f32), origin_y: f32| SlotRegionGeometry {
            id,
            parent,
            frame: Bounds::new(point(px(frame.0), px(frame.1)), size(px(frame.2), px(frame.3))),
            origin: point(px(0.), px(origin_y)),
            fade: [px(0.), px(0.)],
        };
        let open = rect(-1.0e6, -1.0e6, 2.0e6, 2.0e6);
        let editing = || {
            let editor = field.currentEditor();
            let responder = window.firstResponder();
            let selection = editor
                .as_ref()
                .and_then(|e| e.clone().downcast::<NSTextView>().ok())
                .map(|t| t.selectedRange());
            let first = match (&editor, responder) {
                (Some(e), Some(r)) => std::ptr::eq(
                    Retained::as_ptr(e) as *const AnyObject,
                    Retained::as_ptr(&r) as *const AnyObject,
                ),
                _ => false,
            };
            (editor.is_some() && first, selection)
        };
        let frame = |slot: &NativeControlSlot| {
            probe::painted(&gpui);
            probe::place(&gpui);
            let _ = slot;
        };
        // Outside any region, then edited with "llo" selected.
        slot.stage(rect(10., 20., 120., 22.), rect(0., 0., 400., 600.));
        frame(&slot);
        assert!(window.makeFirstResponder(Some(&field)), "the field takes the keyboard");
        let editor = field.currentEditor().expect("a field editor");
        editor.downcast::<NSTextView>().expect("a text view").setSelectedRange(NSRange::new(2, 3));
        let before = editing();
        assert!(before.0, "editing");
        // Region 1 at (0, 50), region 2 inside it at (0, 100), scrolled 30.
        let both = |nested: bool| {
            regions::set(
                &gpui,
                &[
                    region(1, None, (0., 50., 200., 400.), 0.),
                    if nested {
                        region(2, Some(1), (0., 100., 200., 200.), -30.)
                    } else {
                        region(2, None, (0., 150., 200., 200.), -30.)
                    },
                ],
            )
        };
        // Its row moves into region 2 (content y 60 shows at 50 + 100 - 30 + 60).
        both(true);
        slot.stage_in_region(2, rect(10., 60., 120., 22.), open);
        frame(&slot);
        assert_eq!(editing(), before, "moving into a region keeps the edit");
        assert_eq!(shown(&slot), (10., 180.), "it shows on its row meanwhile");
        // The edit ends: it joins region 2's container.
        assert!(window.makeFirstResponder(None));
        slot.keep();
        frame(&slot);
        let inner = regions::clip(&gpui, 2).expect("region 2's container");
        assert!(slot.wrapper().isDescendantOf(&inner), "in its region once the edit ended");
        assert_eq!(shown(&slot), (10., 180.));
        // Edited again inside the region; the region's container changes parent.
        assert!(window.makeFirstResponder(Some(&field)));
        let editor = field.currentEditor().expect("a field editor");
        editor.downcast::<NSTextView>().expect("a text view").setSelectedRange(NSRange::new(2, 3));
        let before = editing();
        both(false);
        slot.keep();
        frame(&slot);
        assert_eq!(editing(), before, "a container changing parent keeps the edit");
        assert_eq!(shown(&slot), (10., 180.), "region 2 now stands at 150 in the window");
        // Its row moves out of the regions while it is edited.
        slot.stage(rect(10., 300., 120., 22.), rect(0., 0., 400., 600.));
        frame(&slot);
        assert_eq!(editing(), before, "moving out of a region keeps the edit");
        assert_eq!(shown(&slot), (10., 300.));
        assert!(window.makeFirstResponder(None));
        slot.keep();
        frame(&slot);
        let parent = unsafe { slot.wrapper().superview() }.expect("in the window");
        assert!(std::ptr::eq(&*parent, &*content), "outside the regions once the edit ended");
        assert_eq!(shown(&slot), (10., 300.));
        drop(slot);
        window.close();
    }

    /// PM-696 review: a control that leaves a scrolling region (its row moved
    /// out of the scroll content) is placed in GPUI's view's parent in the
    /// same present, at its new place and hittable there, also when GPUI's
    /// view is embedded off its parent's origin.
    pub fn leaving_a_region(mtm: MainThreadMarker) {
        use gpui::{Bounds, SlotRegionGeometry, point, px, size};
        use gpui_macos::slot_region::probe as regions;
        let rect =
            |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(-20000., -20000., 400., 600.),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let content = window.contentView().expect("a content view");
        // Embedded: GPUI's view sits 20 points in and 40 up in its parent.
        let gpui = NSView::initWithFrame(NSView::alloc(mtm), rect(20., 40., 360., 500.));
        content.addSubview(&gpui);
        let button: Retained<NSView> = unsafe {
            let raw: *mut AnyObject = msg_send![objc2::class!(NSButton), alloc];
            let raw: *mut NSView = msg_send![raw, initWithFrame: rect(0., 0., 80., 20.)];
            Retained::from_raw(raw).expect("a button")
        };
        let slot = NativeControlSlot::new(&gpui, button);
        let shown = |slot: &NativeControlSlot| {
            // The control, inside its wrapper's bleed (P-SLOT-BLEED).
            let w = slot
                .wrapper()
                .subviews()
                .firstObject()
                .expect("the control");
            let r = w.convertRect_toView(w.bounds(), Some(&gpui));
            (r.origin.x, gpui.bounds().size.height - r.origin.y - r.size.height)
        };
        // Scrolled 100 points: content y 150 shows at 50 - 100 + 150 = 100.
        regions::set(
            &gpui,
            &[SlotRegionGeometry {
                id: 1,
                parent: None,
                frame: Bounds::new(point(px(0.), px(50.)), size(px(200.), px(300.))),
                origin: point(px(0.), px(-100.)),
                fade: [px(0.), px(0.)],
            }],
        );
        let open = rect(-1.0e6, -1.0e6, 2.0e6, 2.0e6);
        slot.stage_in_region(1, rect(10., 150., 80., 20.), open);
        probe::painted(&gpui);
        assert!(probe::place(&gpui));
        assert_eq!(shown(&slot), (10., 100.), "in its region");
        // Its row moves out of the scroll content, to GPUI y 30.
        slot.stage(rect(10., 30., 80., 20.), rect(0., 0., 360., 500.));
        probe::painted(&gpui);
        assert!(probe::pending(&gpui), "leaving the region is a move");
        assert!(probe::place(&gpui));
        let parent = unsafe { slot.wrapper().superview() }.expect("in the window");
        assert!(std::ptr::eq(&*parent, &*content), "in GPUI's view's parent");
        assert_eq!(shown(&slot), (10., 30.), "placed in its new parent's coordinates");
        // A press at its centre (GPUI 50, 40) reaches the button.
        let at = gpui.convertPoint_toView(NSPoint::new(50., 500. - 40.), Some(&content));
        let hit = content.hitTest(at).expect("a hit");
        assert!(hit.isDescendantOf(slot.wrapper()), "the press lands on the control");
        drop(slot);
        window.close();
    }

    /// PM-696 review: a drawable the layer gave (a direct window's, taken
    /// off the main thread) is presented by its command buffer once its
    /// rendering is scheduled, never right after the commit as a
    /// CAMetalDisplayLink's drawable is; a moving frame presents with the
    /// transaction.
    pub fn present_modes() {
        use gpui_apple::metal_renderer::{PresentMode, present_mode};
        let drawable = |supplied: bool, link_bound: bool| {
            gpui_apple::metal_renderer::supplied_from_link(supplied, link_bound)
        };
        assert_eq!(present_mode(false, drawable(true, false)), PresentMode::Queued, "a direct window's drawable");
        assert_eq!(present_mode(false, drawable(false, false)), PresentMode::Queued, "one asked for on the main thread");
        assert_eq!(present_mode(false, drawable(true, true)), PresentMode::Link, "a CAMetalDisplayLink update");
        assert_eq!(present_mode(true, drawable(true, false)), PresentMode::Transaction);
        assert_eq!(present_mode(true, drawable(true, true)), PresentMode::Transaction);
    }

    /// PM-696 review: hosted views are published only with a frame that
    /// presents. A frame whose Metal frame could not be prepared (no drawable,
    /// a failed encode) moves nothing and keeps its staging; the next prepared
    /// frame moves the control. A frame that would move views waits while an
    /// earlier frame presented outside a transaction is still in flight.
    pub fn unprepared_frames(mtm: MainThreadMarker) {
        use gpui_macos::composition::waits_for_async_present;
        let rect =
            |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(-20000., -20000., 400., 300.),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let content = window.contentView().expect("a content view");
        let gpui = NSView::initWithFrame(NSView::alloc(mtm), content.bounds());
        content.addSubview(&gpui);
        let button: Retained<NSView> = unsafe {
            let raw: *mut AnyObject = msg_send![objc2::class!(NSButton), alloc];
            let raw: *mut NSView = msg_send![raw, initWithFrame: rect(0., 0., 80., 20.)];
            Retained::from_raw(raw).expect("a button")
        };
        let slot = NativeControlSlot::new(&gpui, button);
        let clip = rect(0., 0., 400., 300.);
        let top = |slot: &NativeControlSlot| {
            let w = slot
                .wrapper()
                .subviews()
                .firstObject()
                .expect("the control");
            let r = w.convertRect_toView(w.bounds(), Some(&gpui));
            gpui.bounds().size.height - r.origin.y - r.size.height
        };
        slot.stage(rect(10., 20., 80., 20.), clip);
        probe::painted(&gpui);
        assert_eq!(probe::publish_frame(&gpui, true), Some(true));
        assert_eq!(top(&slot), 20.);
        // The row moves; its frame gets no drawable.
        slot.stage(rect(10., 60., 80., 20.), clip);
        probe::painted(&gpui);
        assert_eq!(probe::publish_frame(&gpui, false), None, "nothing published");
        assert_eq!(top(&slot), 20., "the control stays where the picture shown has it");
        assert!(probe::pending(&gpui), "its staging waits for the next attempt");
        assert_eq!(probe::publish_frame(&gpui, true), Some(true));
        assert_eq!(top(&slot), 60., "the frame that presents moves it");
        // A moving frame waits for an asynchronous present still in flight;
        // nothing else waits, and AppKit's synchronous paints never do.
        assert!(waits_for_async_present(false, true, true));
        assert!(!waits_for_async_present(false, false, true));
        assert!(!waits_for_async_present(false, true, false));
        assert!(!waits_for_async_present(true, true, true));
        drop(slot);
        window.close();
    }

    /// P-SLOT-REGION: slots in a scrolling region sit in its container at
    /// their content position; a step moves the container only (one view,
    /// whatever the number of slots), in the slot transaction, and each slot
    /// lands on the window position its row is drawn at. Nested regions nest
    /// their containers. `PM_REGION_SLOTS=<n>` sets how many slots the timing
    /// uses (default 300) and prints the per-step cost both ways.
    pub fn regions(mtm: MainThreadMarker) {
        use gpui::{Bounds, SlotRegionGeometry, point, px, size};
        use gpui_macos::slot_region::probe as regions;
        let rect =
            |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(-20000., -20000., 400., 600.),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let content = window.contentView().expect("a content view");
        let gpui = NSView::initWithFrame(NSView::alloc(mtm), content.bounds());
        content.addSubview(&gpui);
        let button = || -> Retained<NSView> {
            unsafe {
                let raw: *mut AnyObject = msg_send![objc2::class!(NSButton), alloc];
                let raw: *mut NSView = msg_send![raw, initWithFrame: rect(0., 0., 80., 20.)];
                Retained::from_raw(raw).expect("a button")
            }
        };
        // Where a slot shows, in GPUI's top-down window points.
        let shown = |slot: &NativeControlSlot| {
            // The control, inside its wrapper's bleed (P-SLOT-BLEED).
            let w = slot
                .wrapper()
                .subviews()
                .firstObject()
                .expect("the control");
            let r = w.convertRect_toView(w.bounds(), Some(&gpui));
            let h = gpui.bounds().size.height;
            (r.origin.x, h - r.origin.y - r.size.height)
        };
        let region = |id, parent, frame: (f32, f32, f32, f32), origin_y: f32| SlotRegionGeometry {
            id,
            parent,
            frame: Bounds::new(point(px(frame.0), px(frame.1)), size(px(frame.2), px(frame.3))),
            origin: point(px(0.), px(origin_y)),
            fade: [px(0.), px(0.)],
        };
        let open = rect(-1.0e6, -1.0e6, 2.0e6, 2.0e6);
        let count: usize = std::env::var("PM_REGION_SLOTS").ok().and_then(|v| v.parse().ok()).unwrap_or(300);
        let slots: Vec<_> = (0..count).map(|_| NativeControlSlot::new(&gpui, button())).collect();
        // Region 1: a panel body at (0, 50), 200 x 300, scrolled to the top.
        let mut offset = 0f32;
        let stage = |slots: &[NativeControlSlot]| {
            for (i, slot) in slots.iter().enumerate() {
                slot.stage_in_region(1, rect(10., 40. * i as f64, 80., 20.), open);
            }
        };
        regions::set(&gpui, &[region(1, None, (0., 50., 200., 300.), offset)]);
        stage(&slots);
        probe::painted(&gpui);
        assert!(probe::place(&gpui), "the first frame shows them");
        let clip = regions::clip(&gpui, 1).expect("one container for the region");
        for (i, slot) in slots.iter().enumerate().take(7) {
            assert_eq!(shown(slot), (10., 50. + 40. * i as f64), "slot {i} at rest");
            let parent = unsafe { slot.wrapper().superview() }.expect("in the window");
            assert!(parent.isDescendantOf(&clip), "slot {i} is in its region's container");
        }
        // Wheel steps: the slots are kept as painted; only the region moves.
        let frames: Vec<_> = slots.iter().map(|s| s.wrapper().frame()).collect();
        for dy in [-12f32, -30., 17., -25., -333.] {
            offset += dy;
            regions::set(&gpui, &[region(1, None, (0., 50., 200., 300.), offset)]);
            for slot in &slots {
                slot.keep();
            }
            probe::painted(&gpui);
            assert!(probe::pending(&gpui), "a moving region is a move, known before");
            assert!(probe::place(&gpui), "a moving region presents with the transaction");
            // Those in the window (P-SLOT-LAZY keeps the rest out).
            for (i, slot) in slots.iter().enumerate().take(12) {
                if unsafe { slot.wrapper().superview() }.is_none() {
                    continue;
                }
                let y = 50. + 40. * i as f64 + f64::from(offset);
                assert_eq!(shown(slot), (10., y), "slot {i} after a step of {dy}");
            }
            let same = slots.iter().zip(&frames).all(|(s, f)| s.wrapper().frame() == *f);
            assert!(same, "no slot's own frame changed: the step moved one view");
            // The next frame, at the same offset (another view drew).
            for slot in &slots {
                slot.keep();
            }
            probe::painted(&gpui);
            assert!(!probe::pending(&gpui) && !probe::place(&gpui), "a frame that does not scroll moves nothing");
        }
        // Nested: region 2 sits at (0, 80) in region 1's content, 200 x 100.
        let inner = NativeControlSlot::new(&gpui, button());
        let (mut outer_y, mut inner_y) = (0f32, 0f32);
        let set = |outer_y, inner_y| {
            regions::set(
                &gpui,
                &[
                    region(1, None, (0., 50., 200., 300.), outer_y),
                    region(2, Some(1), (0., 80., 200., 100.), inner_y),
                ],
            )
        };
        for (outer_step, inner_step) in [(0., 0.), (-20., 0.), (0., -15.), (7., -9.)] {
            outer_y += outer_step;
            inner_y += inner_step;
            set(outer_y, inner_y);
            inner.stage_in_region(2, rect(10., 60., 80., 20.), open);
            for slot in &slots {
                slot.keep();
            }
            probe::painted(&gpui);
            probe::place(&gpui);
            let y = 50. + f64::from(outer_y) + 80. + f64::from(inner_y) + 60.;
            assert_eq!(shown(&inner), (10., y), "nested slot after ({outer_step}, {inner_step})");
        }
        let inner_clip = regions::clip(&gpui, 2).expect("a container for the inner region");
        assert!(inner_clip.isDescendantOf(&clip), "the inner container is in the outer's content");
        // A frame that stages no slot of a region hides its container.
        regions::set(&gpui, &[region(1, None, (0., 50., 200., 300.), outer_y)]);
        probe::painted(&gpui);
        assert!(probe::place(&gpui));
        assert!(clip.isHidden(), "a region with no slot shown hides");
        // Per-step cost with `count` slots: the region's step, against every
        // slot moved by its own frame (the path before P-SLOT-REGION).
        let mut region_ms = Vec::new();
        let mut each_ms = Vec::new();
        for step in 0..60 {
            let y = -(step as f32) * 7.;
            regions::set(&gpui, &[region(1, None, (0., 50., 200., 300.), y)]);
            stage(&slots);
            probe::painted(&gpui);
            let at = Instant::now();
            probe::place(&gpui);
            region_ms.push(at.elapsed().as_secs_f64() * 1e3);
        }
        for step in 0..61 {
            let y = -(step as f32) * 7.;
            for (i, slot) in slots.iter().enumerate() {
                slot.stage(rect(10., 50. + 40. * i as f64 + f64::from(y), 80., 20.), rect(0., 50., 200., 300.));
            }
            probe::painted(&gpui);
            let at = Instant::now();
            probe::place(&gpui);
            // The first takes every slot out of the container.
            if step > 0 {
                each_ms.push(at.elapsed().as_secs_f64() * 1e3);
            }
        }
        let median = |v: &mut Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        };
        println!(
            "slot regions: {count} slots, per step p50 {:.3} ms moving the region, {:.3} ms moving each slot",
            median(&mut region_ms),
            median(&mut each_ms)
        );
        drop(slots);
        drop(inner);
        window.close();
    }

    /// P-HIDDEN-MOVES: a hosted view hidden before and after a frame (a
    /// dense field at rest, a control scrolled out of its clip) follows its
    /// row without making the frame a synchronous present; the frame that
    /// shows it again does.
    pub fn hidden_moves(mtm: MainThreadMarker) {
        use gpui_macos::native_text::{NativeTextSlot, TextKind};
        let rect =
            |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(-20000., -20000., 400., 300.),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let content = window.contentView().expect("a content view");
        let gpui = NSView::initWithFrame(NSView::alloc(mtm), content.bounds());
        content.addSubview(&gpui);
        let clip = rect(0., 0., 400., 300.);
        // A dense number field at rest: drawn by GPUI, its editor hidden.
        let field = NativeTextSlot::new(&gpui, TextKind::DenseNumber, "Width", "128");
        field.stage(rect(10., 10., 90., 22.), clip);
        probe::painted(&gpui);
        probe::place(&gpui);
        for y in [14., 30., 80., 200.] {
            field.stage(rect(10., y, 90., 22.), clip);
            probe::painted(&gpui);
            assert!(!probe::pending(&gpui), "a field at rest moved at {y}");
            assert!(!probe::place(&gpui));
        }
        // Clicked: its editor shows where the row now is, stays open, and takes the keyboard.
        field.begin_editing();
        field.stage(rect(10., 200., 90., 22.), clip);
        probe::painted(&gpui);
        assert!(probe::place(&gpui), "the editor shows");
        assert!(field.is_editing(), "dense number field must stay in editing mode after focusing");
        assert!(field.snapshot_visible(), "dense number field wrapper must stay visible");
        assert!(field.has_keyboard(), "dense number field must hold AppKit's field editor");
        assert!(
            field.take_events().is_empty(),
            "focusing a dense number field must not immediately end/commit the edit"
        );
        drop(field);
        // A control below its clip (scrolled out), moving on below it.
        let button: Retained<NSView> = unsafe {
            let raw: *mut AnyObject = msg_send![objc2::class!(NSButton), alloc];
            let raw: *mut NSView = msg_send![raw, initWithFrame: rect(0., 0., 80., 20.)];
            Retained::from_raw(raw).expect("a button")
        };
        let slot = NativeControlSlot::new(&gpui, button);
        slot.stage(rect(10., 20., 80., 20.), clip);
        probe::painted(&gpui);
        assert!(probe::place(&gpui), "shown");
        slot.stage(rect(10., 320., 80., 20.), clip);
        probe::painted(&gpui);
        assert!(probe::place(&gpui), "hidden as it leaves");
        for y in [340., 400., 700.] {
            slot.stage(rect(10., y, 80., 20.), clip);
            probe::painted(&gpui);
            assert!(!probe::place(&gpui), "out of its clip, moved at {y}");
        }
        slot.stage(rect(10., 100., 80., 20.), clip);
        probe::painted(&gpui);
        assert!(probe::place(&gpui), "back in");
        assert!(!slot.wrapper().isHidden());
        window.close();
    }

    /// P-HIDDEN-MOVES + P-SLOT-REGION: a scrolling region that only holds
    /// hidden slots (dense number fields at rest, or controls scrolled wholly
    /// outside the viewport) must not wake its region container or trigger a
    /// synchronous CATransaction present on scroll steps; as soon as a dense
    /// field begins editing or a control scrolls into view, it activates and
    /// stays locked to its row.
    pub fn hidden_in_region_no_transaction(mtm: MainThreadMarker) {
        use gpui::{Bounds, SlotRegionGeometry, point, px, size};
        use gpui_macos::native_text::{NativeTextSlot, TextKind};
        use gpui_macos::slot_region::probe as regions;
        let rect =
            |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(-20000., -20000., 400., 400.),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let content = window.contentView().expect("a content view");
        let gpui = NSView::initWithFrame(NSView::alloc(mtm), content.bounds());
        content.addSubview(&gpui);
        let open = rect(-1.0e6, -1.0e6, 2.0e6, 2.0e6);
        let set_region = |offset: f32| {
            regions::set(
                &gpui,
                &[SlotRegionGeometry {
                    id: 1,
                    parent: None,
                    frame: Bounds::new(point(px(0.), px(50.)), size(px(200.), px(200.))),
                    origin: point(px(0.), px(offset)),
                    fade: [px(0.), px(0.)],
                }],
            );
        };
        let field = NativeTextSlot::new(&gpui, TextKind::DenseNumber, "Scale", "100");
        let button: Retained<NSView> = unsafe {
            let raw: *mut AnyObject = msg_send![objc2::class!(NSButton), alloc];
            let raw: *mut NSView = msg_send![raw, initWithFrame: rect(0., 0., 80., 20.)];
            Retained::from_raw(raw).expect("a button")
        };
        let offscreen = NativeControlSlot::new(&gpui, button);
        // Dense field is in-viewport at rest (hidden), button is below viewport (y=500).
        for offset in [0f32, -16., -40., -80., -120.] {
            set_region(offset);
            field.stage_in_region(1, rect(10., 20., 80., 20.), open);
            offscreen.stage_in_region(1, rect(10., 500., 80., 20.), open);
            probe::painted(&gpui);
            assert!(
                !probe::pending(&gpui),
                "hidden region slots must not request transaction at offset {offset}"
            );
            assert!(
                !probe::place(&gpui),
                "hidden region slots must not move container at offset {offset}"
            );
            assert!(
                regions::clip(&gpui, 1).is_none_or(|c| c.isHidden()),
                "region container stays absent/hidden when no slot is visible"
            );
        }
        // Editing the dense field immediately activates the container and shows it.
        field.begin_editing();
        set_region(-10.);
        field.stage_in_region(1, rect(10., 20., 80., 20.), open);
        offscreen.stage_in_region(1, rect(10., 500., 80., 20.), open);
        probe::painted(&gpui);
        assert!(probe::pending(&gpui), "editing field must trigger transaction");
        assert!(probe::place(&gpui), "editing field activates region container");
        let clip = regions::clip(&gpui, 1).expect("container made for editing field");
        assert!(!clip.isHidden());
        // Scrolling while editing moves the container so the field stays locked to its row.
        set_region(-25.);
        field.keep();
        offscreen.keep();
        probe::painted(&gpui);
        assert!(probe::pending(&gpui), "scroll while editing must stay transactional");
        assert!(probe::place(&gpui));
        // Scroll the offscreen button into view (offset -400 -> button at y=100 in 200pt view).
        field.blur();
        set_region(-400.);
        field.keep();
        offscreen.keep();
        probe::painted(&gpui);
        assert!(probe::pending(&gpui), "revealed control must trigger transaction");
        assert!(probe::place(&gpui));
        assert!(!offscreen.wrapper().isHidden());
        drop(field);
        drop(offscreen);
        window.close();
    }

    /// The decision a draw makes before it touches a hosted view.
    pub fn policy() {
        use LinkDrawable::{Ready, Stale, Wait};
        // Under the link: its drawable, unless a hosted view would move (a
        // link's drawable is shown at the link's time, not the transaction's)
        // or the link keeps offering the size before a resize.
        assert_eq!(step(Pace::Link, Ready, false, false), Step::Link);
        assert_eq!(step(Pace::Link, Ready, true, false), Step::EnterDirect);
        assert_eq!(step(Pace::Link, Wait, false, false), Step::Defer);
        assert_eq!(step(Pace::Link, Wait, true, false), Step::Defer);
        assert_eq!(step(Pace::Link, Stale, false, false), Step::EnterDirect);
        assert_eq!(step(Pace::Link, Stale, true, false), Step::EnterDirect);
        // Direct: only ever into a drawable already in hand; without one the
        // scene and the views wait together.
        for link in [Ready, Wait, Stale] {
            for pending in [false, true] {
                assert_eq!(step(Pace::Direct, link, pending, true), Step::Direct);
                assert_eq!(step(Pace::Direct, link, pending, false), Step::Defer);
            }
        }
        // No decision draws into a wrong size or asks the layer on the main
        // thread: those would be steps this enum does not have.
        // One stay for a whole scroll: the window is direct until nothing
        // has moved for the linger, no frame waits and no drawable is on
        // its way (a link must not be made while the layer is being asked).
        let short = DIRECT_LINGER - Duration::from_millis(1);
        assert!(!leaves_direct(Duration::ZERO, false, true));
        assert!(!leaves_direct(short, false, true));
        assert!(leaves_direct(DIRECT_LINGER, false, true));
        assert!(!leaves_direct(DIRECT_LINGER, true, true));
        assert!(!leaves_direct(DIRECT_LINGER, false, false));
    }

    /// Drawables come from the layer on another thread; the main thread
    /// takes one that has arrived and has the right size, or none, at once.
    pub fn drawables() {
        let size = |w: f64, h: f64| core_graphics::geometry::CGSize::new(w, h);
        let layer = new_window_layer(false);
        layer.set_device(&metal::Device::system_default().expect("a Metal device"));
        layer.set_pixel_format(metal::MTLPixelFormat::BGRA8Unorm);
        layer.set_drawable_size(size(64., 48.));
        let bounded: bool =
            unsafe { msg_send![layer.as_ptr() as *mut AnyObject, allowsNextDrawableTimeout] };
        assert!(bounded, "the layer gives up on a full pool");
        let mut source = DrawableSource::new(layer.clone());
        let prompt = |what: &str, at: Instant| {
            assert!(
                at.elapsed() < Duration::from_millis(100),
                "{what} waited {:?} on the main thread",
                at.elapsed()
            );
        };
        let arrives = |source: &mut DrawableSource, want: (u64, u64)| {
            let asked = Instant::now();
            loop {
                if let Some(drawable) = source.take(want) {
                    return drawable;
                }
                assert!(
                    asked.elapsed() < Duration::from_secs(5),
                    "no drawable arrived"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        // Nothing asked yet: none, at once, and one is on its way.
        let at = Instant::now();
        assert!(source.take((64, 48)).is_none());
        prompt("an empty take", at);
        let first = arrives(&mut source, (64, 48));
        assert_eq!(
            (first.texture().width(), first.texture().height()),
            (64, 48)
        );
        // One of the size before a resize is never handed out: it goes back
        // and one of the new size is asked for.
        source.request();
        let asked = Instant::now();
        while !source.idle() {
            assert!(asked.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(2));
        }
        layer.set_drawable_size(size(128., 96.));
        let at = Instant::now();
        assert!(source.take((128, 96)).is_none(), "a 64×48 one is in hand");
        prompt("a take of another size", at);
        let second = arrives(&mut source, (128, 96));
        assert_eq!(second.texture().width(), 128);
        // The layer's pool in use: the wait is the source's, not the caller's.
        let third = arrives(&mut source, (128, 96));
        let at = Instant::now();
        assert!(source.take((128, 96)).is_none());
        assert!(!source.idle(), "asked, and waiting off the main thread");
        prompt("a take from a full pool", at);
        drop(third);
        drop(arrives(&mut source, (128, 96)));
        // What it holds can be given back, so a link may own the layer again.
        source.request();
        let asked = Instant::now();
        while !source.idle() {
            assert!(asked.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(2));
        }
        source.release();
        assert!(source.idle());
        drop((first, second));
    }

    /// A control staged by a paint that never reached the screen is not
    /// placed over a later scene that left it out.
    pub fn paints(mtm: MainThreadMarker) {
        let rect =
            |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(-20000., -20000., 400., 300.),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let content = window.contentView().expect("a content view");
        let gpui = NSView::initWithFrame(NSView::alloc(mtm), content.bounds());
        content.addSubview(&gpui);
        let button: Retained<NSView> = Retained::into_super(Retained::into_super(
            NSButton::initWithFrame(NSButton::alloc(mtm), NSRect::ZERO),
        ));
        let slot = NativeControlSlot::new(&gpui, button);
        let (bounds, clip) = (rect(10., 20., 80., 24.), rect(0., 0., 400., 300.));
        // Paint A stages it. Asking whether a present would move it touches
        // nothing.
        slot.stage(bounds, clip);
        probe::painted(&gpui);
        assert!(probe::pending(&gpui));
        assert!(slot.wrapper().isHidden());
        // Not shown yet, it is not in the window: AppKit lays out none of a
        // long list's controls until a paint shows them (P-SLOT-LAZY).
        assert!(unsafe { slot.wrapper().superview() }.is_none());
        // A never reaches the screen (no drawable). Paint B leaves it out:
        // the frame that shows B does not show it.
        probe::painted(&gpui);
        assert!(!probe::pending(&gpui), "A's staging is not in B's scene");
        assert!(!probe::place(&gpui));
        assert!(slot.wrapper().isHidden());
        // Paint C stages it and is presented: it stands where C put it
        // (AppKit's y runs up from the bottom of the 300 pt content).
        slot.stage(bounds, clip);
        probe::painted(&gpui);
        assert!(probe::pending(&gpui));
        assert!(probe::place(&gpui));
        assert!(!slot.wrapper().isHidden());
        assert!(unsafe { slot.wrapper().superview() }.is_some_and(|v| v == content));
        // The wrapper keeps 24 pt around the control for a glass rim and
        // shadow (P-SLOT-BLEED), clamped to the clip; the control stands at its bounds inside it.
        assert_eq!(slot.wrapper().frame(), rect(0., 232., 114., 68.));
        let control = slot
            .wrapper()
            .subviews()
            .firstObject()
            .expect("the control");
        assert_eq!(control.frame(), rect(10., 24., 80., 24.));
        // A press in the bleed, outside the control, is GPUI's (a point in
        // the content view's coordinates); one on the control is the control's.
        assert!(slot.wrapper().hitTest(NSPoint::new(4., 250.)).is_none());
        assert!(slot.wrapper().hitTest(NSPoint::new(50., 268.)).is_some());
        // Paint D reuses a cached view: it keeps its place and nothing moves.
        slot.keep();
        probe::painted(&gpui);
        assert!(!probe::pending(&gpui));
        assert!(!probe::place(&gpui));
        assert!(!slot.wrapper().isHidden());
        // Two paints before one present (a draw nobody showed, then the one
        // that is shown): the later one decides. It moved the control.
        slot.stage(rect(10., 60., 80., 24.), clip);
        probe::painted(&gpui);
        slot.stage(rect(10., 100., 80., 24.), clip);
        probe::painted(&gpui);
        assert!(probe::place(&gpui));
        assert_eq!(slot.wrapper().frame(), rect(0., 152., 114., 72.));
        // Paint E leaves it out: the present hides it.
        probe::painted(&gpui);
        assert!(probe::pending(&gpui));
        assert!(probe::place(&gpui));
        assert!(slot.wrapper().isHidden());
        drop(slot);
        probe::forget(&gpui);
    }

    /// Record when AppKit would enter menu tracking without opening a menu.
    pub fn popup_keys(mtm: MainThreadMarker) {
        use objc2::define_class;
        use objc2_app_kit::{NSControl, NSPopUpButton, NSResponder};
        use objc2_foundation::NSObject;

        define_class!(
            #[unsafe(super(NSPopUpButton, NSButton, NSControl, NSView, NSResponder, NSObject))]
            #[thread_kind = MainThreadOnly]
            #[name = "PMTestKeyboardPopup"]
            struct KeyboardPopup;
            impl KeyboardPopup {
                #[unsafe(method(performClick:))]
                fn perform_click(&self, _: Option<&AnyObject>) {
                    self.setTag(self.tag() + 1);
                }
            }
        );
        let frame = NSRect::new(NSPoint::ZERO, NSSize::new(120., 32.));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let button = KeyboardPopup::alloc(mtm).set_ivars(());
        let popup: Retained<KeyboardPopup> = unsafe {
            msg_send![super(button), initWithFrame: frame, pullsDown: false]
        };
        let rows = PopupRows::with_popup(Retained::into_super(popup), &[json!("A")]);
        rows.popup.setTag(0);
        window.contentView().unwrap().addSubview(&rows.popup);
        let drain_press = || {
            let start = Instant::now();
            while rows.key_pending() {
                assert!(start.elapsed() < Duration::from_secs(2), "press never ran");
                NSRunLoop::currentRunLoop()
                    .runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
            }
        };
        assert!(!rows.key("left"));
        assert!(!rows.key_pending());
        for key in ["space", "enter", "up", "down"] {
            let before = rows.popup.tag();
            assert!(rows.key(key));
            assert_eq!(rows.popup.tag(), before, "{key} tracked during GPUI dispatch");
            drain_press();
            assert_eq!(rows.popup.tag(), before + 1, "{key} should open the menu");
        }
        // The shortcut resolver can replay several keys in one turn.
        assert!(rows.key("down"));
        assert!(rows.key("down"));
        drain_press();
        assert_eq!(rows.popup.tag(), 5, "replayed keys should open only once");

        // The panel can change before AppKit handles the request.
        assert!(rows.key("enter"));
        rows.popup.setEnabled(false);
        drain_press();
        rows.popup.setEnabled(true);
        assert!(rows.key("space"));
        rows.popup.setHidden(true);
        drain_press();
        rows.popup.setHidden(false);
        assert!(rows.key("up"));
        rows.popup.removeFromSuperview();
        drain_press();
        assert_eq!(rows.popup.tag(), 5, "a stale press should be discarded");
    }

    /// A pop-up whose rows the host lists (Parent: every layer) shows only
    /// its current row until its menu is about to show; then it lists them
    /// all with the current row still selected, and a choice is that row.
    pub fn host_rows() {
        let row = |v: serde_json::Value, label: &str| json!({ "v": v, "label": label });
        let shown = [row(json!(null), "None"), row(json!("b"), "Layer B")];
        let rows = PopupRows::new(&shown);
        rows.popup.selectItemAtIndex(1);
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let source = {
            let asked = asked.clone();
            std::rc::Rc::new(move || {
                asked.set(asked.get() + 1);
                let mut all = vec![json!({ "v": null, "label": "None" })];
                for id in ["a", "b", "c", "d"] {
                    all.push(json!({ "v": id, "label": format!("Layer {}", id.to_uppercase()) }));
                }
                all
            }) as pm_shell::native_control::RowSource
        };
        rows.fill_rows(Some(source));
        assert_eq!(
            rows.popup.numberOfItems(),
            2,
            "nothing is listed before the menu opens"
        );
        assert_eq!(asked.get(), 0);
        rows.menu_will_show();
        assert_eq!(asked.get(), 1);
        assert_eq!(rows.popup.numberOfItems(), 5);
        assert_eq!(
            rows.popup.indexOfSelectedItem(),
            2,
            "Layer B stays selected"
        );
        rows.popup.selectItemAtIndex(4);
        rows.act();
        assert_eq!(rows.chosen.try_recv().ok(), Some(json!("d")));
        // The next publication shows the closed button's rows again.
        rows.update(
            &[row(json!(null), "None"), row(json!("d"), "Layer D")],
            &json!("d"),
        );
        assert_eq!(rows.popup.numberOfItems(), 2);
        // A source that no longer offers the current row keeps it listed.
        let gone = std::rc::Rc::new(|| vec![json!({ "v": null, "label": "None" })])
            as pm_shell::native_control::RowSource;
        rows.popup.selectItemAtIndex(1);
        rows.fill_rows(Some(gone));
        rows.menu_will_show();
        assert_eq!(rows.popup.numberOfItems(), 2);
        assert_eq!(rows.popup.indexOfSelectedItem(), 1);
    }

    /// A form's pop-up shows the value the tree names, also after someone
    /// picked another in it and it moved on (the workspace they were on was
    /// deleted), and when its rows change with it.
    pub fn form_value() {
        use pm_shell::native_control::{ControlSpec, FormControl, Kind};
        let row = |v: &str, label: &str| json!({ "v": v, "label": label });
        let all = [row("a", "Harbour"), row("b", "Short Stay"), row("c", "Tide")];
        let (sender, _chosen) = async_channel::unbounded();
        let tokens = pm_design::Tokens::new(pm_design::Scheme::Light, Default::default());
        let spec = ControlSpec {
            kind: Kind::Popup,
            label: "Workspace",
            identifier: "which",
            value: &json!("a"),
            options: all.to_vec(),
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
        };
        let control = FormControl::new(&spec, &tokens, sender);
        let popup = control.view().downcast_ref::<objc2_app_kit::NSPopUpButton>().unwrap();
        let shown = || popup.titleOfSelectedItem().map(|t| t.to_string()).unwrap_or_default();
        control.update(&json!("a"), &all, false);
        popup.selectItemAtIndex(1);
        control.update(&json!("b"), &all, false);
        assert_eq!(shown(), "Short Stay");
        control.update(&json!("c"), &all, false);
        assert_eq!(shown(), "Tide", "the same rows, another value");
        control.update(&json!("c"), &[row("a", "Harbour"), row("c", "Tide")], false);
        assert_eq!(shown(), "Tide", "other rows, the same value");
    }

    /// A pop-up's rows while its menu is open.
    pub fn rows() {
        let row = |v: serde_json::Value, label: &str| json!({ "v": v, "label": label });
        let options = [
            row(json!("fit"), "Fit (38 %)"),
            row(json!(0.5), "50 %"),
            row(json!(1), "100 %"),
        ];
        let rows = PopupRows::new(&options);
        let items = || -> Vec<usize> {
            (0..rows.popup.numberOfItems())
                .map(|i| Retained::as_ptr(&rows.popup.itemAtIndex(i).unwrap()) as usize)
                .collect()
        };
        let title = |i: isize| rows.popup.itemAtIndex(i).unwrap().title().to_string();
        let menu = rows.popup.menu().expect("a menu");
        let post = |name: &objc2_foundation::NSNotificationName| unsafe {
            NSNotificationCenter::defaultCenter().postNotificationName_object(name, Some(&menu));
        };
        let turn = || {
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.05));
        };
        let shown = items();
        assert_eq!(shown.len(), 3);
        unsafe { post(NSMenuDidBeginTrackingNotification) };
        assert!(rows.key("down"));
        assert!(!rows.key_pending(), "an open menu must not reopen");
        // The zoom row names the current zoom: a new title, the same items
        // (the one under the pointer stays the one under the pointer).
        let renamed = [
            row(json!("fit"), "Fit (40 %)"),
            row(json!(0.5), "50 %"),
            row(json!(1), "100 %"),
        ];
        rows.update(&renamed, &json!("fit"));
        assert_eq!(items(), shown);
        assert_eq!(title(0), "Fit (40 %)");
        // Other rows while the menu is open: its items stay, and choosing
        // one still means the row it showed.
        let longer = [
            row(json!("new"), "New"),
            row(json!("fit"), "Fit (40 %)"),
            row(json!(0.5), "50 %"),
            row(json!(1), "100 %"),
        ];
        rows.update(&longer, &json!(1));
        assert_eq!(items(), shown);
        rows.popup.selectItemAtIndex(1);
        unsafe { post(NSMenuDidEndTrackingNotification) };
        assert_eq!(
            items(),
            shown,
            "the rows stay until the action has gone out"
        );
        rows.act();
        assert_eq!(rows.chosen.try_recv().ok(), Some(json!(0.5)));
        // The next turn of the run loop shows the new rows, with the
        // publication's value selected.
        turn();
        assert_eq!(rows.popup.numberOfItems(), 4);
        assert_eq!(title(0), "New");
        assert_eq!(rows.popup.indexOfSelectedItem(), 3);
        rows.popup.selectItemAtIndex(0);
        rows.act();
        assert_eq!(rows.chosen.try_recv().ok(), Some(json!("new")));
        // A closed menu takes other rows at once.
        rows.update(&options, &json!("fit"));
        assert_eq!(rows.popup.numberOfItems(), 3);
        // Reopened before the pending rows were shown: they wait again.
        unsafe { post(NSMenuDidBeginTrackingNotification) };
        rows.update(&longer, &json!("fit"));
        unsafe { post(NSMenuDidEndTrackingNotification) };
        unsafe { post(NSMenuDidBeginTrackingNotification) };
        turn();
        assert_eq!(rows.popup.numberOfItems(), 3);
        unsafe { post(NSMenuDidEndTrackingNotification) };
        turn();
        assert_eq!(rows.popup.numberOfItems(), 4);
        // Two rows of one title are two rows.
        rows.update(&[row(json!(1), "Same"), row(json!(2), "Same")], &json!(2));
        assert_eq!(rows.popup.numberOfItems(), 2);
        rows.popup.selectItemAtIndex(1);
        rows.act();
        assert_eq!(rows.chosen.try_recv().ok(), Some(json!(2)));
    }

    /// A window that opens on Home hides its viewer slot before the first
    /// project frame gives it a transform. The hide reaches the Metal layer
    /// (still the view's backing layer); clipping then makes a root the
    /// view's layer, so showing the view alone left the picture hidden (an
    /// empty viewer and the viewer's ground). Showing the slot shows it.
    pub fn viewer_slot(mtm: MainThreadMarker) {
        use pm_shell::viewer_slot;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(-20000., -20000.), NSSize::new(400., 300.)),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let content = window.contentView().expect("a content view");
        let hidden = |layer: &metal::MetalLayer| -> bool {
            unsafe { msg_send![layer.as_ptr() as *mut AnyObject, isHidden] }
        };
        let slot = || {
            let view = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
            view.setWantsLayer(true);
            let layer = metal::MetalLayer::new();
            unsafe {
                let _: () = msg_send![&*view, setLayer: layer.as_ptr() as *mut AnyObject];
            }
            content.addSubview(&view);
            (view, layer)
        };
        // The trap, as AppKit has it: the view's hide stays on the layer.
        let (view, layer) = slot();
        view.setHidden(true);
        assert!(hidden(&layer), "hiding a layer-backed view hides its layer");
        viewer_slot::clip(&view, &layer, 0);
        view.setHidden(false);
        assert!(hidden(&layer), "the clipped picture stays hidden");
        // Home first, then a project: the picture shows.
        let (view, layer) = slot();
        viewer_slot::show(&view, &layer, false);
        viewer_slot::clip(&view, &layer, 0);
        viewer_slot::show(&view, &layer, true);
        assert!(!view.isHidden() && !hidden(&layer), "the picture shows");
        let root = view.layer().expect("the clipping root");
        let sub: *mut AnyObject =
            unsafe { msg_send![layer.as_ptr() as *mut AnyObject, superlayer] };
        assert_eq!(sub, Retained::as_ptr(&root) as *mut AnyObject);
        // And hidden again with Home.
        viewer_slot::show(&view, &layer, false);
        assert!(view.isHidden());
        window.close();
    }

    /// Studio 3D's Camera and Viewport shape the picture differently, and the
    /// layer takes the new shape before the new view is drawn: the picture it
    /// still shows keeps its size and its place, where a resized panel's fills.
    pub fn held_picture() {
        use pm_shell::viewer_slot;
        let rect =
            |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let layer = metal::MetalLayer::new();
        let gravity = || -> String {
            let g: Retained<objc2_foundation::NSString> =
                unsafe { msg_send![layer.as_ptr() as *mut AnyObject, contentsGravity] };
            g.to_string()
        };
        let (shot, all) = (rect(100., 20., 400., 225.), rect(0., 0., 600., 265.));
        viewer_slot::place(&layer, shot, false);
        assert_eq!(gravity(), "resize");
        // To the Viewport: held about the middle, which both shapes share.
        viewer_slot::place(&layer, all, true);
        assert_eq!(gravity(), "center");
        let middle = |r: NSRect| (r.origin.x + r.size.width / 2., r.origin.y + r.size.height / 2.);
        assert_eq!(middle(shot), middle(all));
        // Placed again before the picture arrives: still held.
        viewer_slot::place(&layer, all, false);
        assert_eq!(gravity(), "center");
        // A panel resized meanwhile fills as ever.
        viewer_slot::place(&layer, rect(0., 0., 700., 265.), false);
        assert_eq!(gravity(), "resize");
        viewer_slot::place(&layer, shot, true);
        viewer_slot::fit_picture(&layer, false);
        assert_eq!(gravity(), "resize", "the new view's picture is in");
    }

    /// An opaque GPUI popover (such as Inspector's color picker) hides native
    /// controls beneath it whether those controls are staged before or after
    /// `occlude_below` (including via `keep()` on another panel), and they
    /// reappear on the next paint once the overlay closes.
    pub fn occluded_native_control(mtm: MainThreadMarker) {
        use gpui_macos::native_control::occlude_below;
        let rect =
            |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(-20000., -20000., 400., 300.),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        let content = window.contentView().expect("a content view");
        let gpui = NSView::initWithFrame(NSView::alloc(mtm), content.bounds());
        content.addSubview(&gpui);
        let button: Retained<NSView> = Retained::into_super(Retained::into_super(
            NSButton::initWithFrame(NSButton::alloc(mtm), NSRect::ZERO),
        ));
        let slot = NativeControlSlot::new(&gpui, button);
        let bounds = rect(100., 120., 80., 24.);
        let clip = rect(0., 0., 400., 300.);
        let overlay = rect(80., 100., 140., 120.);

        // Visible normally.
        slot.stage(bounds, clip);
        probe::painted(&gpui);
        assert!(probe::place(&gpui));
        assert!(!slot.wrapper().isHidden());

        // Control staged BEFORE overlay is hidden.
        slot.stage(bounds, clip);
        occlude_below(&gpui, overlay);
        probe::painted(&gpui);
        assert!(probe::place(&gpui));
        assert!(slot.wrapper().isHidden(), "staged before overlay must hide");

        // Overlay staged BEFORE another panel keeps/stages the control still hides it.
        occlude_below(&gpui, overlay);
        slot.keep();
        probe::painted(&gpui);
        probe::place(&gpui);
        assert!(slot.wrapper().isHidden(), "kept after overlay must stay hidden");

        // Overlay closes: control reappears on the next paint.
        slot.keep();
        probe::painted(&gpui);
        assert!(probe::place(&gpui));
        assert!(!slot.wrapper().isHidden(), "control must reappear after overlay closes");

        // A frame that replays the whole workspace keeps what is on screen,
        // and only that.
        let away = NativeControlSlot::new(&gpui, Retained::into_super(Retained::into_super(
            NSButton::initWithFrame(NSButton::alloc(mtm), NSRect::ZERO),
        )));
        away.stage(rect(100., 400., 80., 24.), clip);
        gpui_macos::native_control::keep_shown(&gpui);
        probe::painted(&gpui);
        probe::place(&gpui);
        gpui_macos::native_control::keep_shown(&gpui);
        probe::painted(&gpui);
        probe::place(&gpui);
        assert!(!slot.wrapper().isHidden(), "a replayed frame keeps its controls");
        assert!(away.wrapper().isHidden());
        drop(away);

        drop(slot);
        probe::forget(&gpui);
        window.close();
    }
}
