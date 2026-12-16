//! A tap of Space on the board's selection: Quick Look of its files, as
//! Finder shows them (holding Space is still the hand). The arrow keys move
//! through the files while it is open; Space or Escape closes it. The board
//! takes Quick Look's control through GPUI's view, which comes before its
//! window in the responder chain, and only while its own preview is open,
//! so the app's other previews keep theirs.
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool, NSObject, Sel},
    sel,
};
use objc2_foundation::{NSString, NSURL};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
};

#[link(name = "Quartz", kind = "framework")]
unsafe extern "C" {}

/// What the board's preview shows: the files, in the selection's order.
#[derive(Default)]
pub struct Items {
    opening: Cell<bool>,
    /// The GPUI view of the board that opened it.
    host: Cell<usize>,
    files: RefCell<Vec<(PathBuf, String)>>,
    previews: RefCell<Vec<Retained<Item>>>,
}

pub struct ItemData {
    url: Retained<NSURL>,
    title: Retained<NSString>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMStoryboardQuickLookItem"]
    #[ivars = ItemData]
    struct Item;
    impl Item {
        #[unsafe(method(previewItemURL))]
        fn url(&self) -> *mut NSURL {
            Retained::as_ptr(&self.ivars().url) as *mut NSURL
        }
        #[unsafe(method(previewItemTitle))]
        fn title(&self) -> *mut NSString {
            Retained::as_ptr(&self.ivars().title) as *mut NSString
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMStoryboardQuickLookSource"]
    #[ivars = Items]
    struct Source;
    impl Source {
        #[unsafe(method(numberOfPreviewItemsInPreviewPanel:))]
        fn count(&self, _panel: *mut AnyObject) -> isize {
            self.ivars().previews.borrow().len() as isize
        }
        #[unsafe(method(previewPanel:previewItemAtIndex:))]
        fn item(&self, _panel: *mut AnyObject, index: isize) -> *mut AnyObject {
            self.ivars()
                .previews
                .borrow()
                .get(index.max(0) as usize)
                .map_or(std::ptr::null_mut(), |item| Retained::as_ptr(item) as *mut AnyObject)
        }
        /// Space closes the preview, as in Finder (Escape closes it already).
        #[unsafe(method(previewPanel:handleEvent:))]
        fn handle_event(&self, panel: *mut AnyObject, event: *mut AnyObject) -> Bool {
            if event.is_null() || panel.is_null() {
                return Bool::NO;
            }
            // SAFETY: AppKit passes a live NSEvent.
            let kind: usize = unsafe { msg_send![event, type] };
            // NSEventTypeKeyDown
            if kind != 10 {
                return Bool::NO;
            }
            // SAFETY: a key event's characters.
            let characters: *mut NSString = unsafe { msg_send![event, charactersIgnoringModifiers] };
            // SAFETY: non-null, as checked.
            if !characters.is_null() && unsafe { &*characters }.to_string() == " " {
                // SAFETY: the shared panel.
                let _: () = unsafe { msg_send![panel, orderOut: std::ptr::null::<AnyObject>()] };
                return Bool::YES;
            }
            Bool::NO
        }
    }
);

thread_local! {
    static SOURCE: RefCell<Option<Retained<Source>>> = const { RefCell::new(None) };
}

fn source(mtm: MainThreadMarker) -> Retained<Source> {
    SOURCE.with(|s| {
        s.borrow_mut()
            // SAFETY: a plain NSObject subclass's init.
            .get_or_insert_with(|| unsafe { msg_send![super(Source::alloc(mtm).set_ivars(Items::default())), init] })
            .clone()
    })
}

fn panel() -> *mut AnyObject {
    let Some(class) = AnyClass::get(c"QLPreviewPanel") else {
        return std::ptr::null_mut();
    };
    // SAFETY: Quick Look's shared panel.
    unsafe { msg_send![class, sharedPreviewPanel] }
}

/// Whether Quick Look is showing the board's files.
pub fn showing() -> bool {
    let Some(class) = AnyClass::get(c"QLPreviewPanel") else { return false };
    // SAFETY: a class method that makes nothing.
    let exists: Bool = unsafe { msg_send![class, sharedPreviewPanelExists] };
    if !exists.as_bool() {
        return false;
    }
    let panel = panel();
    // SAFETY: the shared panel.
    let visible: Bool = unsafe { msg_send![panel, isVisible] };
    visible.as_bool() && SOURCE.with(|s| s.borrow().as_ref().is_some_and(|source| ours(panel, source)))
}

fn ours(panel: *mut AnyObject, source: &Retained<Source>) -> bool {
    // SAFETY: the shared panel.
    let data_source: *mut AnyObject = unsafe { msg_send![panel, dataSource] };
    std::ptr::eq(data_source, Retained::as_ptr(source).cast::<AnyObject>())
}

/// A tap of Space: Quick Look of `files` (each path and the name the board
/// shows for it), or closed again if it shows them. Files that are gone are
/// left out; with none left, nothing opens. `host` is the board's GPUI
/// view, through which Quick Look finds the board.
pub fn toggle(files: Vec<(PathBuf, String)>, host: Option<&objc2_app_kit::NSView>) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    if showing() {
        // SAFETY: the shared panel.
        let _: () = unsafe { msg_send![panel(), orderOut: std::ptr::null::<AnyObject>()] };
        return;
    }
    let files: Vec<(PathBuf, String)> = files.into_iter().filter(|(path, _)| path.exists()).collect();
    let (Some(host), false) = (host, files.is_empty()) else { return };
    let panel = panel();
    if panel.is_null() {
        return;
    }
    install();
    let source = source(mtm);
    *source.ivars().previews.borrow_mut() = files
        .iter()
        .map(|(path, name)| {
            let data = ItemData {
                url: NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy())),
                title: NSString::from_str(name),
            };
            // SAFETY: a plain NSObject subclass's init.
            unsafe { msg_send![super(Item::alloc(mtm).set_ivars(data)), init] }
        })
        .collect();
    *source.ivars().files.borrow_mut() = files;
    source.ivars().host.set(host as *const objc2_app_kit::NSView as usize);
    source.ivars().opening.set(true);
    // SAFETY: the shared panel, on the main thread.
    unsafe {
        let _: () = msg_send![panel, updateController];
        let _: () = msg_send![panel, makeKeyAndOrderFront: std::ptr::null::<AnyObject>()];
        let _: () = msg_send![panel, updateController];
        if ours(panel, &source) {
            let _: () = msg_send![panel, reloadData];
            let _: () = msg_send![panel, setCurrentPreviewItemIndex: 0isize];
        }
    }
    source.ivars().opening.set(false);
}

