//! An HTML page in use. Double-clicking an HTML element runs its page in a
//! web view over the element: laid out at the element's viewport, as the
//! page's author sized it and as its picture shows it, and scaled to the
//! element on screen, following it as the board pans and zooms. Escape, or
//! a press anywhere outside it, puts the picture back.
use crate::{canvas::Canvas, paint};
use block2::RcBlock;
use gpui::*;
use gpui_macos::native_control::NativeControlSlot;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::AnyObject,
};
use objc2_app_kit::{NSEvent, NSEventMask, NSResponder, NSView};
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize};
use objc2_web_kit::WKWebView;
use pm_storyboard::{Id, Kind};
use pm_storyboard_media::html::{self, Viewport};
use std::{ptr::NonNull, rc::Rc};

/// The key code of Escape.
const ESCAPE: u16 = 53;

pub(crate) struct PageIvars {
    web: Retained<WKWebView>,
    /// The page's layout width, CSS pixels.
    width: f64,
}

define_class!(
    /// Holds a live page at its layout width, whatever size it is drawn: an
    /// element smaller than the page's viewport draws it smaller through
    /// this view's bounds, one larger zooms it in WebKit. (WebKit's zoom
    /// alone can't make it smaller: it raises small text to its minimum
    /// size, and the page reflows away from its picture.)
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMStoryboardLivePage"]
    #[ivars = PageIvars]
    pub(crate) struct PageView;

    unsafe impl NSObjectProtocol for PageView {}

    impl PageView {
        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            // SAFETY: NSView's own.
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.fit();
        }
    }
);

impl PageView {
    fn new(mtm: MainThreadMarker, web: Retained<WKWebView>, width: f64) -> Retained<Self> {
        let frame = web.frame();
        let this = Self::alloc(mtm).set_ivars(PageIvars { web: web.clone(), width: width.max(1.) });
        // SAFETY: NSView's designated initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            // SAFETY: a Core Animation constant.
            layer.setMinificationFilter(unsafe { objc2_quartz_core::kCAFilterTrilinear });
        }
        view.addSubview(&web);
        view.fit();
        view
    }

    /// Lays the page out at its width in this view's frame. Drawn smaller,
    /// it is drawn whole at full size first and then made smaller smoothly,
    /// as its picture is, rather than with its text breaking up.
    fn fit(&self) {
        let size = self.frame().size;
        let PageIvars { web, width } = self.ivars();
        if size.width <= 0. || size.height <= 0. {
            return;
        }
        let scale = size.width / width;
        let (inside, zoom) = if scale < 1. { (NSSize::new(*width, size.height / scale), 1.) } else { (size, scale) };
        if let Some(layer) = self.layer() {
            layer.setShouldRasterize(scale < 1.);
            layer.setRasterizationScale(self.window().map_or(2., |w| w.backingScaleFactor()));
        }
        self.setBoundsSize(inside);
        self.setBoundsOrigin(NSPoint::ZERO);
        web.setFrame(NSRect::new(NSPoint::ZERO, inside));
        // SAFETY: a live web view on the main thread.
        unsafe {
            if (web.pageZoom() - zoom).abs() > 1e-4 {
                web.setPageZoom(zoom);
            }
        }
    }
}

/// The page in use, over its element.
pub(crate) struct Live {
    pub id: Id,
    web: Retained<WKWebView>,
    slot: Rc<NativeControlSlot>,
    /// Watches for Escape while the page has the keyboard.
    monitor: Option<Retained<AnyObject>>,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.slot.hide();
        if let Some(monitor) = self.monitor.take() {
            // SAFETY: the monitor `addLocalMonitorForEventsMatchingMask` returned.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        // SAFETY: a live web view on the main thread.
        unsafe { self.web.stopLoading() };
        self.web.removeFromSuperview();
    }
}

impl Canvas {
    /// Double-click on an HTML element: its page, live, over it.
    pub(crate) fn open_live(&mut self, id: Id, cx: &mut Context<Self>) -> bool {
        let doc = self.board.read(cx).shared();
        let Some(Kind::Html(k)) = doc.element(id).map(|e| &e.kind) else { return false };
        let (Some(mtm), Some(gpui)) = (objc2::MainThreadMarker::new(), self.host.clone()) else { return false };
        let viewport = Viewport {
            width: k.viewport.w.round().max(1.) as u32,
            height: k.viewport.h.round().max(1.) as u32,
            scale: 1.,
        };
        let web = match html::live_view(mtm, std::path::Path::new(&k.media.path), viewport) {
            Ok(web) => web,
            Err(e) => {
                cx.emit(crate::canvas::CanvasEvent::Notice(e.to_string()));
                return true;
            }
        };
        let page = PageView::new(mtm, web.clone(), f64::from(viewport.width));
        let slot = Rc::new(NativeControlSlot::new(&gpui, Retained::into_super(page)));
        let (tx, rx) = async_channel::bounded::<()>(1);
        let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit passes a live event.
            let key = unsafe { event.as_ref() }.keyCode();
            if key == ESCAPE && tx.try_send(()).is_ok() {
                return std::ptr::null_mut();
            }
            event.as_ptr()
        });
        // SAFETY: a key-down monitor on the main thread; removed when the
        // page closes.
        let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block) };
        cx.spawn(async move |this, cx| {
            if rx.recv().await.is_ok() {
                let _ = this.update(cx, |c, cx| c.close_live(cx));
            }
        })
        .detach();
        self.live = Some(Live { id, web, slot, monitor });
        self.selected = vec![id];
        cx.notify();
        true
    }

    /// Puts the page's picture back, and the keyboard with the board.
    pub(crate) fn close_live(&mut self, cx: &mut Context<Self>) {
        if self.live.take().is_none() {
            return;
        }
        if let Some(host) = &self.host
            && let Some(window) = host.window()
        {
            window.makeFirstResponder(Some(host));
        }
        cx.notify();
    }

    /// Places the page in use over its element, at `at` in the window (none
    /// while the element is off screen), inside the canvas.
    pub(crate) fn place_live(&mut self, at: Option<Bounds<Pixels>>, window: &mut Window) {
        let Some(live) = self.live.as_mut() else { return };
        let Some(b) = at.filter(|b| f32::from(b.size.width) >= 1.) else {
            live.slot.hide();
            return;
        };
        let clip = self.bounds.intersect(&window.content_mask().bounds);
        live.slot.stage_alpha(1.);
        match pm_shell::slot_stage::place(b, paint::mask(clip), window) {
            pm_shell::slot_stage::Place::Window { bounds, clip, fade } => live.slot.stage_with_scroll_fade(bounds, clip, fade),
            pm_shell::slot_stage::Place::Region { id, bounds, clip } => live.slot.stage_in_region(id, bounds, clip),
        }
    }
}