/// Teaches GPUI's view to take Quick Look's control for the board that
/// opened it (once; other previews in the app ask its window).
fn install() {
    extern "C-unwind" fn accepts(view: *mut AnyObject, _: Sel, panel: *mut AnyObject) -> Bool {
        SOURCE.with(|s| {
            Bool::new(s.borrow().as_ref().is_some_and(|source| {
                let items = source.ivars();
                let ours_now = items.opening.get() || ours(panel, source);
                ours_now && items.host.get() == view as usize && !items.previews.borrow().is_empty()
            }))
        })
    }
    extern "C-unwind" fn begin(_: *mut AnyObject, _: Sel, panel: *mut AnyObject) {
        SOURCE.with(|s| {
            if let Some(source) = s.borrow().as_ref() {
                let object = Retained::as_ptr(source) as *mut AnyObject;
                // SAFETY: the panel Quick Look hands its controller.
                unsafe {
                    let _: () = msg_send![panel, setDataSource: object];
                    let _: () = msg_send![panel, setDelegate: object];
                }
            }
        });
    }
    extern "C-unwind" fn end(_: *mut AnyObject, _: Sel, panel: *mut AnyObject) {
        // SAFETY: the panel Quick Look takes back.
        unsafe {
            let _: () = msg_send![panel, setDataSource: std::ptr::null::<AnyObject>()];
            let _: () = msg_send![panel, setDelegate: std::ptr::null::<AnyObject>()];
        }
        SOURCE.with(|s| {
            if let Some(source) = s.borrow().as_ref() {
                source.ivars().previews.borrow_mut().clear();
                source.ivars().files.borrow_mut().clear();
            }
        });
    }
    let Some(class) = AnyClass::get(c"GPUIView") else { return };
    let class = class as *const AnyClass as *mut AnyClass;
    // SAFETY: class_addMethod leaves a method already there in place, so
    // this runs once in effect; the signatures match the selectors.
    unsafe {
        objc2::ffi::class_addMethod(
            class,
            sel!(acceptsPreviewPanelControl:),
            std::mem::transmute::<extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> Bool, objc2::runtime::Imp>(accepts),
            c"B@:@".as_ptr(),
        );
        objc2::ffi::class_addMethod(
            class,
            sel!(beginPreviewPanelControl:),
            std::mem::transmute::<extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject), objc2::runtime::Imp>(begin),
            c"v@:@".as_ptr(),
        );
        objc2::ffi::class_addMethod(
            class,
            sel!(endPreviewPanelControl:),
            std::mem::transmute::<extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject), objc2::runtime::Imp>(end),
            c"v@:@".as_ptr(),
        );
    }
}
