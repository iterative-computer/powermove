// Powermove modified: composition presentation and hit-test hooks; see POWERMOVE.md.
use crate::{
    MacDisplay, TISCopyCurrentKeyboardInputSource, TISGetInputSourceProperty, WindowFrameSource,
    drop_sources::{self, Source as DropSource},
    events::platform_input_from_native,
    kTISPropertyInputSourceIsASCIICapable, kTISPropertyInputSourceType, kTISTypeKeyboardInputMode,
    renderer,
};
#[cfg(any(test, feature = "test-support", feature = "frame-capture"))]
use anyhow::Result;
use block2::RcBlock;
use dispatch2::DispatchQueue;
use gpui::{
    AnyWindowHandle, BackgroundExecutor, Bounds, Capslock, CursorStyle, ExternalDragPayload,
    FileDropEvent, ForegroundExecutor, KeyDownEvent, Keystroke, Modifiers, ModifiersChangedEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformAtlas,
    PlatformDisplay, PlatformInput, PlatformInputHandler, PlatformWindow, Point, PromptButton,
    PromptLevel, RequestFrameOptions, SharedString, Size, SystemWindowTab, WindowAppearance,
    WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowKind, WindowParams, point,
    px, size,
};
#[cfg(any(test, feature = "test-support", feature = "frame-capture"))]
use image::RgbaImage;

use core_foundation::base::{CFRelease, CFTypeRef};
use core_foundation_sys::base::CFEqual;
use core_foundation_sys::number::{CFBooleanGetValue, CFBooleanRef};
use core_graphics::display::CGDirectDisplayID;
use ctor::ctor;
use foreign_types::ForeignTypeRef;
use futures::channel::oneshot;
use gpui_util::ResultExt;
use objc2::{
    MainThreadMarker, Message, class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject as Objc2Object, AnyProtocol, Bool, ClassBuilder, Sel},
    sel,
};
use objc2_app_kit::{
    NSAlert, NSAlertStyle, NSBackingStoreType, NSBeep, NSButton as Objc2NSButton,
    NSCursor, NSCursorFrameResizeDirections, NSCursorFrameResizePosition, NSEventModifierFlags, NSEventType,
    NSPasteboard, NSRequestUserAttentionType, NSScreen, NSView as Objc2NSView,
    NSViewLayerContentsRedrawPolicy, NSVisualEffectMaterial, NSVisualEffectState,
    NSWindow as Objc2NSWindow, NSWindowButton as Objc2NSWindowButton, NSWindowOcclusionState,
    NSWindowOrderingMode, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{
    NSInteger, NSNotFound, NSPoint as Objc2NSPoint, NSRange,
    NSRangePointer, NSRect as Objc2NSRect, NSSize, NSString, NSUInteger,
};
use parking_lot::Mutex;
use raw_window_handle as rwh;
use std::{
    cell::Cell,
    ffi::{CStr, CString, c_void},
    mem,
    ops::Range,
    os::unix::ffi::OsStrExt,
    ptr::{self, NonNull},
    rc::Rc,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const WINDOW_STATE_IVAR: &str = "windowState";

unsafe fn set_window_state_ivar(object: ObjcId, state: *mut c_void) {
    let object = unsafe { &mut *object };
    let name = CString::new(WINDOW_STATE_IVAR).unwrap();
    let ivar = object.class().instance_variable(name.as_c_str()).unwrap();
    *unsafe { ivar.load_mut::<*mut c_void>(object) } = state;
}

unsafe fn window_state_ivar(object: &Objc2Object) -> &objc2::runtime::Ivar {
    let name = CString::new(WINDOW_STATE_IVAR).unwrap();
    object.class().instance_variable(name.as_c_str()).unwrap()
}

type ObjcId = *mut Objc2Object;
const NIL: ObjcId = ptr::null_mut();

fn ns_string(value: &str) -> Retained<NSString> {
    NSString::from_str(value)
}

fn invalid_ns_range() -> NSRange {
    NSRange::new(NSNotFound as usize, 0)
}

trait NSRangeMethods {
    fn to_range_option(self) -> Option<Range<usize>>;
}

impl NSRangeMethods for NSRange {
    fn to_range_option(self) -> Option<Range<usize>> {
        (self.location != NSNotFound as usize).then(|| self.location..self.location + self.length)
    }
}

unsafe fn objc_string(value: ObjcId) -> String {
    if value.is_null() {
        return String::new();
    }
    let ptr: *const std::ffi::c_char = msg_send![value, UTF8String];
    if ptr.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

#[allow(non_snake_case)] // Mirrors Objective-C selectors at this raw runtime boundary.
trait Objc2WindowMessages {
    unsafe fn setStyleMask_(self, value: NSWindowStyleMask);
    unsafe fn setFrame_display_(self, value: Objc2NSRect, display: Bool);
    unsafe fn makeFirstResponder_(self, responder: ObjcId) -> Bool;
    unsafe fn occlusionState(self) -> NSWindowOcclusionState;
    unsafe fn screen(self) -> ObjcId;
    unsafe fn visibleFrame(self) -> Objc2NSRect;
    unsafe fn styleMask(self) -> NSWindowStyleMask;
    unsafe fn contentView(self) -> ObjcId;
    unsafe fn initWithContentRect_styleMask_backing_defer_screen_(
        self,
        frame: Objc2NSRect,
        style: NSWindowStyleMask,
        backing: NSBackingStoreType,
        defer: Bool,
        screen: ObjcId,
    ) -> ObjcId;
    unsafe fn setAutoresizingMask_(self, mask: NSUInteger);
    unsafe fn setWantsLayer(self, value: Bool);
    unsafe fn autorelease(self) -> ObjcId;
    unsafe fn addSubview_(self, view: ObjcId);
    unsafe fn setLevel_(self, level: NSInteger);
    unsafe fn setAcceptsMouseMovedEvents_(self, value: Bool);
    unsafe fn drain(self);
    unsafe fn setDelegate_(self, delegate: ObjcId);
    unsafe fn close(self);
    unsafe fn setContentSize_(self, value: NSSize);
    unsafe fn setContentMinSize_(self, value: NSSize);
    unsafe fn setMovable_(self, value: Bool);
    unsafe fn mouseLocationOutsideOfEventStream(self) -> Objc2NSPoint;
    unsafe fn requestUserAttention_(self, value: NSRequestUserAttentionType) -> NSInteger;
    unsafe fn isKeyWindow(self) -> Bool;
    unsafe fn setOpaque_(self, value: Bool);
    unsafe fn setBackgroundColor_(self, value: ObjcId);
    unsafe fn miniaturize_(self, sender: ObjcId);
    unsafe fn zoom_(self, sender: ObjcId);
    unsafe fn toggleFullScreen_(self, sender: ObjcId);
    unsafe fn eventType(self) -> NSEventType;
    unsafe fn setTitlebarAppearsTransparent_(self, value: Bool);
    unsafe fn isEqualToString(self, value: &str) -> Bool;
    unsafe fn objectAtIndex(self, index: NSUInteger) -> ObjcId;
}

impl Objc2WindowMessages for ObjcId {
    unsafe fn setStyleMask_(self, value: NSWindowStyleMask) {
        let _: () = msg_send![self, setStyleMask: value];
    }
    unsafe fn setFrame_display_(self, value: Objc2NSRect, display: Bool) {
        let _: () = msg_send![self, setFrame: value, display: display];
    }
    unsafe fn makeFirstResponder_(self, responder: ObjcId) -> Bool {
        msg_send![self, makeFirstResponder: responder]
    }
    unsafe fn occlusionState(self) -> NSWindowOcclusionState {
        msg_send![self, occlusionState]
    }
    unsafe fn screen(self) -> ObjcId {
        msg_send![self, screen]
    }
    unsafe fn visibleFrame(self) -> Objc2NSRect {
        msg_send![self, visibleFrame]
    }
    unsafe fn styleMask(self) -> NSWindowStyleMask {
        msg_send![self, styleMask]
    }
    unsafe fn contentView(self) -> ObjcId {
        msg_send![self, contentView]
    }
    unsafe fn initWithContentRect_styleMask_backing_defer_screen_(
        self,
        frame: Objc2NSRect,
        style: NSWindowStyleMask,
        backing: NSBackingStoreType,
        defer: Bool,
        screen: ObjcId,
    ) -> ObjcId {
        msg_send![self, initWithContentRect: frame, styleMask: style, backing: backing, defer: defer, screen: screen]
    }
    unsafe fn setAutoresizingMask_(self, mask: NSUInteger) {
        let _: () = msg_send![self, setAutoresizingMask: mask];
    }
    unsafe fn setWantsLayer(self, value: Bool) {
        let _: () = msg_send![self, setWantsLayer: value];
    }
    unsafe fn autorelease(self) -> ObjcId {
        msg_send![self, autorelease]
    }
    unsafe fn addSubview_(self, view: ObjcId) {
        let _: () = msg_send![self, addSubview: view];
    }
    unsafe fn setLevel_(self, level: NSInteger) {
        let _: () = msg_send![self, setLevel: level];
    }
    unsafe fn setAcceptsMouseMovedEvents_(self, value: Bool) {
        let _: () = msg_send![self, setAcceptsMouseMovedEvents: value];
    }
    unsafe fn drain(self) {
        let _: () = msg_send![self, drain];
    }
    unsafe fn setDelegate_(self, delegate: ObjcId) {
        let _: () = msg_send![self, setDelegate: delegate];
    }
    unsafe fn close(self) {
        let _: () = msg_send![self, close];
    }
    unsafe fn setContentSize_(self, value: NSSize) {
        let _: () = msg_send![self, setContentSize: value];
    }
    unsafe fn setContentMinSize_(self, value: NSSize) {
        let _: () = msg_send![self, setContentMinSize: value];
    }
    unsafe fn setMovable_(self, value: Bool) {
        let _: () = msg_send![self, setMovable: value];
    }
    unsafe fn mouseLocationOutsideOfEventStream(self) -> Objc2NSPoint {
        msg_send![self, mouseLocationOutsideOfEventStream]
    }
    unsafe fn requestUserAttention_(self, value: NSRequestUserAttentionType) -> NSInteger {
        msg_send![self, requestUserAttention: value]
    }
    unsafe fn isKeyWindow(self) -> Bool {
        msg_send![self, isKeyWindow]
    }
    unsafe fn setOpaque_(self, value: Bool) {
        let _: () = msg_send![self, setOpaque: value];
    }
    unsafe fn setBackgroundColor_(self, value: ObjcId) {
        let _: () = msg_send![self, setBackgroundColor: value];
    }
    unsafe fn miniaturize_(self, sender: ObjcId) {
        let _: () = msg_send![self, miniaturize: sender];
    }
    unsafe fn zoom_(self, sender: ObjcId) {
        let _: () = msg_send![self, zoom: sender];
    }
    unsafe fn toggleFullScreen_(self, sender: ObjcId) {
        let _: () = msg_send![self, toggleFullScreen: sender];
    }
    unsafe fn eventType(self) -> NSEventType {
        msg_send![self, type]
    }
    unsafe fn setTitlebarAppearsTransparent_(self, value: Bool) {
        let _: () = msg_send![self, setTitlebarAppearsTransparent: value];
    }
    unsafe fn isEqualToString(self, value: &str) -> Bool {
        let value = ns_string(value);
        msg_send![self, isEqualToString: &*value]
    }
    unsafe fn objectAtIndex(self, index: NSUInteger) -> ObjcId {
        msg_send![self, objectAtIndex: index]
    }
}

static mut WINDOW_CLASS: *const AnyClass = ptr::null();
static mut PANEL_CLASS: *const AnyClass = ptr::null();
static mut VIEW_CLASS: *const AnyClass = ptr::null();
static mut BLURRED_VIEW_CLASS: *const AnyClass = ptr::null();

#[allow(non_upper_case_globals)]
const VIEW_WIDTH_SIZABLE: NSUInteger = 1 << 1;
const VIEW_HEIGHT_SIZABLE: NSUInteger = 1 << 4;
// WindowLevel const value ref: https://docs.rs/core-graphics2/0.4.1/src/core_graphics2/window_level.rs.html
#[allow(non_upper_case_globals)]
const NSNormalWindowLevel: NSInteger = 0;
#[allow(non_upper_case_globals)]
const NSTrackingMouseEnteredAndExited: NSUInteger = 0x01;
#[allow(non_upper_case_globals)]
const NSTrackingMouseMoved: NSUInteger = 0x02;
#[allow(non_upper_case_globals)]
const NSTrackingActiveAlways: NSUInteger = 0x80;
#[allow(non_upper_case_globals)]
const NSTrackingInVisibleRect: NSUInteger = 0x200;
#[allow(non_upper_case_globals)]
const NSWindowAnimationBehaviorUtilityWindow: NSInteger = 4;
#[allow(non_upper_case_globals)]
// https://developer.apple.com/documentation/appkit/nsdragoperation
type NSDragOperation = NSUInteger;
#[allow(non_upper_case_globals)]
const NSDragOperationNone: NSDragOperation = 0;
#[allow(non_upper_case_globals)]
const NSDragOperationCopy: NSDragOperation = 1;
#[allow(non_upper_case_globals)]
const NSDragOperationMove: NSDragOperation = 16;
const NSDRAGGING_CONTEXT_OUTSIDE_APPLICATION: NSInteger = 0;
const NSDRAGGING_CONTEXT_WITHIN_APPLICATION: NSInteger = 1;
#[derive(PartialEq)]
pub enum UserTabbingPreference {
    Never,
    Always,
    InFullScreen,
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    // AppKit constant naming the icon component of an NSDraggingImageComponent.
    #[allow(non_upper_case_globals)]
    static NSDraggingImageComponentIconKey: ObjcId;
}
#[ctor(unsafe)]
unsafe fn build_classes() {
    unsafe {
        WINDOW_CLASS = build_window_class("GPUIWindow", class!(NSWindow), false);
        PANEL_CLASS = build_window_class("GPUIPanel", class!(NSPanel), true);
        // Powermove P-A11Y: keyboard focus lives on GPUIView or a native slot,
        // while AccessKit subclasses its separate parent content view.
        accesskit_macos::add_focus_forwarder_to_window_class("GPUIWindow");
        accesskit_macos::add_focus_forwarder_to_window_class("GPUIPanel");
        VIEW_CLASS = {
            let mut decl =
                ClassBuilder::new(CString::new("GPUIView").unwrap().as_c_str(), class!(NSView))
                    .unwrap();
            decl.add_ivar::<*mut c_void>(CString::new(WINDOW_STATE_IVAR).unwrap().as_c_str());
            decl.add_method(
                sel!(hitTest:),
                composition_hit_test as unsafe extern "C" fn(_, _, _) -> _,
            );
            // Powermove: the drawing view takes file drags itself (with the
            // window's handlers), so a drop under it reaches GPUI's targets
            // whatever else the window holds. Registered on the window alone,
            // drops stopped reaching it once a web view shared the window.
            decl.add_method(
                sel!(draggingEntered:),
                dragging_entered as unsafe extern "C" fn(_, _, _) -> NSDragOperation,
            );
            decl.add_method(
                sel!(draggingUpdated:),
                dragging_updated as unsafe extern "C" fn(_, _, _) -> NSDragOperation,
            );
            decl.add_method(
                sel!(draggingExited:),
                dragging_exited as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(performDragOperation:),
                perform_drag_operation as unsafe extern "C" fn(_, _, _) -> _,
            );
            decl.add_method(
                sel!(concludeDragOperation:),
                conclude_drag_operation as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(accessibilityHitTest:),
                composition_accessibility_hit_test as unsafe extern "C" fn(_, _, _) -> _,
            );
            decl.add_method(
                sel!(metalDisplayLink:needsUpdate:),
                metal_display_link_step as unsafe extern "C" fn(_, _, _, _),
            );
            decl.add_method(
                sel!(pmDisplayLink:),
                ca_display_link_step as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(sel!(dealloc), dealloc_view as unsafe extern "C" fn(_, _));

            decl.add_method(
                sel!(performKeyEquivalent:),
                handle_key_equivalent as unsafe extern "C" fn(_, _, _) -> _,
            );
            decl.add_method(
                sel!(keyDown:),
                handle_key_down as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(sel!(keyUp:), handle_key_up as unsafe extern "C" fn(_, _, _));
            decl.add_method(
                sel!(mouseDown:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(mouseUp:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(rightMouseDown:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(rightMouseUp:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(otherMouseDown:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(otherMouseUp:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(mouseMoved:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(resetCursorRects),
                reset_cursor_rects as unsafe extern "C" fn(_, _),
            );
            decl.add_method(
                sel!(pressureChangeWithEvent:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(mouseExited:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(magnifyWithEvent:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(mouseDragged:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(rightMouseDragged:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(otherMouseDragged:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(scrollWheel:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(swipeWithEvent:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(flagsChanged:),
                handle_view_event as unsafe extern "C" fn(_, _, _),
            );

            decl.add_method(
                sel!(makeBackingLayer),
                make_backing_layer as unsafe extern "C" fn(_, _) -> ObjcId,
            );

            decl.add_protocol(
                AnyProtocol::get(CString::new("CALayerDelegate").unwrap().as_c_str()).unwrap(),
            );
            decl.add_method(
                sel!(viewDidChangeBackingProperties),
                view_did_change_backing_properties as unsafe extern "C" fn(_, _),
            );
            decl.add_method(
                sel!(setFrameSize:),
                set_frame_size as unsafe extern "C" fn(_, _, _),
            );
            decl.add_method(
                sel!(displayLayer:),
                display_layer as unsafe extern "C" fn(_, _, _),
            );

            decl.add_protocol(
                AnyProtocol::get(CString::new("NSTextInputClient").unwrap().as_c_str()).unwrap(),
            );
            decl.add_method(
                sel!(validAttributesForMarkedText),
                valid_attributes_for_marked_text as unsafe extern "C" fn(_, _) -> ObjcId,
            );
            decl.add_method(
                sel!(hasMarkedText),
                has_marked_text as unsafe extern "C" fn(_, _) -> _,
            );
            decl.add_method(
                sel!(markedRange),
                marked_range as unsafe extern "C" fn(_, _) -> NSRange,
            );
            decl.add_method(
                sel!(selectedRange),
                selected_range as unsafe extern "C" fn(_, _) -> NSRange,
            );
            decl.add_method(
                sel!(firstRectForCharacterRange:actualRange:),
                first_rect_for_character_range as unsafe extern "C" fn(_, _, _, _) -> _,
            );
            decl.add_method(
                sel!(insertText:replacementRange:),
                insert_text as unsafe extern "C" fn(_, _, _, _),
            );
            decl.add_method(
                sel!(setMarkedText:selectedRange:replacementRange:),
                set_marked_text as unsafe extern "C" fn(_, _, _, _, _),
            );
            decl.add_method(sel!(unmarkText), unmark_text as unsafe extern "C" fn(_, _));
            decl.add_method(
                sel!(attributedSubstringForProposedRange:actualRange:),
                attributed_substring_for_proposed_range as unsafe extern "C" fn(_, _, _, _) -> _,
            );
            decl.add_method(
                sel!(viewDidChangeEffectiveAppearance),
                view_did_change_effective_appearance as unsafe extern "C" fn(_, _),
            );

            // Suppress beep on keystrokes with modifier keys.
            decl.add_method(
                sel!(doCommandBySelector:),
                do_command_by_selector as unsafe extern "C" fn(_, _, _),
            );

            decl.add_method(
                sel!(acceptsFirstMouse:),
                accepts_first_mouse as unsafe extern "C" fn(_, _, _) -> _,
            );

            decl.add_method(
                sel!(_opaqueRectForWindowMoveWhenInTitlebar),
                opaque_rect_for_window_move_when_in_titlebar
                    as unsafe extern "C" fn(_, _) -> Objc2NSRect,
            );

            decl.add_method(
                sel!(characterIndexForPoint:),
                character_index_for_point as unsafe extern "C" fn(_, _, _) -> _,
            );
            decl.register() as *const AnyClass
        };
        BLURRED_VIEW_CLASS = {
            let mut decl = ClassBuilder::new(
                CString::new("BlurredView").unwrap().as_c_str(),
                class!(NSVisualEffectView),
            )
            .unwrap();
            decl.add_method(
                sel!(initWithFrame:),
                blurred_view_init_with_frame as unsafe extern "C" fn(_, _, _) -> _,
            );
            decl.add_method(
                sel!(updateLayer),
                blurred_view_update_layer as unsafe extern "C" fn(_, _),
            );
            decl.register() as *const AnyClass
        };
    }
}

pub(crate) fn convert_mouse_position(
    position: Objc2NSPoint,
    window_height: Pixels,
) -> Point<Pixels> {
    point(
        px(position.x as f32),
        // macOS screen coordinates are relative to bottom left
        window_height - px(position.y as f32),
    )
}

/// Moves a pointer event's position by `offset` (see `view_offset`).
fn offset_position(event: &mut PlatformInput, offset: Point<Pixels>) {
    if offset == Point::default() {
        return;
    }
    let position = match event {
        PlatformInput::MouseDown(e) => &mut e.position,
        PlatformInput::MouseUp(e) => &mut e.position,
        PlatformInput::MouseMove(e) => &mut e.position,
        PlatformInput::MousePressure(e) => &mut e.position,
        PlatformInput::MouseExited(e) => &mut e.position,
        PlatformInput::ScrollWheel(e) => &mut e.position,
        PlatformInput::Pinch(e) => &mut e.position,
        _ => return,
    };
    *position = *position + offset;
}

/// Stores the cursor style on the active GPUI window and invalidates its cursor rects.
///
/// # Safety
///
/// This function is not thread safe. Callers must ensure this is called on the AppKit main
/// thread because it reads the active AppKit window and updates GPUI window state associated
/// with Objective-C objects.
pub(crate) unsafe fn set_active_window_cursor_style(style: CursorStyle) {
    // SAFETY: The caller guarantees AppKit main-thread access. `is_gpui_window` ensures the
    // window has our WINDOW_STATE_IVAR before reading it.
    unsafe {
        let app: ObjcId = msg_send![class!(NSApplication), sharedApplication];
        let key_window: ObjcId = msg_send![app, keyWindow];
        let main_window: ObjcId = msg_send![app, mainWindow];
        let active_window = if !key_window.is_null() && is_gpui_window(key_window) {
            Some(key_window)
        } else if !main_window.is_null() && is_gpui_window(main_window) {
            Some(main_window)
        } else {
            None
        };

        let Some(active_window) = active_window else {
            return;
        };

        let window_state = get_window_state(&*active_window);
        let mut window_state = window_state.lock();
        if window_state.cursor_style != style {
            window_state.cursor_style = style;
            let _: () = msg_send![
                window_state.native_window,
                invalidateCursorRectsForView: window_state.native_view.as_ptr()
            ];
        }
    }
}

unsafe fn build_window_class(
    name: &'static str,
    superclass: &AnyClass,
    is_panel: bool,
) -> *const AnyClass {
    unsafe {
        let mut decl =
            ClassBuilder::new(CString::new(name).unwrap().as_c_str(), superclass).unwrap();
        decl.add_ivar::<*mut c_void>(CString::new(WINDOW_STATE_IVAR).unwrap().as_c_str());
        decl.add_method(
            sel!(makeFirstResponder:),
            composition_make_first_responder as unsafe extern "C" fn(_, _, _) -> _,
        );
        // Powermove P-SHEET-TOP: a sheet can keep its top edge while its
        // height changes (AppKit centres a sheet again on every new frame).
        decl.add_ivar::<f64>(SHEET_TOP_IVAR);
        decl.add_method(
            sel!(pmPinSheetTop:),
            pin_sheet_top as unsafe extern "C" fn(_, _, _),
        );
        decl.add_method(
            sel!(constrainFrameRect:toScreen:),
            if is_panel {
                constrain_panel_frame as unsafe extern "C" fn(_, _, _, _) -> _
            } else {
                constrain_window_frame as unsafe extern "C" fn(_, _, _, _) -> _
            },
        );
        if is_panel {
            decl.add_method(sel!(dealloc), dealloc_panel as unsafe extern "C" fn(_, _));
        } else {
            decl.add_method(sel!(dealloc), dealloc_window as unsafe extern "C" fn(_, _));
        }

        decl.add_method(
            sel!(canBecomeMainWindow),
            yes as unsafe extern "C" fn(_, _) -> _,
        );
        decl.add_method(
            sel!(canBecomeKeyWindow),
            yes as unsafe extern "C" fn(_, _) -> _,
        );
        decl.add_method(
            sel!(windowDidResize:),
            window_did_resize as unsafe extern "C" fn(_, _, _),
        );
        decl.add_method(
            sel!(windowDidChangeOcclusionState:),
            window_did_change_occlusion_state as unsafe extern "C" fn(_, _, _),
        );
        decl.add_method(
            sel!(windowWillEnterFullScreen:),
            window_will_enter_fullscreen as unsafe extern "C" fn(_, _, _),
        );
        decl.add_method(
            sel!(windowWillExitFullScreen:),
            window_will_exit_fullscreen as unsafe extern "C" fn(_, _, _),
        );
        decl.add_method(
            sel!(windowDidExitFullScreen:),
            window_did_exit_fullscreen as unsafe extern "C" fn(_, _, _),
        );
        decl.add_method(
            sel!(windowDidMove:),
            window_did_move as unsafe extern "C" fn(_, _, _),
        );
        decl.add_method(
            sel!(windowDidChangeScreen:),
            window_did_change_screen as unsafe extern "C" fn(_, _, _),
        );
        decl.add_method(
            sel!(windowDidBecomeKey:),
            window_did_change_key_status as unsafe extern "C" fn(_, _, _),
        );
        decl.add_method(
            sel!(windowDidResignKey:),
            window_did_change_key_status as unsafe extern "C" fn(_, _, _),
        );
        decl.add_method(
            sel!(windowShouldClose:),
            window_should_close as unsafe extern "C" fn(_, _, _) -> _,
        );

        decl.add_method(sel!(close), close_window as unsafe extern "C" fn(_, _));

        decl.add_method(
            sel!(draggingEntered:),
            dragging_entered as unsafe extern "C" fn(_, _, _) -> NSDragOperation,
        );
        decl.add_method(
            sel!(draggingUpdated:),
            dragging_updated as unsafe extern "C" fn(_, _, _) -> NSDragOperation,
        );
        decl.add_method(
            sel!(draggingExited:),
            dragging_exited as unsafe extern "C" fn(_, _, _),
        );
        decl.add_method(
            sel!(performDragOperation:),
            perform_drag_operation as unsafe extern "C" fn(_, _, _) -> _,
        );
        decl.add_method(
            sel!(concludeDragOperation:),
            conclude_drag_operation as unsafe extern "C" fn(_, _, _),
        );

        decl.add_protocol(
            AnyProtocol::get(CString::new("NSDraggingSource").unwrap().as_c_str()).unwrap(),
        );
        decl.add_method(
            sel!(draggingSession:sourceOperationMaskForDraggingContext:),
            dragging_session_source_operation_mask as unsafe extern "C" fn(_, _, _, _) -> _,
        );
        decl.add_method(
            sel!(draggingSession:endedAtPoint:operation:),
            dragging_session_ended as unsafe extern "C" fn(_, _, _, _, _),
        );

        decl.add_method(
            sel!(moveTabToNewWindow:),
            move_tab_to_new_window as unsafe extern "C" fn(_, _, _),
        );

        decl.add_method(
            sel!(mergeAllWindows:),
            merge_all_windows as unsafe extern "C" fn(_, _, _),
        );

        decl.add_method(
            sel!(selectNextTab:),
            select_next_tab as unsafe extern "C" fn(_, _, _),
        );

        decl.add_method(
            sel!(selectPreviousTab:),
            select_previous_tab as unsafe extern "C" fn(_, _, _),
        );

        decl.add_method(
            sel!(toggleTabBar:),
            toggle_tab_bar as unsafe extern "C" fn(_, _, _),
        );

        decl.register() as *const AnyClass
    }
}

struct TrafficLightFrames {
    titlebar: Objc2NSRect,
    close: Objc2NSRect,
    minimize: Objc2NSRect,
    zoom: Objc2NSRect,
}

struct TrafficLightButtons {
    close: Retained<Objc2NSButton>,
    minimize: Retained<Objc2NSButton>,
    zoom: Retained<Objc2NSButton>,
}

// `NSApplicationPresentationOptions` bits (see `NSApplication.PresentationOptions`).
const NS_APPLICATION_PRESENTATION_AUTO_HIDE_DOCK: NSUInteger = 1 << 0;
const NS_APPLICATION_PRESENTATION_AUTO_HIDE_MENU_BAR: NSUInteger = 1 << 2;

// State captured when entering simple (borderless) fullscreen, used to restore
// the window on exit.
struct SimpleFullscreenState {
    frame: Objc2NSRect,
    bounds: Bounds<Pixels>,
    style_mask: NSWindowStyleMask,
}

enum SimpleFullscreenPlan {
    Enter { screen_frame: Objc2NSRect },
    Exit(SimpleFullscreenState),
}

struct SimpleFullscreenAppState {
    window_count: usize,
    saved_presentation_options: NSUInteger,
}

static SIMPLE_FULLSCREEN_APP_STATE: Mutex<Option<SimpleFullscreenAppState>> = Mutex::new(None);

unsafe fn push_simple_fullscreen_presentation_options() {
    let mut app_state = SIMPLE_FULLSCREEN_APP_STATE.lock();
    match app_state.as_mut() {
        Some(app_state) => app_state.window_count += 1,
        None => unsafe {
            let app: ObjcId = msg_send![class!(NSApplication), sharedApplication];
            let saved_presentation_options: NSUInteger = msg_send![app, presentationOptions];
            let _: () = msg_send![
                app,
                setPresentationOptions: NS_APPLICATION_PRESENTATION_AUTO_HIDE_DOCK
                    | NS_APPLICATION_PRESENTATION_AUTO_HIDE_MENU_BAR
            ];
            *app_state = Some(SimpleFullscreenAppState {
                window_count: 1,
                saved_presentation_options,
            });
        },
    }
}

unsafe fn pop_simple_fullscreen_presentation_options() {
    let mut app_state = SIMPLE_FULLSCREEN_APP_STATE.lock();
    if let Some(state) = app_state.as_mut() {
        state.window_count = state.window_count.saturating_sub(1);
        if state.window_count == 0 {
            unsafe {
                let app: ObjcId = msg_send![class!(NSApplication), sharedApplication];
                let _: () = msg_send![
                    app,
                    setPresentationOptions: state.saved_presentation_options
                ];
            }
            *app_state = None;
        }
    }
}

unsafe fn apply_simple_fullscreen_plan(
    native_window: ObjcId,
    native_view: ObjcId,
    plan: SimpleFullscreenPlan,
) {
    unsafe {
        match plan {
            SimpleFullscreenPlan::Exit(saved) => {
                pop_simple_fullscreen_presentation_options();
                native_window.setStyleMask_(saved.style_mask);
                native_window.setFrame_display_(saved.frame, Bool::new(true));
            }
            SimpleFullscreenPlan::Enter { screen_frame } => {
                push_simple_fullscreen_presentation_options();
                native_window.setStyleMask_(NSWindowStyleMask::Borderless);
                native_window.setFrame_display_(screen_frame, Bool::new(true));
            }
        }

        // Changing the style mask makes AppKit resign the window's key status and
        // first responder, so keyboard input stops reaching the editor. Re-make the
        // window key and restore the GPUI view as first responder.
        present(native_window, true);
        native_window.makeFirstResponder_(native_view);
    }
}

struct MacWindowState {
    handle: AnyWindowHandle,
    foreground_executor: ForegroundExecutor,
    background_executor: BackgroundExecutor,
    native_window: ObjcId,
    native_view: NonNull<Objc2Object>,
    blurred_view: Option<ObjcId>,
    background_appearance: WindowBackgroundAppearance,
    cursor_style: CursorStyle,
    cursor_visible: Arc<AtomicBool>,
    frame_source: Option<WindowFrameSource>,
    // P-120: AppKit's compositor-aligned source (macOS 14+).
    ca_display_link: Option<Retained<Objc2Object>>,
    frame_budget_seconds: f64,
    renderer: renderer::Renderer,
    /// Forces an uncached scene after GPU recovery or a transient presentation failure.
    force_render_pending: bool,
    /// The scene GPUI drew was not shown yet: the next update shows it,
    /// without drawing the tree again.
    present_pending: bool,
    frame_requested: bool,
    idle_cleanup: Option<gpui::Task<()>>,
    /// Powermove P-IDLE-WAKE: the link is paused because the window was idle
    /// (PM-407); the first input that wakes it draws at once (PM-310).
    idle: bool,
    /// GPUI painted since hosted views were last placed.
    painted: bool,
    /// Drawables from the layer, taken off the main thread, for frames
    /// that present with the slot transaction.
    #[cfg(not(feature = "wgpu"))]
    direct_source: Option<renderer::DrawableSource>,
    /// The window is in the direct pace (see `composition::Pace`) since a
    /// frame moved a hosted view; when the last one did.
    #[cfg(not(feature = "wgpu"))]
    direct_moved: Option<std::time::Instant>,
    request_frame_callback: Option<Box<dyn FnMut(RequestFrameOptions)>>,
    event_callback: Option<Box<dyn FnMut(PlatformInput) -> gpui::DispatchEventResult>>,
    activate_callback: Option<Box<dyn FnMut(bool)>>,
    resize_callback: Option<Box<dyn FnMut(Size<Pixels>, f32)>>,
    moved_callback: Option<Box<dyn FnMut()>>,
    should_close_callback: Option<Box<dyn FnMut() -> bool>>,
    close_callback: Option<Box<dyn FnOnce()>>,
    appearance_changed_callback: Option<Box<dyn FnMut()>>,
    input_handler: Option<PlatformInputHandler>,
    last_key_equivalent: Option<KeyDownEvent>,
    last_left_mouse_down_event: Option<Retained<Objc2Object>>,
    synthetic_drag_counter: usize,
    traffic_light_position: Option<Point<Pixels>>,
    traffic_light_frames: Option<TrafficLightFrames>,
    transparent_titlebar: bool,
    previous_modifiers_changed_event: Option<PlatformInput>,
    keystroke_for_do_command: Option<Keystroke>,
    do_command_handled: Option<bool>,
    external_files_dragged: bool,
    // Owned and accessed by AppKit's main-thread drag callbacks.
    incoming_drop: Option<DropSource>,
    classified_drop: bool,
    drop_storage: Option<drop_sources::Storage>,
    drop_sequence: u64,
    drop_transfers: std::collections::BTreeMap<u64, oneshot::Sender<()>>,
    // Whether the next left-mouse click is also the focusing click.
    first_mouse: bool,
    // When true, the whole content view is reported as app-owned titlebar content via
    // `_opaqueRectForWindowMoveWhenInTitlebar`, so AppKit does not drag the window from
    // the titlebar or delay titlebar clicks (a delay first observed on macOS 27). Such
    // windows draw their own titlebar and move the window via `start_window_move`.
    app_owns_titlebar_drag: bool,
    fullscreen_restore_bounds: Bounds<Pixels>,
    simple_fullscreen_state: Option<SimpleFullscreenState>,
    move_tab_to_new_window_callback: Option<Box<dyn FnMut()>>,
    merge_all_windows_callback: Option<Box<dyn FnMut()>>,
    select_next_tab_callback: Option<Box<dyn FnMut()>>,
    select_previous_tab_callback: Option<Box<dyn FnMut()>>,
    toggle_tab_bar_callback: Option<Box<dyn FnMut()>>,
    activated_least_once: bool,
    // Powermove P-120: an AppKit-driven synchronous paint is in progress.
    sync_present_requested: bool,
    // Powermove P-120: when the previous GPUI frame was drawn.
    last_draw: Option<std::time::Instant>,
    closed: Arc<AtomicBool>,
    accesskit_adapter: Option<crate::composition_accessibility::Adapter>,
    // AppKit owns presentation for an attached Dialog.
    is_sheet: bool,
}

impl MacWindowState {
    fn next_frame_request(&mut self) -> RequestFrameOptions {
        RequestFrameOptions {
            force_render: mem::take(&mut self.force_render_pending),
            require_presentation: mem::take(&mut self.present_pending),
            ..Default::default()
        }
    }

    fn move_traffic_light(&mut self) {
        if let Some(traffic_light_position) = self.traffic_light_position {
            if self.is_fullscreen() {
                self.restore_traffic_light();
                return;
            }

            if self.traffic_light_frames.is_none() {
                self.traffic_light_frames = self.capture_traffic_light_frames();
            }

            let window_height = Pixels::from(self.native_window().frame().size.height);
            if self.traffic_light_frames.is_some() {
                // AppKit can recreate standard buttons, so fetch the live views for each layout pass.
                let Some(buttons) = self.traffic_light_buttons() else {
                    return;
                };
                let Some(titlebar_container) = Self::titlebar_container(&buttons.close) else {
                    return;
                };

                let close_frame = buttons.close.frame();
                let minimize_frame = buttons.minimize.frame();
                let button_width = Pixels::from(close_frame.size.width);
                let button_height = Pixels::from(close_frame.size.height);
                let button_padding = Pixels::from(
                    minimize_frame.origin.x - close_frame.origin.x - close_frame.size.width,
                );
                let container_height =
                    button_height + traffic_light_position.y + traffic_light_position.y;

                let mut titlebar_frame = titlebar_container.frame();
                titlebar_frame.size.height = container_height.to_f64();
                titlebar_frame.origin.y = (window_height - container_height).to_f64();

                let minimize_x = traffic_light_position.x + button_width + button_padding;
                let zoom_x = minimize_x + button_width + button_padding;

                titlebar_container.setFrame(titlebar_frame);
                buttons.close.setFrameOrigin(Objc2NSPoint::new(
                    traffic_light_position.x.to_f64(),
                    traffic_light_position.y.to_f64(),
                ));
                buttons.minimize.setFrameOrigin(Objc2NSPoint::new(
                    minimize_x.to_f64(),
                    traffic_light_position.y.to_f64(),
                ));
                buttons.zoom.setFrameOrigin(Objc2NSPoint::new(
                    zoom_x.to_f64(),
                    traffic_light_position.y.to_f64(),
                ));

                titlebar_container.updateTrackingAreas();
                buttons.close.updateTrackingAreas();
                buttons.minimize.updateTrackingAreas();
                buttons.zoom.updateTrackingAreas();
            }
        }
    }

    fn capture_traffic_light_frames(&self) -> Option<TrafficLightFrames> {
        let buttons = self.traffic_light_buttons()?;
        let titlebar_container = Self::titlebar_container(&buttons.close)?;

        Some(TrafficLightFrames {
            titlebar: titlebar_container.frame(),
            close: buttons.close.frame(),
            minimize: buttons.minimize.frame(),
            zoom: buttons.zoom.frame(),
        })
    }

    fn native_window(&self) -> &Objc2NSWindow {
        // SAFETY: `MacWindow::new` initializes `self.native_window` with the AppKit
        // window for this state. It is either `NSWindow` or `NSPanel`, so borrowing it
        // as `Objc2NSWindow` is valid here.
        unsafe { &*self.native_window.cast::<Objc2NSWindow>() }
    }

    fn traffic_light_buttons(&self) -> Option<TrafficLightButtons> {
        let window = self.native_window();
        Some(TrafficLightButtons {
            close: window.standardWindowButton(Objc2NSWindowButton::CloseButton)?,
            minimize: window.standardWindowButton(Objc2NSWindowButton::MiniaturizeButton)?,
            zoom: window.standardWindowButton(Objc2NSWindowButton::ZoomButton)?,
        })
    }

    fn titlebar_container(close_button: &Objc2NSButton) -> Option<Retained<Objc2NSView>> {
        // SAFETY: `close_button` comes from AppKit's `standardWindowButton(_:)`.
        // Although `superview` is unsafe, objc2 returns each result as `Retained<NSView>`.
        unsafe {
            let button_container = close_button.superview()?;
            button_container.superview()
        }
    }

    fn restore_traffic_light(&mut self) {
        if let Some(frames) = self.traffic_light_frames.take() {
            let Some(buttons) = self.traffic_light_buttons() else {
                return;
            };
            let Some(titlebar_container) = Self::titlebar_container(&buttons.close) else {
                return;
            };

            buttons.close.setFrame(frames.close);
            buttons.minimize.setFrame(frames.minimize);
            buttons.zoom.setFrame(frames.zoom);
            titlebar_container.setFrame(frames.titlebar);

            titlebar_container.updateTrackingAreas();
            buttons.close.updateTrackingAreas();
            buttons.minimize.updateTrackingAreas();
            buttons.zoom.updateTrackingAreas();
        }
    }

    /// A size/scale/visibility change invalidates the presented surface even
    /// when GPUI was clean or a resize callback is temporarily taken. Force
    /// fresh layout and wake the paused source, rather than stretching the
    /// previous Metal frame under newly positioned AppKit controls.
    fn request_surface_frame(&mut self) {
        self.force_render_pending = true;
        self.start_display_link();
    }

    fn start_display_link(&mut self) {
        self.frame_requested = true;
        self.idle = false;
        self.idle_cleanup.take();
        // Core Animation follows the layer/view's display and refresh timing.
        // Metal updates also provide a drawable and a CPU submission deadline.
        unsafe {
            if !draws_occluded(self.native_window)
                && !self
                    .native_window
                    .occlusionState()
                    .contains(NSWindowOcclusionState::Visible)
            {
                self.stop_display_link();
                return;
            }
        }
        // A capture's window off every display has no screen: it keeps the
        // main display's frames (P-OFFSCREEN-CAPTURE).
        // So does a held one: the first run's editor builds itself behind the
        // setup pages (`hold_windows`).
        let on_screen = display_id_for_screen(unsafe { self.native_window.screen() });
        let held = on_screen.is_none() && is_held(self.native_window);
        let display_id = on_screen.or_else(|| {
            (held || OFFSCREEN_CAPTURE.load(std::sync::atomic::Ordering::Relaxed))
                .then(|| unsafe { CGMainDisplayID() })
        });
        let Some(display_id) = display_id else {
            // AppKit can temporarily report no screen while displays are being reconfigured.
            self.stop_display_link();
            return;
        };
        unsafe {
            let view = self.native_view.as_ref();
            let available: Bool =
                msg_send![view, respondsToSelector: sel!(displayLinkWithTarget:selector:)];
            // The view's own link stands still without a screen.
            if available.as_bool() && !held && std::env::var_os("PM_GPUI_CV_DISPLAY_LINK").is_none() {
                // Shown after a hold: the view's link takes over.
                if let Some(frame_source) = self.frame_source.as_mut() {
                    frame_source.stop();
                }
                if self.ca_display_link.is_none() {
                    let link: Retained<Objc2Object>;
                    // PM-310: the view's own display link paces frames. A
                    // CAMetalDisplayLink schedules every drawable 41.6 ms ahead
                    // on a 120 Hz display (five refreshes, whatever its frame
                    // latency, drawable count or rate range), where a drawable
                    // the view's link asks the layer for reaches the glass in
                    // two or three. PM_GPUI_METAL_DISPLAY_LINK=1 measures the old way.
                    #[cfg(not(feature = "wgpu"))]
                    if std::env::var_os("PM_GPUI_METAL_DISPLAY_LINK").is_some()
                        && self.direct_moved.is_none()
                    {
                        let allocated: *mut Objc2Object =
                            msg_send![class!(CAMetalDisplayLink), alloc];
                        let raw: *mut Objc2Object = msg_send![allocated, initWithMetalLayer: self.renderer.layer_ptr() as ObjcId];
                        link = Retained::from_raw(raw).expect("CAMetalDisplayLink initialization");
                        self.renderer.set_display_link_bound(true);
                        let _: () = msg_send![&*link, setDelegate: view];
                        // P-120: two frames of render-ahead. PM_GPUI_FRAME_LATENCY
                        // (1.0-2.0) measures the input-to-glass cost of it.
                        let latency = std::env::var("PM_GPUI_FRAME_LATENCY")
                            .ok()
                            .and_then(|v| v.parse::<f32>().ok())
                            .filter(|v| (1.0..=2.0).contains(v))
                            .unwrap_or(2.0);
                        let _: () = msg_send![&*link, setPreferredFrameLatency: latency];
                    } else {
                        link = msg_send![view, displayLinkWithTarget: view, selector: sel!(pmDisplayLink:)];
                    }
                    #[cfg(feature = "wgpu")]
                    {
                        link = msg_send![view, displayLinkWithTarget: view, selector: sel!(pmDisplayLink:)];
                    }
                    let run_loop = objc2_foundation::NSRunLoop::mainRunLoop();
                    let _: () = msg_send![&*link, addToRunLoop: &*run_loop, forMode: objc2_foundation::NSRunLoopCommonModes];
                    self.ca_display_link = Some(link);
                }
                let screen = self.native_window.screen();
                let hz: isize = msg_send![screen, maximumFramesPerSecond];
                self.frame_budget_seconds = 0.5 / hz.max(1) as f64;
                let link = self.ca_display_link.as_ref().unwrap();
                let range = objc2_quartz_core::CAFrameRateRange::new(
                    24.0_f32.min(hz as f32),
                    hz as f32,
                    hz as f32,
                );
                let _: () = msg_send![&**link, setPreferredFrameRateRange: range];
                let _: () = msg_send![&**link, setPaused: false];
                return;
            }
        }
        let data = self.native_view.as_ptr() as *mut c_void;
        self.frame_source
            .get_or_insert_with(|| WindowFrameSource::new(data, step))
            .start(display_id)
            .log_err();
    }

    /// A synchronous present calls `nextDrawable`, which Core Animation forbids
    /// while a `CAMetalDisplayLink` owns the layer, even a paused one (it raises
    /// `CAMetalLayerInvalidOperation`). Drop the link; `start_display_link`
    /// makes a new one after the present.
    fn release_display_link_for_sync_present(&mut self) {
        if let Some(link) = self.ca_display_link.take() {
            unsafe {
                let _: () = msg_send![&*link, invalidate];
            }
        }
        #[cfg(not(feature = "wgpu"))]
        self.renderer.set_display_link_bound(false);
        if let Some(frame_source) = self.frame_source.as_mut() {
            frame_source.stop();
        }
    }

    /// From the link pace to the direct one: the `CAMetalDisplayLink` goes,
    /// a plain display link keeps the frame callback, and drawables come
    /// from the layer through `DrawableSource` (asked for here, taken when
    /// they have arrived). Stays until `leave_direct`.
    #[cfg(not(feature = "wgpu"))]
    fn enter_direct(&mut self) {
        self.renderer.set_display_link_drawable(None);
        self.release_display_link_for_sync_present();
        self.renderer.set_presents_with_transaction(true);
        if self.direct_source.is_none()
            && let Some(layer) = self.renderer.layer()
        {
            self.direct_source = Some(renderer::DrawableSource::new(layer.to_owned()));
        }
        if let Some(source) = self.direct_source.as_mut() {
            source.request();
        }
        self.direct_moved = Some(std::time::Instant::now());
        self.start_display_link();
    }

    /// Back to the link pace once nothing has moved for a while. The layer
    /// must not be asked for a drawable while a `CAMetalDisplayLink` owns
    /// it, so this waits until none is on its way.
    #[cfg(not(feature = "wgpu"))]
    fn leave_direct(&mut self) {
        let Some(moved) = self.direct_moved else {
            return;
        };
        if crate::composition::never_waits(self.native_view.as_ptr() as usize) {
            return;
        }
        let idle = self.direct_source.as_mut().is_none_or(|source| source.idle());
        let waiting = self.force_render_pending || self.present_pending;
        if !crate::composition::leaves_direct(moved.elapsed(), waiting, idle) {
            return;
        }
        if let Some(source) = self.direct_source.as_mut() {
            source.release();
        }
        self.direct_moved = None;
        self.release_display_link_for_sync_present();
        self.renderer.set_presents_with_transaction(false);
        self.start_display_link();
    }

    fn stop_display_link(&mut self) {
        if let Some(link) = &self.ca_display_link {
            unsafe {
                let _: () = msg_send![&**link, setPaused: true];
            }
        }
        if let Some(frame_source) = self.frame_source.as_mut() {
            frame_source.stop();
        }
    }

    fn is_maximized(&self) -> bool {
        fn rect_to_size(rect: Objc2NSRect) -> Size<Pixels> {
            let NSSize { width, height } = rect.size;
            size(width.into(), height.into())
        }

        unsafe {
            let bounds = self.bounds();
            let screen_size = rect_to_size(self.native_window.screen().visibleFrame());
            bounds.size == screen_size
        }
    }

    fn is_fullscreen(&self) -> bool {
        unsafe {
            let style_mask = self.native_window.styleMask();
            style_mask.contains(NSWindowStyleMask::FullScreen)
        }
    }

    fn toggle_simple_fullscreen(&mut self) -> Option<SimpleFullscreenPlan> {
        // If the window is in native fullscreen, simple fullscreen would conflict
        // with AppKit's own fullscreen handling, so ignore the request.
        if self.is_fullscreen() {
            return None;
        }

        if let Some(saved) = self.simple_fullscreen_state.take() {
            Some(SimpleFullscreenPlan::Exit(saved))
        } else {
            let screen = unsafe { self.native_window.screen() };
            if screen == NIL {
                return None;
            }
            // `frame` returns an NSRect. Keep that ABI at this boundary explicit: letting
            // the surrounding enum infer it can silently select the wrong Objective-C
            // stret encoding when this code is refactored.
            let screen_frame: Objc2NSRect = unsafe { msg_send![screen, frame] };
            let bounds = self.bounds();

            let frame: Objc2NSRect = unsafe { msg_send![self.native_window, frame] };
            self.simple_fullscreen_state = Some(SimpleFullscreenState {
                frame,
                bounds,
                style_mask: unsafe { self.native_window.styleMask() },
            });

            Some(SimpleFullscreenPlan::Enter { screen_frame })
        }
    }

    fn bounds(&self) -> Bounds<Pixels> {
        let mut window_frame: Objc2NSRect = unsafe { msg_send![self.native_window, frame] };
        let screen: ObjcId = unsafe { msg_send![self.native_window, screen] };
        if screen == NIL {
            return Bounds::new(point(px(0.), px(0.)), gpui::DEFAULT_WINDOW_SIZE);
        }
        let screen_frame: Objc2NSRect = unsafe { msg_send![screen, frame] };

        // Flip the y coordinate to be top-left origin
        window_frame.origin.y =
            screen_frame.size.height - window_frame.origin.y - window_frame.size.height;

        Bounds::new(
            point(
                px((window_frame.origin.x - screen_frame.origin.x) as f32),
                px((window_frame.origin.y + screen_frame.origin.y) as f32),
            ),
            size(
                px(window_frame.size.width as f32),
                px(window_frame.size.height as f32),
            ),
        )
    }

    /// The size of GPUI's own view: the window's content when GPUI's view
    /// fills it, the detail area when a split view hosts it.
    fn content_size(&self) -> Size<Pixels> {
        let frame: Objc2NSRect = unsafe { msg_send![self.native_view.as_ptr(), frame] };
        size(px(frame.size.width as f32), px(frame.size.height as f32))
    }

    /// What turns a position measured from the window's top-left (as the
    /// events convert it, against `content_size`'s height) into one measured
    /// from GPUI's view: zero while the view sits at the window's origin.
    fn view_offset(&self) -> Point<Pixels> {
        let view = self.native_view.as_ptr();
        let bounds: Objc2NSRect = unsafe { msg_send![view, bounds] };
        let r: Objc2NSRect =
            unsafe { msg_send![view, convertRect: bounds, toView: std::ptr::null_mut::<Objc2Object>()] };
        point(px(-r.origin.x as f32), px(r.origin.y as f32))
    }

    /// A point in the window's coordinates as a position in GPUI's view.
    fn view_position(&self, location: Objc2NSPoint) -> Point<Pixels> {
        convert_mouse_position(location, self.content_size().height) + self.view_offset()
    }

    fn scale_factor(&self) -> f32 {
        get_scale_factor(self.native_window)
    }

    fn window_bounds(&self) -> WindowBounds {
        if self.is_fullscreen() {
            WindowBounds::Fullscreen(self.fullscreen_restore_bounds)
        } else if let Some(state) = &self.simple_fullscreen_state {
            WindowBounds::Windowed(state.bounds)
        } else {
            WindowBounds::Windowed(self.bounds())
        }
    }
}

unsafe impl Send for MacWindowState {}

pub(crate) struct MacWindow(Arc<Mutex<MacWindowState>>, MainThreadMarker);

impl MacWindow {
    pub fn open(
        handle: AnyWindowHandle,
        WindowParams {
            bounds,
            titlebar,
            kind,
            is_movable,
            app_owns_titlebar_drag,
            is_resizable,
            is_minimizable,
            focus,
            show,
            display_id,
            window_min_size,
            tabbing_identifier,
            parent: requested_parent,
            ..
        }: WindowParams,
        cursor_visible: Arc<AtomicBool>,
        foreground_executor: ForegroundExecutor,
        background_executor: BackgroundExecutor,
        renderer: renderer::Renderer,
        marker: MainThreadMarker,
        drop_storage: Option<drop_sources::Storage>,
    ) -> Self {
        unsafe {
            let pool: ObjcId = msg_send![class!(NSAutoreleasePool), new];

            let allows_automatic_window_tabbing = tabbing_identifier.is_some();
            if allows_automatic_window_tabbing {
                let () =
                    msg_send![class!(NSWindow), setAllowsAutomaticWindowTabbing: Bool::new(true)];
            } else {
                let () =
                    msg_send![class!(NSWindow), setAllowsAutomaticWindowTabbing: Bool::new(false)];
            }

            let mut style_mask;
            if let Some(titlebar) = titlebar.as_ref() {
                style_mask = NSWindowStyleMask::Closable | NSWindowStyleMask::Titled;

                if is_resizable {
                    style_mask |= NSWindowStyleMask::Resizable;
                }

                if is_minimizable {
                    style_mask |= NSWindowStyleMask::Miniaturizable;
                }

                if titlebar.appears_transparent {
                    style_mask |= NSWindowStyleMask::FullSizeContentView;
                }
            } else {
                style_mask = NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView;
            }

            let native_window: ObjcId = match kind {
                WindowKind::Normal => {
                    msg_send![&*WINDOW_CLASS, alloc]
                }
                // `AnchoredPopup` is rejected in `MacPlatform::open_window`, grouped here only
                // for exhaustiveness.
                WindowKind::PopUp | WindowKind::AnchoredPopup(_) => {
                    style_mask |= NSWindowStyleMask::NonactivatingPanel;
                    msg_send![&*PANEL_CLASS, alloc]
                }
                WindowKind::Floating | WindowKind::Dialog => {
                    msg_send![&*PANEL_CLASS, alloc]
                }
            };

            let display = display_id
                .and_then(MacDisplay::find_by_id)
                .unwrap_or_else(MacDisplay::primary);

            let mut target_screen = NIL;
            let mut screen_frame = None;

            let screens: ObjcId = msg_send![class!(NSScreen), screens];
            let count: NSUInteger = msg_send![screens, count];
            for i in 0..count {
                let screen: ObjcId = msg_send![screens, objectAtIndex: i];
                let Some(display_id) = display_id_for_screen(screen) else {
                    continue;
                };
                let frame: Objc2NSRect = msg_send![screen, frame];
                if display_id == display.0 {
                    screen_frame = Some(frame);
                    target_screen = screen;
                }
            }

            let screen_frame = screen_frame.unwrap_or_else(|| {
                let screen: ObjcId = msg_send![class!(NSScreen), mainScreen];
                target_screen = screen;
                let frame: Objc2NSRect = msg_send![screen, frame];
                frame
            });

            let window_rect = Objc2NSRect::new(
                Objc2NSPoint::new(
                    screen_frame.origin.x + bounds.origin.x.as_f32() as f64,
                    screen_frame.origin.y
                        + (display.bounds().size.height - bounds.origin.y).as_f32() as f64,
                ),
                NSSize::new(
                    bounds.size.width.as_f32() as f64,
                    bounds.size.height.as_f32() as f64,
                ),
            );

            let native_window = native_window.initWithContentRect_styleMask_backing_defer_screen_(
                window_rect,
                style_mask,
                NSBackingStoreType::Buffered,
                Bool::new(false),
                target_screen,
            );
            assert!(!native_window.is_null());
            let dragged_types = drop_sources::registered_types(drop_storage.is_some());
            let () = msg_send![native_window, registerForDraggedTypes: &*dragged_types];
            let () = msg_send![
                native_window,
                setReleasedWhenClosed: Bool::new(false)
            ];

            let content_view = native_window.contentView();
            let native_view: ObjcId = msg_send![&*VIEW_CLASS, alloc];
            let content_bounds: Objc2NSRect = msg_send![content_view, bounds];
            let native_view: ObjcId = msg_send![native_view, initWithFrame: content_bounds];
            assert!(!native_view.is_null());
            let () = msg_send![native_view, registerForDraggedTypes: &*dragged_types];

            let state = Arc::new(Mutex::new(MacWindowState {
                handle,
                foreground_executor,
                background_executor,
                native_window,
                native_view: NonNull::new_unchecked(native_view),
                blurred_view: None,
                background_appearance: WindowBackgroundAppearance::Opaque,
                cursor_style: CursorStyle::Arrow,
                cursor_visible,
                frame_source: None,
                ca_display_link: None,
                frame_budget_seconds: 1. / 240.,
                renderer,
                force_render_pending: false,
                present_pending: false,
                frame_requested: false,
                idle_cleanup: None,
                idle: false,
                painted: false,
                #[cfg(not(feature = "wgpu"))]
                direct_source: None,
                #[cfg(not(feature = "wgpu"))]
                direct_moved: None,
                request_frame_callback: None,
                event_callback: None,
                activate_callback: None,
                resize_callback: None,
                moved_callback: None,
                should_close_callback: None,
                close_callback: None,
                appearance_changed_callback: None,
                input_handler: None,
                last_key_equivalent: None,
                last_left_mouse_down_event: None,
                synthetic_drag_counter: 0,
                traffic_light_position: titlebar
                    .as_ref()
                    .and_then(|titlebar| titlebar.traffic_light_position),
                traffic_light_frames: None,
                transparent_titlebar: titlebar
                    .as_ref()
                    .is_none_or(|titlebar| titlebar.appears_transparent),
                previous_modifiers_changed_event: None,
                keystroke_for_do_command: None,
                do_command_handled: None,
                external_files_dragged: false,
                incoming_drop: None,
                classified_drop: false,
                drop_storage,
                drop_sequence: 0,
                drop_transfers: Default::default(),
                first_mouse: false,
                app_owns_titlebar_drag,
                fullscreen_restore_bounds: Bounds::default(),
                simple_fullscreen_state: None,
                move_tab_to_new_window_callback: None,
                merge_all_windows_callback: None,
                select_next_tab_callback: None,
                select_previous_tab_callback: None,
                toggle_tab_bar_callback: None,
                activated_least_once: false,
                sync_present_requested: false,
                last_draw: None,
                closed: Arc::new(AtomicBool::new(false)),
                accesskit_adapter: None,
                is_sheet: false,
            }));
            let mut window = Self(state, marker);

            set_window_state_ivar(
                native_window,
                Arc::into_raw(window.0.clone()) as *mut c_void,
            );
            native_window.setDelegate_(native_window);
            set_window_state_ivar(native_view, Arc::into_raw(window.0.clone()) as *mut c_void);

            if let Some(title) = titlebar
                .as_ref()
                .and_then(|t| t.title.as_ref().map(AsRef::as_ref))
            {
                window.set_title(title);
            }

            native_window.setMovable_(Bool::new(is_movable));

            if let Some(window_min_size) = window_min_size {
                native_window.setContentMinSize_(NSSize {
                    width: window_min_size.width.to_f64(),
                    height: window_min_size.height.to_f64(),
                });
            }

            if titlebar.is_none_or(|titlebar| titlebar.appears_transparent) {
                native_window.setTitlebarAppearsTransparent_(Bool::new(true));
                let _: () =
                    msg_send![native_window, setTitleVisibility: NSWindowTitleVisibility::Hidden];
            }

            native_view.setAutoresizingMask_(VIEW_WIDTH_SIZABLE | VIEW_HEIGHT_SIZABLE);
            // Create the renderer's CAMetalLayer before adding the view to its window.
            native_view.setWantsLayer(Bool::new(true));
            let _: () = msg_send![
            native_view,
            setLayerContentsRedrawPolicy: NSViewLayerContentsRedrawPolicy::DuringViewResize
            ];

            content_view.addSubview_(native_view.autorelease());
            native_window.makeFirstResponder_(native_view);

            let app: ObjcId = msg_send![class!(NSApplication), sharedApplication];
            let main_window: ObjcId = msg_send![app, mainWindow];
            let mut is_sheet = false;
            // Powermove P-SHEET/P-CHILD: the window that asked, if it named one.
            let requested: ObjcId = match requested_parent {
                Some(rwh::RawWindowHandle::AppKit(handle)) => {
                    let view = handle.ns_view.as_ptr() as ObjcId;
                    msg_send![view, window]
                }
                _ => NIL,
            };

            match kind {
                WindowKind::Normal | WindowKind::Floating => {
                    // Powermove P-CHILD: a floating window is a child window
                    // (below), never at the global floating level.
                    native_window.setLevel_(NSNormalWindowLevel);
                    native_window.setAcceptsMouseMovedEvents_(Bool::new(true));

                    if let Some(tabbing_identifier) = tabbing_identifier {
                        let tabbing_id = ns_string(tabbing_identifier.as_str());
                        let _: () = msg_send![native_window, setTabbingIdentifier: &*tabbing_id];
                    } else {
                        let _: () = msg_send![native_window, setTabbingIdentifier:NIL];
                    }
                }
                // `AnchoredPopup` is rejected in `MacPlatform::open_window`, grouped here only
                // for exhaustiveness.
                WindowKind::PopUp | WindowKind::AnchoredPopup(_) => {
                    // Use a tracking area to allow receiving MouseMoved events even when
                    // the window or application aren't active, which is often the case
                    // e.g. for notification windows.
                    let tracking_area: ObjcId = msg_send![class!(NSTrackingArea), alloc];
                    // `init…` returns the object; declaring `()` aborts debug builds.
                    let tracking_area: ObjcId = msg_send![
                        tracking_area,
                        initWithRect: Objc2NSRect::new(Objc2NSPoint::new(0., 0.), NSSize::new(0., 0.)),
                        options: NSTrackingMouseEnteredAndExited | NSTrackingMouseMoved | NSTrackingActiveAlways | NSTrackingInVisibleRect,
                        owner: native_view,
                        userInfo: NIL
                    ];
                    let _: () =
                        msg_send![native_view, addTrackingArea: tracking_area.autorelease()];

                    let _: () = msg_send![
                        native_window,
                        setAnimationBehavior: NSWindowAnimationBehaviorUtilityWindow
                    ];
                }
                WindowKind::Dialog => {
                    // Powermove P-SHEET: the window that asked, else the main one.
                    let main_window = if requested.is_null() {
                        main_window
                    } else {
                        requested
                    };
                    if !main_window.is_null() {
                        let parent = {
                            let active_sheet: ObjcId = msg_send![main_window, attachedSheet];
                            if active_sheet.is_null() {
                                main_window
                            } else {
                                active_sheet
                            }
                        };
                        // A development lane holds it while the app is
                        // inactive (child_window::sheet); otherwise it begins now.
                        let on = Retained::retain(parent as *mut objc2_app_kit::NSWindow)
                            .expect("the sheet's parent");
                        let sheet = Retained::retain(native_window as *mut objc2_app_kit::NSWindow)
                            .expect("the sheet window");
                        let (asked_on, asked) = (on.clone(), sheet.clone());
                        crate::child_window::sheet(
                            &asked_on,
                            &asked,
                            move || on.beginSheet_completionHandler(&sheet, None),
                            || {},
                        );
                        is_sheet = true;
                    }
                }
            }
            // Powermove P-CHILD: pop-ups and floating windows belong to their
            // app: normal level, over the window that asked (else the main
            // one) as its child, hidden while the app isn't active.
            if matches!(
                kind,
                WindowKind::Floating | WindowKind::PopUp | WindowKind::AnchoredPopup(_)
            ) {
                let window = &*(native_window as *const objc2_app_kit::NSWindow);
                let parent = if requested.is_null() {
                    main_window
                } else {
                    requested
                };
                if !parent.is_null() && parent != native_window {
                    crate::child_window::attach(
                        window,
                        &*(parent as *const objc2_app_kit::NSWindow),
                    );
                } else {
                    crate::child_window::apply(window);
                }
            }

            if allows_automatic_window_tabbing
                && !main_window.is_null()
                && main_window != native_window
            {
                let main_window_is_fullscreen = main_window
                    .styleMask()
                    .contains(NSWindowStyleMask::FullScreen);
                let user_tabbing_preference = Self::get_user_tabbing_preference()
                    .unwrap_or(UserTabbingPreference::InFullScreen);
                let should_add_as_tab = user_tabbing_preference == UserTabbingPreference::Always
                    || user_tabbing_preference == UserTabbingPreference::InFullScreen
                        && main_window_is_fullscreen;

                if should_add_as_tab {
                    let main_window_can_tab: Bool =
                        msg_send![main_window, respondsToSelector: sel!(addTabbedWindow:ordered:)];
                    let main_window_visible: Bool = msg_send![main_window, isVisible];

                    if main_window_can_tab == Bool::new(true)
                        && main_window_visible == Bool::new(true)
                    {
                        let _: () = msg_send![main_window, addTabbedWindow: native_window, ordered: NSWindowOrderingMode::Above];

                        // Ensure the window is visible immediately after adding the tab, since the tab bar is updated with a new entry at this point.
                        // Note: Calling orderFront here can break fullscreen mode (makes fullscreen windows exit fullscreen), so only do this if the main window is not fullscreen.
                        if !main_window_is_fullscreen {
                            present(native_window, false);
                        }
                    }
                }
            }

            // AppKit presents and positions attached sheets, including sheets
            // waiting for activation. Ordering or moving them independently
            // interferes with the sheet transition and its input routing.
            if !is_sheet {
                // Held (Powermove's first run over the app): the window waits
                // off every display, drawing, until `release_held_windows`.
                let holding = HOLD_WINDOWS.load(std::sync::atomic::Ordering::Acquire);
                let held = matches!(kind, WindowKind::Normal) && holding;
                if held {
                    HELD.lock().unwrap_or_else(|p| p.into_inner()).push((
                        native_window as usize,
                        window_rect.origin.x,
                        window_rect.origin.y,
                    ));
                } else if holding {
                    // A held window's pop-up (its Agent): with it, off every
                    // display, and never the key window until the hold ends.
                    QUIET.lock().unwrap_or_else(|p| p.into_inner()).push(native_window as usize);
                }
                if show {
                    present(native_window, focus);
                }
                // The initializer can offset standalone windows when the main
                // and primary screens differ.
                let origin = if held {
                    Objc2NSPoint::new(-40_000., 40_000.)
                } else {
                    window_rect.origin
                };
                let _: () = msg_send![native_window, setFrameTopLeftPoint: origin];
            }
            {
                let mut window_state = window.0.lock();
                window_state.move_traffic_light();
                window_state.is_sheet = is_sheet;
            }

            pool.drain();

            window
        }
    }

    pub fn active_window() -> Option<AnyWindowHandle> {
        unsafe {
            let app: ObjcId = msg_send![class!(NSApplication), sharedApplication];
            let main_window: ObjcId = msg_send![app, mainWindow];
            if main_window.is_null() {
                return None;
            }

            let is_gpui_window: Bool = msg_send![main_window, isKindOfClass: &*WINDOW_CLASS];
            if is_gpui_window.as_bool() {
                let handle = get_window_state(&*main_window).lock().handle;
                Some(handle)
            } else {
                None
            }
        }
    }

    pub fn ordered_windows() -> Vec<AnyWindowHandle> {
        unsafe {
            let app: ObjcId = msg_send![class!(NSApplication), sharedApplication];
            let windows: ObjcId = msg_send![app, orderedWindows];
            let count: NSUInteger = msg_send![windows, count];

            let mut window_handles = Vec::new();
            for i in 0..count {
                let window: ObjcId = msg_send![windows, objectAtIndex:i];
                let is_gpui_window: Bool = msg_send![window, isKindOfClass: &*WINDOW_CLASS];
                if is_gpui_window.as_bool() {
                    let handle = get_window_state(&*window).lock().handle;
                    window_handles.push(handle);
                }
            }

            window_handles
        }
    }

    pub fn get_user_tabbing_preference() -> Option<UserTabbingPreference> {
        unsafe {
            let defaults: ObjcId = msg_send![class!(NSUserDefaults), standardUserDefaults];
            let domain = ns_string("NSGlobalDomain");
            let key = ns_string("AppleWindowTabbingMode");

            let dict: ObjcId = msg_send![defaults, persistentDomainForName: &*domain];
            let value: ObjcId = if !dict.is_null() {
                msg_send![dict, objectForKey: &*key]
            } else {
                NIL
            };

            let value_str = objc_string(value);

            match value_str.as_ref() {
                "manual" => Some(UserTabbingPreference::Never),
                "always" => Some(UserTabbingPreference::Always),
                _ => Some(UserTabbingPreference::InFullScreen),
            }
        }
    }
}

/// Powermove P-CHILD: every way GPUI shows a window (open, activate,
/// set_visible) goes through `child_window::present`: nothing an inactive app
/// shows lands above other apps.
unsafe fn present(native_window: ObjcId, key: bool) {
    crate::launch::mark("order");
    if is_held(native_window) {
        // Behind everything, never the key window, while it is held.
        let _: () = unsafe { msg_send![native_window, orderBack: std::ptr::null_mut::<Objc2Object>()] };
        return;
    }
    crate::child_window::present(
        unsafe { &*(native_window as *const objc2_app_kit::NSWindow) },
        key,
    );
}

impl Drop for MacWindow {
    fn drop(&mut self) {
        let mut this = self.0.lock();
        this.incoming_drop.take();
        this.drop_transfers.clear();
        // The accessibility adapter retains the window's content view (and
        // its action handler the GPUI view), while the view holds this
        // state: a cycle that kept every closed window's view, layer and
        // drawables alive. Released after the lock, as AX callbacks never
        // take it.
        let accessibility = this.accesskit_adapter.take();
        this.renderer.destroy();
        let window = this.native_window;
        let is_sheet = this.is_sheet;
        // A child window queued to show on activation never shows once closed.
        unsafe { crate::child_window::forget(&*(window as *const objc2_app_kit::NSWindow)) };
        // Nor does a sheet that waited for it, and sheets waiting to go on
        // it are cancelled.
        unsafe {
            let window = &*(window as *const objc2_app_kit::NSWindow);
            crate::child_window::forget_sheet(window);
            crate::child_window::forget_sheets_on(window);
        }
        this.frame_source.take();
        if let Some(link) = this.ca_display_link.take() {
            unsafe {
                let _: () = msg_send![&*link, invalidate];
            }
        }
        crate::composition::forget_paints(this.native_view.as_ptr() as usize);
        crate::slot_region::forget(this.native_view.as_ptr() as usize);
        unsafe {
            this.native_window.setDelegate_(NIL);
        }
        this.input_handler.take();
        this.foreground_executor
            .spawn(async move {
                unsafe {
                    if is_sheet {
                        let parent: ObjcId = msg_send![window, sheetParent];
                        if !parent.is_null() {
                            let _: () = msg_send![parent, endSheet: window];
                        }
                    }
                    window.close();
                    window.autorelease();
                }
            })
            .detach();
        drop(this);
        drop(accessibility);
    }
}

/// Calls `f` if the window is not closed.
///
/// This should be used when spawning foreground tasks interacting with the
/// window, as some messages will end hard faulting if dispatched to no longer
/// valid window handles.
fn if_window_not_closed(closed: Arc<AtomicBool>, f: impl FnOnce()) {
    if !closed.load(Ordering::Acquire) {
        f();
    }
}

impl PlatformWindow for MacWindow {
    fn bounds(&self) -> Bounds<Pixels> {
        self.0.as_ref().lock().bounds()
    }

    fn window_bounds(&self) -> WindowBounds {
        self.0.as_ref().lock().window_bounds()
    }

    fn is_maximized(&self) -> bool {
        self.0.as_ref().lock().is_maximized()
    }

    fn content_size(&self) -> Size<Pixels> {
        self.0.as_ref().lock().content_size()
    }

    fn resize(&mut self, size: Size<Pixels>) {
        let this = self.0.lock();
        let window = this.native_window;
        let closed = this.closed.clone();
        this.foreground_executor
            .spawn(async move {
                if_window_not_closed(closed, || unsafe {
                    window.setContentSize_(NSSize {
                        width: size.width.as_f32() as f64,
                        height: size.height.as_f32() as f64,
                    });
                })
            })
            .detach();
    }

    fn merge_all_windows(&self) {
        let native_window = self.0.lock().native_window;
        extern "C" fn merge_windows_async(context: *mut std::ffi::c_void) {
            unsafe {
                let native_window = context as ObjcId;
                let _: () = msg_send![native_window, mergeAllWindows:NIL];
            }
        }

        unsafe {
            DispatchQueue::main()
                .exec_async_f(native_window as *mut std::ffi::c_void, merge_windows_async);
        }
    }

    fn move_tab_to_new_window(&self) {
        let native_window = self.0.lock().native_window;
        extern "C" fn move_tab_async(context: *mut std::ffi::c_void) {
            unsafe {
                let native_window = context as ObjcId;
                let _: () = msg_send![native_window, moveTabToNewWindow:NIL];
                present(native_window, true);
            }
        }

        unsafe {
            DispatchQueue::main()
                .exec_async_f(native_window as *mut std::ffi::c_void, move_tab_async);
        }
    }

    fn toggle_window_tab_overview(&self) {
        let native_window = self.0.lock().native_window;
        unsafe {
            let _: () = msg_send![native_window, toggleTabOverview:NIL];
        }
    }

    fn set_tabbing_identifier(&self, tabbing_identifier: Option<String>) {
        let native_window = self.0.lock().native_window;
        unsafe {
            let allows_automatic_window_tabbing = tabbing_identifier.is_some();
            if allows_automatic_window_tabbing {
                let () =
                    msg_send![class!(NSWindow), setAllowsAutomaticWindowTabbing: Bool::new(true)];
            } else {
                let () =
                    msg_send![class!(NSWindow), setAllowsAutomaticWindowTabbing: Bool::new(false)];
            }

            if let Some(tabbing_identifier) = tabbing_identifier {
                let tabbing_id = ns_string(tabbing_identifier.as_str());
                let _: () = msg_send![native_window, setTabbingIdentifier: &*tabbing_id];
            } else {
                let _: () = msg_send![native_window, setTabbingIdentifier:NIL];
            }
        }
    }

    fn set_traffic_light_position(&self, position: Point<Pixels>) {
        let mut state = self.0.lock();
        state.traffic_light_position = Some(position);
        state.move_traffic_light();
    }

    fn scale_factor(&self) -> f32 {
        self.0.as_ref().lock().scale_factor()
    }

    fn appearance(&self) -> WindowAppearance {
        unsafe {
            let appearance: ObjcId = msg_send![self.0.lock().native_window, effectiveAppearance];
            crate::window_appearance::window_appearance_from_native(appearance.cast())
        }
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        unsafe {
            let screen = self.0.lock().native_window.screen();
            if screen.is_null() {
                return None;
            }
            Some(Rc::new(MacDisplay(display_id_for_screen(screen)?)))
        }
    }

    fn mouse_position(&self) -> Point<Pixels> {
        let position = unsafe {
            self.0
                .lock()
                .native_window
                .mouseLocationOutsideOfEventStream()
        };
        self.0.lock().view_position(position)
    }

    fn modifiers(&self) -> Modifiers {
        current_modifiers()
    }

    fn capslock(&self) -> Capslock {
        unsafe {
            let modifiers: NSEventModifierFlags = msg_send![class!(NSEvent), modifierFlags];

            Capslock {
                on: modifiers.contains(NSEventModifierFlags::CapsLock),
            }
        }
    }

    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        self.0.as_ref().lock().input_handler = Some(input_handler);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.0.as_ref().lock().input_handler.take()
    }

    fn prompt(
        &self,
        level: PromptLevel,
        msg: &str,
        detail: Option<&str>,
        answers: &[PromptButton],
    ) -> Option<oneshot::Receiver<usize>> {
        use objc2_foundation::{NSInteger, NSString};

        // NSAlert's first button keeps Return and Cancel keeps Escape, but the keyboard
        // focus (and therefore Space) defaults to Cancel, leaving the middle button of
        // prompts like "Save / Don't Save / Cancel" unreachable from the keyboard. Move
        // the initial focus onto the last non-cancel, non-default button instead.
        let initial_focus_ix = answers
            .iter()
            .enumerate()
            .rev()
            .find(|(_, label)| !label.is_cancel())
            .map(|(ix, _)| ix)
            .filter(|&ix| ix > 0);

        let alert = NSAlert::new(self.1);
        alert.setAlertStyle(match level {
            PromptLevel::Critical => NSAlertStyle::Critical,
            PromptLevel::Warning => NSAlertStyle::Warning,
            PromptLevel::Info => NSAlertStyle::Informational,
        });
        let message = NSString::from_str(msg);
        alert.setMessageText(message.as_ref());

        if let Some(detail) = detail {
            let detail_text = NSString::from_str(detail);
            alert.setInformativeText(detail_text.as_ref());
        }

        let mut initial_focus_button: Option<Retained<Objc2NSButton>> = None;
        for (ix, answer) in answers.iter().enumerate() {
            let title = NSString::from_str(answer.label());
            let button = alert.addButtonWithTitle(&title);
            button.setTag(ix as NSInteger);

            if answer.is_cancel() {
                if let Some(key) = core::char::from_u32(crate::events::ESCAPE_KEY) {
                    let key = NSString::from_str(&key.to_string());
                    button.setKeyEquivalent(&key);
                }
            } else if Some(ix) == initial_focus_ix {
                initial_focus_button = Some(button);
            }
        }

        if let Some(button) = initial_focus_button {
            alert.window().setInitialFirstResponder(Some(&button));
        }

        let (done_tx, done_rx) = oneshot::channel();
        let done_tx = Cell::new(Some(done_tx));

        let block = RcBlock::new(move |answer: NSInteger| {
            if let Some(done_tx) = done_tx.take() {
                let _ = done_tx.send(answer.try_into().unwrap());
            }
        });

        let lock = self.0.lock();
        let native_window = lock.native_window;
        let closed = lock.closed.clone();
        let executor = lock.foreground_executor.clone();
        executor
            .spawn(async move {
                if !closed.load(Ordering::Acquire) {
                    // SAFETY: `native_window` is an Objective-C `NSWindow` pointer
                    // owned by the platform window; bridge it into objc2.
                    let sheet_window: &Objc2NSWindow =
                        unsafe { &*(native_window as *const Objc2NSWindow) };

                    let on = sheet_window.retain();
                    let shown = alert.clone();
                    // A dropped prompt drops `block` and its sender: cancelled.
                    crate::child_window::sheet(
                        sheet_window,
                        &alert.window(),
                        move || shown.beginSheetModalForWindow_completionHandler(&on, Some(&block)),
                        || {},
                    );
                }
            })
            .detach();

        Some(done_rx)
    }

    fn activate(&self, token: Option<&str>) -> bool {
        if token.is_some() {
            return false;
        }
        let lock = self.0.lock();
        if lock.is_sheet {
            // AppKit directs focus to the sheet when its parent is activated.
            return true;
        }
        let window = lock.native_window;
        let closed = lock.closed.clone();
        let executor = lock.foreground_executor.clone();
        executor
            .spawn(async move {
                if !closed.load(Ordering::Acquire) {
                    unsafe { present(window, true) };
                }
            })
            .detach();
        true
    }

    fn request_attention(&self) {
        if self.is_active() {
            return;
        }

        let executor = self.0.lock().foreground_executor.clone();
        executor
            .spawn(async move {
                unsafe {
                    let app: ObjcId = msg_send![class!(NSApplication), sharedApplication];
                    app.requestUserAttention_(NSRequestUserAttentionType::InformationalRequest);
                }
            })
            .detach();
    }

    fn is_active(&self) -> bool {
        unsafe { self.0.lock().native_window.isKeyWindow() == Bool::new(true) }
    }

    // is_hovered is unused on macOS. See Window::is_window_hovered.
    fn is_hovered(&self) -> bool {
        false
    }

    fn set_title(&mut self, title: &str) {
        unsafe {
            let app: ObjcId = msg_send![class!(NSApplication), sharedApplication];
            let window = self.0.lock().native_window;
            let title = ns_string(title);
            let _: () = msg_send![app, changeWindowsItem: window, title: &*title, filename: false];
            let _: () = msg_send![window, setTitle: &*title];
            self.0.lock().move_traffic_light();
        }
    }

    fn get_title(&self) -> String {
        unsafe {
            let title: ObjcId = msg_send![self.0.lock().native_window, title];
            if title.is_null() {
                "".to_string()
            } else {
                objc_string(title)
            }
        }
    }

    fn set_app_id(&mut self, _app_id: &str) {}

    fn set_background_appearance(&self, background_appearance: WindowBackgroundAppearance) {
        let mut this = self.0.as_ref().lock();
        this.background_appearance = background_appearance;

        let opaque = background_appearance.is_opaque();
        this.renderer.update_transparency(!opaque);

        unsafe {
            this.native_window.setOpaque_(Bool::new(opaque));
            let background_color = if opaque {
                msg_send![AnyClass::get(c"NSColor").unwrap(), colorWithSRGBRed: 0f64, green: 0f64, blue: 0f64, alpha: 1f64]
            } else {
                // Not using `+[NSColor clearColor]` to avoid broken shadow.
                msg_send![AnyClass::get(c"NSColor").unwrap(), colorWithSRGBRed: 0f64, green: 0f64, blue: 0f64, alpha: 0.0001]
            };
            this.native_window.setBackgroundColor_(background_color);

            if background_appearance != WindowBackgroundAppearance::Blurred {
                if let Some(blur_view) = this.blurred_view {
                    let _: () = msg_send![blur_view, removeFromSuperview];
                    this.blurred_view = None;
                }
            } else if this.blurred_view.is_none() {
                let content_view = this.native_window.contentView();
                let frame: Objc2NSRect = msg_send![content_view, bounds];
                let mut blur_view: ObjcId = msg_send![&*BLURRED_VIEW_CLASS, alloc];
                blur_view = msg_send![blur_view, initWithFrame: frame];
                blur_view.setAutoresizingMask_(VIEW_WIDTH_SIZABLE | VIEW_HEIGHT_SIZABLE);

                let _: () = msg_send![
                    content_view,
                    addSubview: blur_view,
                    positioned: NSWindowOrderingMode::Below,
                    relativeTo: NIL
                ];
                this.blurred_view = Some(blur_view.autorelease());
            }
        }
    }

    fn background_appearance(&self) -> WindowBackgroundAppearance {
        self.0.as_ref().lock().background_appearance
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        // CoreGraphics rasterization and the retired Metal renderer are grayscale-only on macOS.
        false
    }

    fn set_edited(&mut self, edited: bool) {
        unsafe {
            let window = self.0.lock().native_window;
            msg_send![window, setDocumentEdited: Bool::new(edited)]
        }

        // Changing the document edited state resets the traffic light position,
        // so we have to move it again.
        self.0.lock().move_traffic_light();
    }

    fn set_document_path(&self, path: Option<&std::path::Path>) {
        unsafe {
            let window = self.0.lock().native_window;
            let filename = path.map_or(ns_string(""), |p| ns_string(&p.to_string_lossy()));
            let _: () = msg_send![window, setRepresentedFilename: &*filename];
        }

        // Changing the document path state resets the traffic light position,
        // so we have to move it again.
        self.0.lock().move_traffic_light();
    }

    fn show_character_palette(&self) {
        let this = self.0.lock();
        let window = this.native_window;
        this.foreground_executor
            .spawn(async move {
                unsafe {
                    let app: ObjcId = msg_send![class!(NSApplication), sharedApplication];
                    let _: () = msg_send![app, orderFrontCharacterPalette: window];
                }
            })
            .detach();
    }

    fn set_visible(&self, visible: bool) {
        let lock = self.0.lock();
        let window = lock.native_window;
        let closed = lock.closed.clone();
        let executor = lock.foreground_executor.clone();
        executor
            .spawn(async move {
                if !closed.load(Ordering::Acquire) {
                    unsafe {
                        if visible {
                            present(window, false);
                        } else {
                            crate::child_window::forget(
                                &*(window as *const objc2_app_kit::NSWindow),
                            );
                            let _: () = msg_send![window, orderOut: NIL];
                        }
                    }
                }
            })
            .detach();
    }

    fn minimize(&self) {
        let window = self.0.lock().native_window;
        unsafe {
            window.miniaturize_(NIL);
        }
    }

    fn zoom(&self) {
        let this = self.0.lock();
        let window = this.native_window;
        let closed = this.closed.clone();
        this.foreground_executor
            .spawn(async move {
                if_window_not_closed(closed, || unsafe {
                    window.zoom_(NIL);
                })
            })
            .detach();
    }

    fn toggle_fullscreen(&self) {
        let this = self.0.lock();
        let window = this.native_window;
        let closed = this.closed.clone();
        this.foreground_executor
            .spawn(async move {
                if_window_not_closed(closed, || unsafe {
                    window.toggleFullScreen_(NIL);
                })
            })
            .detach();
    }

    fn toggle_simple_fullscreen(&self) {
        let state = self.0.clone();
        let (foreground_executor, closed) = {
            let this = self.0.lock();
            (this.foreground_executor.clone(), this.closed.clone())
        };
        foreground_executor
            .spawn(async move {
                if_window_not_closed(closed, move || {
                    let (native_window, native_view, plan) = {
                        let mut lock = state.lock();
                        (
                            lock.native_window,
                            lock.native_view.as_ptr() as ObjcId,
                            lock.toggle_simple_fullscreen(),
                        )
                    };
                    if let Some(plan) = plan {
                        unsafe { apply_simple_fullscreen_plan(native_window, native_view, plan) };
                    }
                })
            })
            .detach();
    }

    fn is_simple_fullscreen(&self) -> bool {
        self.0.lock().simple_fullscreen_state.is_some()
    }

    fn is_fullscreen(&self) -> bool {
        let this = self.0.lock();
        let window = this.native_window;

        unsafe { window.styleMask().contains(NSWindowStyleMask::FullScreen) }
    }

    fn frame_waker(&self) -> Option<Rc<dyn Fn()>> {
        let state = Arc::downgrade(&self.0);
        Some(Rc::new(move || {
            if let Some(state) = state.upgrade() {
                state.lock().start_display_link();
            }
        }))
    }

    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        self.0.as_ref().lock().request_frame_callback = Some(callback);
    }

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> gpui::DispatchEventResult>) {
        self.0.as_ref().lock().event_callback = Some(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.0.as_ref().lock().activate_callback = Some(callback);
    }

    fn on_hover_status_change(&self, _: Box<dyn FnMut(bool)>) {}

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.0.as_ref().lock().resize_callback = Some(callback);
    }

    fn on_moved(&self, callback: Box<dyn FnMut()>) {
        self.0.as_ref().lock().moved_callback = Some(callback);
    }

    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>) {
        self.0.as_ref().lock().should_close_callback = Some(callback);
    }

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.0.as_ref().lock().close_callback = Some(callback);
    }

    fn on_hit_test_window_control(&self, _callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
    }

    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        self.0.lock().appearance_changed_callback = Some(callback);
    }

    fn tabbed_windows(&self) -> Option<Vec<SystemWindowTab>> {
        unsafe {
            let windows: ObjcId = msg_send![self.0.lock().native_window, tabbedWindows];
            if windows.is_null() {
                return None;
            }

            let count: NSUInteger = msg_send![windows, count];
            let mut result = Vec::new();
            for i in 0..count {
                let window: ObjcId = msg_send![windows, objectAtIndex:i];
                let is_gpui_window: Bool = msg_send![window, isKindOfClass: &*WINDOW_CLASS];
                if is_gpui_window.as_bool() {
                    let handle = get_window_state(&*window).lock().handle;
                    let title: ObjcId = msg_send![window, title];
                    let title = SharedString::from(objc_string(title));

                    result.push(SystemWindowTab::new(title, handle));
                }
            }

            Some(result)
        }
    }

    fn tab_bar_visible(&self) -> bool {
        unsafe {
            let tab_group: ObjcId = msg_send![self.0.lock().native_window, tabGroup];
            if tab_group.is_null() {
                false
            } else {
                let tab_bar_visible: Bool = msg_send![tab_group, isTabBarVisible];
                tab_bar_visible == Bool::new(true)
            }
        }
    }

    fn on_move_tab_to_new_window(&self, callback: Box<dyn FnMut()>) {
        self.0.as_ref().lock().move_tab_to_new_window_callback = Some(callback);
    }

    fn on_merge_all_windows(&self, callback: Box<dyn FnMut()>) {
        self.0.as_ref().lock().merge_all_windows_callback = Some(callback);
    }

    fn on_select_next_tab(&self, callback: Box<dyn FnMut()>) {
        self.0.as_ref().lock().select_next_tab_callback = Some(callback);
    }

    fn on_select_previous_tab(&self, callback: Box<dyn FnMut()>) {
        self.0.as_ref().lock().select_previous_tab_callback = Some(callback);
    }

    fn on_toggle_tab_bar(&self, callback: Box<dyn FnMut()>) {
        self.0.as_ref().lock().toggle_tab_bar_callback = Some(callback);
    }

    fn set_slot_regions(&self, regions: &[gpui::SlotRegionGeometry]) {
        let view = self.0.lock().native_view.as_ptr() as usize;
        crate::slot_region::set(view, regions);
    }

    fn painted(&self) {
        let mut this = self.0.lock();
        this.painted = true;
        crate::composition::painted(this.native_view.as_ptr() as usize);
    }

    #[cfg(feature = "wgpu")]
    fn draw(&self, scene: &gpui::Scene) {
        let mut this = self.0.lock();
        let painted = std::mem::take(&mut this.painted);
        let transaction =
            crate::composition::present(this.native_view.as_ptr() as usize, painted);
        if this.renderer.draw(scene) {
            this.force_render_pending = true;
        }
        drop(this);
        drop(transaction);
    }

    /// Powermove P-120. A frame decides what it does before a hosted view is
    /// touched (`composition::step`), so the main thread never waits for a
    /// drawable and hosted views move only in the frame that carries the
    /// scene they were laid out with:
    /// - nothing would move: the scene goes into the link's drawable and the
    ///   main thread waits for nothing;
    /// - something would move: a link's drawable is shown at the link's own
    ///   time, frames after a transaction committed now, so the window
    ///   changes to drawables taken from the layer (off the main thread) and
    ///   presented with the slot transaction, and stays there until nothing
    ///   has moved for `composition::DIRECT_LINGER`;
    /// - no drawable of the window's size in hand: nothing is drawn and
    ///   nothing moves; the next update tries again.
    #[cfg(not(feature = "wgpu"))]
    fn draw(&self, scene: &gpui::Scene) {
        use crate::composition::{Pace, Step};
        let mut this = self.0.lock();
        let traced = gpui_apple::metal_renderer::present_trace().then(std::time::Instant::now);
        let trace = |path: &str, moved: bool, acquire: f64| {
            if let Some(at) = traced {
                eprintln!(
                    r#"PM_GPUI_DRAW {{"at":{:.4},"path":"{path}","moved":{moved},"ms":{:.3},"acquire_ms":{acquire:.3}}}"#,
                    objc2_quartz_core::CACurrentMediaTime(),
                    at.elapsed().as_secs_f64() * 1000.,
                );
            }
        };
        let view = this.native_view.as_ptr() as usize;
        let size = this.renderer.drawable_size();
        // AppKit's own synchronous paints (live resize, a tab coming forward)
        // must show now: they keep asking the layer, with its timeout.
        let forced = this.sync_present_requested;
        let mut path = "link";
        if forced {
            path = "sync";
            // In the direct pace the one in hand serves if it fits. (In the
            // link pace the source stays unasked: a link is made again
            // right after this paint.)
            if this.direct_moved.is_some()
                && let Some(drawable) = this.direct_source.as_mut().and_then(|s| s.take(size))
            {
                this.renderer.set_display_link_drawable(Some(drawable));
            }
        } else {
            let pace = if this.direct_moved.is_some() {
                Pace::Direct
            } else {
                Pace::Link
            };
            let (link, pending, in_hand) = match pace {
                Pace::Direct => {
                    let drawable = this.direct_source.as_mut().and_then(|s| s.take(size));
                    let in_hand = drawable.is_some();
                    this.renderer.set_display_link_drawable(drawable);
                    (renderer::LinkDrawable::Wait, false, in_hand)
                }
                Pace::Link => {
                    let link = this.renderer.drawable_ready();
                    // Only a link's drawable is late for a transaction.
                    let pending = link == renderer::LinkDrawable::Ready
                        && this.renderer.display_link_bound()
                        && crate::composition::pending(view, this.painted);
                    (link, pending, false)
                }
            };
            let step = if pace == Pace::Link && crate::composition::never_waits(view) {
                Step::EnterDirect
            } else {
                crate::composition::step(pace, link, pending, in_hand)
            };
            match step {
                Step::Link => {}
                Step::Direct => path = "direct",
                Step::Defer => {
                    this.force_render_pending = true;
                    drop(this);
                    return trace("defer", false, 0.);
                }
                Step::EnterDirect => {
                    this.enter_direct();
                    this.force_render_pending = true;
                    drop(this);
                    return trace("enter", false, 0.);
                }
            }
        }
        // P-SLOT-REGION: a frame presented outside a transaction reaches the
        // layer when its GPU work completes. Were it still on its way, this
        // frame's transaction could land first and the older picture then show
        // under hosted views already moved for this one (controls a row off
        // their labels for a frame). A frame that moves them waits for the next
        // update instead; the main thread waits for nothing.
        if crate::composition::waits_for_async_present(
            forced,
            this.renderer.async_presents_in_flight(),
            this.renderer.async_presents_in_flight() && crate::composition::pending(view, this.painted),
        ) {
            this.present_pending = true;
            drop(this);
            return trace("wait", false, 0.);
        }
        // Retry on the next refresh before acquiring a drawable or
        // allocating scene buffers when the GPU is still using the pool.
        if !forced && this.renderer.drawable_pool_busy() {
            this.present_pending = true;
            drop(this);
            return trace("stall", false, 0.);
        }
        // A host that cannot say beforehand that it will move (it gave no
        // `composition::set_pending`) and moves under a CAMetalDisplayLink
        // (`PM_GPUI_METAL_DISPLAY_LINK=1`) is found out after its views moved:
        // that frame asks the layer on the main thread (the layer's timeout
        // bounds the wait), as before, and the window is direct from then on.
        // P-SLOT-REGION: everywhere else the Metal frame is prepared first, and
        // the hosted views are published only when it will present; a frame
        // with no drawable or a failed encode leaves the picture and the views
        // on screen together and shows its scene on the next update.
        let prepared = this.renderer.prepare(scene);
        let Some((prepared, transaction)) =
            crate::composition::publish(view, &mut this.painted, prepared)
        else {
            this.present_pending = true;
            drop(this);
            return trace("unprepared", false, 0.);
        };
        let moved = transaction.as_ref().is_some_and(|t| t.moved());
        let now = std::time::Instant::now();
        let continuous = this
            .last_draw
            .is_some_and(|t| now.duration_since(t) < crate::composition::CONTINUOUS_FRAME);
        this.last_draw = Some(now);
        let direct = this.direct_moved.is_some();
        // Only a frame that moves a hosted view (or AppKit's own synchronous
        // paint) presents with the slot transaction and waits for its
        // command buffer to be scheduled; the frames between moves of a
        // direct stay present as soon as they are committed. A direct
        // window's drawables come one at a time from the layer, so it is
        // paced as a link's are.
        let sync = crate::composition::presents_with_transaction(
            forced,
            transaction.as_ref(),
            continuous && std::env::var_os("PM_GPUI_ASYNC_PRESENT").is_none(),
            this.ca_display_link.is_some() || direct,
        );
        let late = !forced && !direct && moved && this.renderer.display_link_bound();
        if late {
            path = "late";
            drop(prepared);
            this.renderer.set_display_link_drawable(None);
            this.release_display_link_for_sync_present();
            this.renderer.set_presents_with_transaction(true);
            if !this.renderer.draw(scene) {
                this.present_pending = true;
            }
        } else {
            this.renderer.submit(prepared, sync);
        }
        if late {
            this.enter_direct();
        } else if direct {
            if moved {
                this.direct_moved = Some(now);
            }
            // The next frame's drawable, so it has arrived by then.
            if let Some(source) = this.direct_source.as_mut() {
                source.request();
            }
        }
        let acquire = this.renderer.acquire_seconds * 1000.;
        // Committing the slot transaction runs AppKit's display cycle, which
        // calls back into this window (cursor rects take this lock): release
        // the lock first, or the main thread deadlocks on itself.
        drop(this);
        drop(transaction);
        // A drawable presented with the transaction reaches the render
        // server only when the outermost transaction does: flushed now, it
        // shows with its slots this frame and goes back to the layer, rather
        // than at the run loop's end (a frame drawn before then waited out
        // the layer's 1 s timeout for a drawable). NativeGPUI 0002 does the same.
        if sync || late {
            unsafe {
                let _: () = msg_send![class!(CATransaction), flush];
            }
        }
        trace(path, moved, acquire);
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.0.lock().renderer.sprite_atlas().clone()
    }

    fn gpu_specs(&self) -> Option<gpui::GpuSpecs> {
        #[cfg(feature = "wgpu")]
        return Some(self.0.lock().renderer.gpu_specs());
        #[cfg(not(feature = "wgpu"))]
        None
    }

    #[cfg(feature = "wgpu")]
    fn gpu_context(&self) -> Option<Box<dyn std::any::Any>> {
        let (device, queue) = self.0.lock().renderer.gpu_context();
        Some(Box::new((device, queue)))
    }

    #[cfg(not(feature = "wgpu"))]
    fn gpu_context(&self) -> Option<Box<dyn std::any::Any>> {
        let this = self.0.lock();
        let device = this.renderer.layer()?.device().to_owned();
        Some(Box::new(device))
    }

    #[cfg(feature = "wgpu")]
    fn gpu_device_lost(&self) -> Option<bool> {
        // Only loads an atomic flag, so it is safe mid-recovery.
        Some(self.0.lock().renderer.device_lost())
    }

    #[cfg(feature = "wgpu")]
    fn gpu_context_info(&self) -> Option<Box<dyn std::any::Any>> {
        self.0
            .lock()
            .renderer
            .gpu_context_info()
            .map(|context| Box::new(context) as Box<dyn std::any::Any>)
    }

    fn update_ime_position(&self, _bounds: Bounds<Pixels>) {
        let executor = self.0.lock().foreground_executor.clone();
        executor
            .spawn(async move {
                unsafe {
                    let input_context: ObjcId =
                        msg_send![class!(NSTextInputContext), currentInputContext];
                    if input_context.is_null() {
                        return;
                    }
                    let _: () = msg_send![input_context, invalidateCharacterCoordinates];
                }
            })
            .detach()
    }

    fn titlebar_double_click(&self, is_resizable: bool, is_minimizable: bool) {
        let this = self.0.lock();
        if this.simple_fullscreen_state.is_some() {
            return;
        }
        let window = this.native_window;
        let closed = this.closed.clone();
        this.foreground_executor
            .spawn(async move {
                if_window_not_closed(closed, || {
                    unsafe {
                        let defaults: ObjcId =
                            msg_send![class!(NSUserDefaults), standardUserDefaults];
                        let domain = ns_string("NSGlobalDomain");
                        let key = ns_string("AppleActionOnDoubleClick");

                        let dict: ObjcId = msg_send![defaults, persistentDomainForName: &*domain];
                        let action: ObjcId = if !dict.is_null() {
                            msg_send![dict, objectForKey: &*key]
                        } else {
                            NIL
                        };

                        let action_str = if !action.is_null() {
                            objc_string(action)
                        } else {
                            "".into()
                        };

                        match action_str.as_ref() {
                            "None" => {
                                // "Do Nothing" selected, so do no action
                            }
                            "Minimize" => {
                                if is_minimizable {
                                    window.miniaturize_(NIL);
                                }
                            }
                            "Maximize" => {
                                if is_resizable {
                                    window.zoom_(NIL);
                                }
                            }
                            "Fill" => {
                                // There is no documented API for "Fill" action, so we'll just zoom the window
                                if is_resizable {
                                    window.zoom_(NIL);
                                }
                            }
                            _ => {
                                if is_resizable {
                                    window.zoom_(NIL);
                                }
                            }
                        }
                    }
                })
            })
            .detach();
    }

    fn start_window_move(&self) {
        let (window, blocked) = {
            let this = self.0.lock();
            (
                this.native_window,
                this.simple_fullscreen_state.is_some() || this.is_fullscreen(),
            )
        };
        if blocked {
            return;
        }

        unsafe {
            let app: ObjcId = msg_send![class!(NSApplication), sharedApplication];
            let event: ObjcId = msg_send![app, currentEvent];
            if event.is_null() {
                return;
            }
            let event_type = event.eventType();
            if !matches!(
                event_type,
                NSEventType::LeftMouseDown | NSEventType::LeftMouseDragged
            ) {
                return;
            }
            let _: () = msg_send![window, performWindowDragWithEvent: event];
        }
    }

    fn can_start_external_drag(&self) -> bool {
        true
    }

    fn start_external_drag(&self, payload: &ExternalDragPayload) -> bool {
        let ExternalDragPayload::Files(paths) = payload;
        if paths.entries().is_empty() {
            log::warn!("start_external_drag declined: no paths");
            return false;
        }

        let (native_view, native_window, last_left_mouse_down_event) = {
            let state = self.0.lock();
            (
                state.native_view.as_ptr(),
                state.native_window,
                state.last_left_mouse_down_event.clone(),
            )
        };

        let Some(last_left_mouse_down_event) = last_left_mouse_down_event else {
            log::warn!("start_external_drag declined: no retained left mouse down event");
            return false;
        };

        // SAFETY: This method runs on the AppKit/foreground path during drag initiation. The
        // native view/window are retained by MacWindowState, copied out under a short lock above,
        // and Objective-C results that may be NIL are checked before use.
        unsafe {
            let event: ObjcId = Retained::as_ptr(&last_left_mouse_down_event)
                .cast_mut()
                .cast();
            let dragging_items: ObjcId = msg_send![class!(NSMutableArray), array];
            // AppKit keeps this frame's distance from the event's location as the drag image's
            // offset from the cursor, so it has to stay anchored on `event`.
            let location: Objc2NSPoint = msg_send![event, locationInWindow];
            // The items' frames are in the dragging view's own coordinates.
            let location: Objc2NSPoint = msg_send![
                native_view,
                convertPoint: location,
                fromView: std::ptr::null_mut::<Objc2Object>()
            ];
            let frame = Objc2NSRect::new(
                Objc2NSPoint::new(location.x - 16., location.y - 16.),
                NSSize::new(32., 32.),
            );

            for (path, is_directory) in paths.entries() {
                // Preserve non-UTF-8 paths
                let Ok(path_bytes) = CString::new(path.as_os_str().as_bytes()) else {
                    log::warn!("start_external_drag skipped path containing an interior nul byte");
                    continue;
                };

                let url: ObjcId = msg_send![
                    class!(NSURL),
                    fileURLWithFileSystemRepresentation: path_bytes.as_ptr(),
                    isDirectory: Bool::new(*is_directory),
                    relativeToURL: NIL
                ];

                if url.is_null() {
                    log::warn!("start_external_drag skipped path with NIL NSURL");
                    continue;
                }

                let item: ObjcId = msg_send![class!(NSDraggingItem), alloc];
                let item: ObjcId = msg_send![item, initWithPasteboardWriter: url];
                if item.is_null() {
                    log::warn!("start_external_drag declined: NSDraggingItem allocation failed");
                    continue;
                }

                // Resolve drag images lazily via `imageComponentsProvider` (Apple's
                // recommendation for large item counts), and by file *type* rather than
                // `iconForFile:`, which can synchronously hit LaunchServices, network
                // mounts, or iCloud for every selected path and beachball drag startup.
                // `iconForFileType:` is deprecated in favor of `iconForContentType:`,
                // but the replacement requires macOS 11 and we target 10.15.
                let file_type = if *is_directory {
                    "public.folder".to_string()
                } else {
                    path.extension()
                        .and_then(|extension| extension.to_str())
                        .map(|extension| extension.to_string())
                        .unwrap_or_else(|| "public.data".to_string())
                };
                let provider = RcBlock::new(move || -> ObjcId {
                    let component: ObjcId = msg_send![
                        class!(NSDraggingImageComponent),
                        draggingImageComponentWithKey: NSDraggingImageComponentIconKey
                    ];
                    let workspace: ObjcId = msg_send![class!(NSWorkspace), sharedWorkspace];
                    let file_type = ns_string(&file_type);
                    let icon: ObjcId = msg_send![workspace, iconForFileType: &*file_type];
                    let _: () = msg_send![component, setContents: icon];
                    // Component frames are relative to the item's dragging frame.
                    let _: () = msg_send![
                        component,
                        setFrame: Objc2NSRect::new(Objc2NSPoint::new(0., 0.), NSSize::new(32., 32.))
                    ];
                    msg_send![class!(NSArray), arrayWithObject: component]
                });
                let _: () = msg_send![item, setDraggingFrame: frame];
                let _: () = msg_send![item, setImageComponentsProvider: &*provider];
                let _: () = msg_send![dragging_items, addObject: item];
                let _: () = msg_send![item, release];
            }

            let count: NSUInteger = msg_send![dragging_items, count];
            if count == 0 {
                log::warn!("start_external_drag declined: no dragging items");
                return false;
            }

            let session: ObjcId = msg_send![
                native_view,
                beginDraggingSessionWithItems: dragging_items,
                event: event,
                source: native_window
            ];

            let started = !session.is_null();
            if started {
                self.0.lock().synthetic_drag_counter += 1;
            }
            log::debug!(
                "start_external_drag completed: started={}, item_count={}",
                started,
                count
            );
            started
        }
    }

    fn play_system_bell(&self) {
        NSBeep()
    }

    #[cfg(any(test, feature = "test-support", feature = "frame-capture"))]
    fn render_to_image(&self, scene: &gpui::Scene) -> Result<RgbaImage> {
        let mut this = self.0.lock();
        this.renderer.render_to_image(scene)
    }

    fn render_region_to_texture(
        &self,
        scene: &gpui::Scene,
        region: gpui::Bounds<gpui::DevicePixels>,
    ) -> Result<gpui::GpuSnapshot> {
        let mut this = self.0.lock();
        this.renderer.render_region_to_texture(scene, region)
    }

    fn a11y_init(&self, callbacks: gpui::A11yCallbacks) {
        let mut lock = self.0.lock();

        let activation_handler = A11yActivationHandler {
            callback: callbacks.activation,
        };
        let action_handler = A11yActionHandler {
            callback: callbacks.action,
            view: unsafe { Retained::retain(lock.native_view.as_ptr().cast()).unwrap() },
        };

        let adapter = unsafe {
            crate::composition_accessibility::Adapter::for_window(
                lock.native_window as *mut c_void,
                lock.native_view.as_ptr() as usize,
                activation_handler,
                action_handler,
            )
        };

        lock.accesskit_adapter = Some(adapter);
    }

    fn a11y_tree_update(&self, tree_update: accesskit::TreeUpdate) {
        let events = {
            let mut lock = self.0.lock();
            lock.accesskit_adapter
                .as_mut()
                .and_then(|adapter| adapter.update_if_active(|| tree_update))
        };
        if let Some(events) = events {
            events.raise();
        }
    }

    fn a11y_update_window_bounds(&self) {
        // macOS handles window bounds tracking automatically via NSAccessibility.
    }
}

struct A11yActivationHandler {
    callback: Box<dyn Fn() -> Option<accesskit::TreeUpdate> + Send + 'static>,
}

impl accesskit::ActivationHandler for A11yActivationHandler {
    fn request_initial_tree(&mut self) -> Option<accesskit::TreeUpdate> {
        (self.callback)()
    }
}

// Powermove P-A11Y: AccessKit focus must reclaim the real first responder
// after a native slot owned it. GPUI's logical focus alone cannot do that.
struct A11yActionHandler {
    callback: Box<dyn Fn(accesskit::ActionRequest) + Send + 'static>,
    view: Retained<Objc2NSView>,
}

impl accesskit::ActionHandler for A11yActionHandler {
    fn do_action(&mut self, request: accesskit::ActionRequest) {
        if request.action == accesskit::Action::Focus {
            unsafe {
                if let Some(window) = self.view.window() {
                    let _: Bool = msg_send![&*window, makeFirstResponder: &*self.view];
                }
            }
        }
        (self.callback)(request);
    }
}

impl rwh::HasWindowHandle for MacWindow {
    fn window_handle(&self) -> Result<rwh::WindowHandle<'_>, rwh::HandleError> {
        // SAFETY: The AppKitWindowHandle is a wrapper around a pointer to an NSView
        unsafe {
            Ok(rwh::WindowHandle::borrow_raw(rwh::RawWindowHandle::AppKit(
                rwh::AppKitWindowHandle::new(self.0.lock().native_view.cast()),
            )))
        }
    }
}

impl rwh::HasDisplayHandle for MacWindow {
    fn display_handle(&self) -> Result<rwh::DisplayHandle<'_>, rwh::HandleError> {
        Ok(rwh::DisplayHandle::appkit())
    }
}

fn get_scale_factor(native_window: ObjcId) -> f32 {
    let factor = unsafe {
        let screen: ObjcId = msg_send![native_window, screen];
        if screen.is_null() {
            return 2.0;
        }
        let factor: f64 = msg_send![screen, backingScaleFactor];
        factor as f32
    };

    // We are not certain what triggers this, but it seems that sometimes
    // this method would return 0 (https://github.com/zed-industries/zed/issues/6412)
    // It seems most likely that this would happen if the window has no screen
    // (if it is off-screen), though we'd expect to see viewDidChangeBackingProperties before
    // it was rendered for real.
    // Regardless, attempt to avoid the issue here.
    if factor == 0.0 { 2. } else { factor }
}

/// Returns whether `window` is one of GPUI's managed windows.
unsafe fn is_gpui_window(window: ObjcId) -> bool {
    unsafe {
        let is_window: Bool = msg_send![window, isKindOfClass: &*WINDOW_CLASS];
        let is_panel: Bool = msg_send![window, isKindOfClass: &*PANEL_CLASS];
        is_window.as_bool() || is_panel.as_bool()
    }
}

unsafe fn get_window_state(object: &Objc2Object) -> Arc<Mutex<MacWindowState>> {
    unsafe {
        let raw: *mut c_void = *window_state_ivar(object).load(object);
        debug_assert!(
            !raw.is_null(),
            "GPUI callback invoked before its state was installed"
        );
        let rc1 = Arc::from_raw(raw as *mut Mutex<MacWindowState>);
        let rc2 = rc1.clone();
        mem::forget(rc1);
        rc2
    }
}

/// Returns `None` while AppKit is running superclass initialization, before the window state can
/// exist. Overrides invoked in that phase must forward to their superclass without touching GPUI
/// state.
unsafe fn initialized_window_state(object: &Objc2Object) -> Option<Arc<Mutex<MacWindowState>>> {
    unsafe {
        let raw: *mut c_void = *window_state_ivar(object).load(object);
        if raw.is_null() {
            return None;
        }
        let rc1 = Arc::from_raw(raw as *mut Mutex<MacWindowState>);
        let rc2 = rc1.clone();
        mem::forget(rc1);
        Some(rc2)
    }
}

unsafe fn drop_window_state(object: &Objc2Object) {
    unsafe {
        let raw: *mut c_void = *window_state_ivar(object).load(object);
        if !raw.is_null() {
            drop(Arc::from_raw(raw as *mut Mutex<MacWindowState>));
        }
    }
}

unsafe extern "C" fn yes(_: &Objc2Object, _: Sel) -> Bool {
    Bool::new(true)
}

/// How far under its parent's top edge a pinned sheet's top stands; zero
/// while the sheet is where AppKit centres it.
const SHEET_TOP_IVAR: &std::ffi::CStr = c"pmSheetTop";

/// `pmPinSheetTop:`: from now on this sheet keeps its top edge where a
/// sheet `height` tall stands when it is centred in its parent. The first
/// call decides; later ones change nothing.
unsafe extern "C" fn pin_sheet_top(this: &Objc2Object, _: Sel, height: f64) {
    // SAFETY: registered only on GPUI window classes, which declare the ivar;
    // AppKit calls on the main thread and `sheetParent` is a live window or nil.
    unsafe {
        let parent: ObjcId = msg_send![this, sheetParent];
        let Some(ivar) = this.class().instance_variable(SHEET_TOP_IVAR) else {
            return;
        };
        let pinned = ivar.load_ptr::<f64>(this);
        if parent.is_null() || *pinned > 0. {
            return;
        }
        let outer: Objc2NSRect = msg_send![parent, frame];
        *pinned = ((outer.size.height - height) / 2.)
            .round()
            .max(f64::MIN_POSITIVE);
    }
}

/// AppKit asks this with the frame it is about to give the window: for a
/// sheet, one centred in its parent. A pinned sheet answers with the same
/// frame hung from the top edge it was pinned at, so it grows and shrinks
/// downwards and follows its parent when that moves or is resized.
/// Powermove P-OFFSCREEN-CAPTURE: a capture of a real window (its AppKit
/// chrome and controls) places it off every display, where AppKit would
/// otherwise move it back on screen. Set only by a capture process that shows
/// nothing; never in the app.
static OFFSCREEN_CAPTURE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGMainDisplayID() -> CGDirectDisplayID;
}
/// Powermove: while held, new windows open off every display, keep drawing
/// and never take the keys or the front (the first run's steps are up over
/// the app, whose first window works behind them). `release_held_windows`
/// puts each where it asked to be and brings the last one forward.
static HOLD_WINDOWS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The held windows (their `NSWindow`s) and the top-left each asked for.
static HELD: std::sync::Mutex<Vec<(usize, f64, f64)>> = std::sync::Mutex::new(Vec::new());
pub fn hold_windows() {
    HOLD_WINDOWS.store(true, std::sync::atomic::Ordering::Release);
}
/// Pop-ups opened during the hold: they follow their parent and never take
/// the keys until it ends.
static QUIET: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());
fn is_held(window: ObjcId) -> bool {
    HELD.lock()
        .map(|held| held.iter().any(|(w, ..)| *w == window as usize))
        .unwrap_or(false)
        || QUIET
            .lock()
            .map(|quiet| quiet.contains(&(window as usize)))
            .unwrap_or(false)
}
/// The top-left a held window will take once the hold ends; `None` for any
/// other window, which stands where its frame says.
pub fn held_place(window: &objc2_app_kit::NSWindow) -> Option<(f64, f64)> {
    let window = window as *const objc2_app_kit::NSWindow as usize;
    let held = HELD.lock().unwrap_or_else(|p| p.into_inner());
    held.iter().find(|(w, ..)| *w == window).map(|(_, x, y)| (*x, *y))
}
/// Moves the top-left a held window will take; `false` (and nothing done)
/// for any other window. The window itself stays off every display.
pub fn set_held_place(window: &objc2_app_kit::NSWindow, x: f64, y: f64) -> bool {
    let window = window as *const objc2_app_kit::NSWindow as usize;
    let mut held = HELD.lock().unwrap_or_else(|p| p.into_inner());
    let Some(place) = held.iter_mut().find(|(w, ..)| *w == window) else {
        return false;
    };
    (place.1, place.2) = (x, y);
    true
}
/// Ends the hold: each held window that is still open comes to where it
/// asked to be and is shown, the last opened as key, then the pop-ups
/// opened during the hold over them.
pub fn release_held_windows() {
    HOLD_WINDOWS.store(false, std::sync::atomic::Ordering::Release);
    let quiet = std::mem::take(&mut *QUIET.lock().unwrap_or_else(|p| p.into_inner()));
    let held = std::mem::take(&mut *HELD.lock().unwrap_or_else(|p| p.into_inner()));
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    let open: Vec<usize> = app
        .windows()
        .iter()
        .map(|w| &*w as *const objc2_app_kit::NSWindow as usize)
        .collect();
    let last = held.iter().rev().find(|(w, ..)| open.contains(w)).map(|(w, ..)| *w);
    for (window, x, y) in held {
        if !open.contains(&window) {
            continue;
        }
        let native = window as ObjcId;
        unsafe {
            let _: () = msg_send![native, setFrameTopLeftPoint: Objc2NSPoint::new(x, y)];
            present(native, Some(window) == last);
        }
    }
    // Moved with their parents; shown again over them, through the same
    // path as any other show (active-only for child windows).
    for window in quiet.into_iter().filter(|w| open.contains(w)) {
        unsafe { present(window as ObjcId, false) };
    }
    crate::child_window::begin_waiting_sheets();
}
/// Windows that draw while they are covered: one entry per [`DrawUnseen`].
static UNSEEN: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());
/// Keeps a covered window drawing until it is dropped, on the main thread:
/// a capture reads the window server's picture, which stands still while
/// nothing of the window can be seen.
pub struct DrawUnseen(usize, std::marker::PhantomData<*const ()>);
/// `None` when some of the window can be seen: it draws by itself.
pub fn draw_unseen(window: &objc2_app_kit::NSWindow) -> Option<DrawUnseen> {
    let native = window as *const objc2_app_kit::NSWindow as ObjcId;
    if window.occlusionState().contains(objc2_app_kit::NSWindowOcclusionState::Visible) {
        return None;
    }
    UNSEEN.lock().unwrap_or_else(|p| p.into_inner()).push(native as usize);
    unsafe { get_window_state(&*native) }.lock().request_surface_frame();
    Some(DrawUnseen(native as usize, std::marker::PhantomData))
}
impl Drop for DrawUnseen {
    fn drop(&mut self) {
        {
            let mut unseen = UNSEEN.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(at) = unseen.iter().position(|w| *w == self.0) {
                unseen.remove(at);
            }
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        // It may have closed meanwhile.
        let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
        let open = app
            .windows()
            .iter()
            .any(|w| &*w as *const objc2_app_kit::NSWindow as usize == self.0);
        if !open {
            return;
        }
        let native = self.0 as ObjcId;
        let state = unsafe { get_window_state(&*native) };
        let mut lock = state.lock();
        let seen = unsafe { lock.native_window.occlusionState() }
            .contains(NSWindowOcclusionState::Visible);
        if !seen && !draws_occluded(native) {
            lock.stop_display_link();
        }
    }
}
pub fn allow_offscreen_windows() {
    OFFSCREEN_CAPTURE.store(true, std::sync::atomic::Ordering::Relaxed);
}

unsafe extern "C" fn constrain_window_frame(
    this: &Objc2Object,
    _: Sel,
    rect: Objc2NSRect,
    screen: ObjcId,
) -> Objc2NSRect {
    if OFFSCREEN_CAPTURE.load(std::sync::atomic::Ordering::Relaxed)
        || is_held(this as *const Objc2Object as ObjcId)
    {
        return rect;
    }
    // A window at the status level or above (Powermove's first-run stage)
    // covers the whole screen, the menu bar's strip too: never kept under it.
    // SAFETY: `this` is a GPUIWindow (an NSWindow) on the main thread.
    let level: isize = unsafe { msg_send![this, level] };
    if level >= 25 {
        return rect;
    }
    // SAFETY: registered on GPUIWindow, whose superclass is NSWindow.
    unsafe {
        let rect: Objc2NSRect = msg_send![
            super(this, class!(NSWindow)),
            constrainFrameRect: rect,
            toScreen: screen
        ];
        hang_pinned_sheet(this, rect)
    }
}
unsafe extern "C" fn constrain_panel_frame(
    this: &Objc2Object,
    _: Sel,
    rect: Objc2NSRect,
    screen: ObjcId,
) -> Objc2NSRect {
    // SAFETY: registered on GPUIPanel, whose superclass is NSPanel.
    unsafe {
        let rect: Objc2NSRect = msg_send![
            super(this, class!(NSPanel)),
            constrainFrameRect: rect,
            toScreen: screen
        ];
        hang_pinned_sheet(this, rect)
    }
}
/// A pinned sheet's frame, hung from the top edge it was pinned at.
///
/// # Safety
/// `this` is a GPUI window on the main thread.
unsafe fn hang_pinned_sheet(this: &Objc2Object, mut rect: Objc2NSRect) -> Objc2NSRect {
    unsafe {
        let pinned = this
            .class()
            .instance_variable(SHEET_TOP_IVAR)
            .map_or(0., |ivar| *ivar.load::<f64>(this));
        let parent: ObjcId = msg_send![this, sheetParent];
        if pinned > 0. && !parent.is_null() {
            let outer: Objc2NSRect = msg_send![parent, frame];
            rect.origin.y = outer.origin.y + outer.size.height - pinned - rect.size.height;
        }
        rect
    }
}

unsafe extern "C" fn dealloc_window(this: &Objc2Object, _: Sel) {
    unsafe {
        drop_window_state(this);
        let _: () = msg_send![super(this, class!(NSWindow)), dealloc];
    }
}

unsafe extern "C" fn dealloc_panel(this: &Objc2Object, _: Sel) {
    unsafe {
        drop_window_state(this);
        let _: () = msg_send![super(this, class!(NSPanel)), dealloc];
    }
}

unsafe extern "C" fn dealloc_view(this: &Objc2Object, _: Sel) {
    unsafe {
        drop_window_state(this);
        let _: () = msg_send![super(this, class!(NSView)), dealloc];
    }
}

thread_local! {
    static CUSTOM_CURSORS: std::cell::RefCell<std::collections::HashMap<u64, Retained<NSCursor>>> = Default::default();
}

/// Registers the retained native cursor used by `CursorStyle::Custom`. The
/// factory runs on the UI thread only when the id is first used.
pub fn register_cursor(id: u64, make: impl FnOnce() -> Option<Retained<NSCursor>>) -> CursorStyle {
    CUSTOM_CURSORS.with_borrow_mut(|cursors| {
        use std::collections::hash_map::Entry;
        if let Entry::Vacant(entry) = cursors.entry(id) {
            let Some(cursor) = make() else { return CursorStyle::Crosshair };
            entry.insert(cursor);
        }
        CursorStyle::Custom(id)
    })
}

/// Public AppKit APIs only. Cache the retained cursor on the main thread;
/// a missing SF Symbol falls back without unwrapping across the ObjC boundary.
fn split_cursor() -> ObjcId {
    thread_local! { static CURSOR: Cell<ObjcId> = const { Cell::new(ptr::null_mut()) }; }
    CURSOR.with(|slot| {
        if !slot.get().is_null() { return slot.get(); }
        unsafe {
            let image: ObjcId = msg_send![class!(NSImage), imageWithSystemSymbolName: &*ns_string("scissors"), accessibilityDescription: ptr::null::<Objc2Object>()];
            if image.is_null() { return msg_send![class!(NSCursor), crosshairCursor]; }
            let copy: ObjcId = msg_send![image, copy];
            let _: () = msg_send![copy, setSize: NSSize::new(20., 20.)];
            let cursor: ObjcId = msg_send![class!(NSCursor), alloc];
            let cursor: ObjcId = msg_send![cursor, initWithImage: copy, hotSpot: Objc2NSPoint::new(10., 10.)];
            let _: () = msg_send![copy, release];
            if cursor.is_null() { return msg_send![class!(NSCursor), crosshairCursor]; }
            slot.set(cursor);
            cursor
        }
    })
}

/// Headless capture smoke check: constructs the real AppKit cursor without
/// installing it or creating a native window.
#[cfg(feature = "frame-capture")]
pub fn split_cursor_is_custom() -> bool {
    let fallback: ObjcId = unsafe { msg_send![class!(NSCursor), crosshairCursor] };
    split_cursor() != fallback
}

unsafe extern "C" fn reset_cursor_rects(this: &Objc2Object, _: Sel) {
    // SAFETY: AppKit invokes cursor-rect updates on the main thread for GPUIView instances,
    // whose WINDOW_STATE_IVAR is initialized when the view is created. The cursor registered
    // below is a valid NSCursor.
    unsafe {
        let _: () = msg_send![super(this, class!(NSView)), resetCursorRects];

        let window_state = get_window_state(this);
        let cursor_style = window_state.lock().cursor_style;

        let cursor: ObjcId = match cursor_style {
            CursorStyle::Arrow => msg_send![class!(NSCursor), arrowCursor],
            CursorStyle::IBeam => msg_send![class!(NSCursor), IBeamCursor],
            CursorStyle::Split => split_cursor(),
            CursorStyle::Custom(id) => CUSTOM_CURSORS.with_borrow(|cursors| {
                cursors.get(&id).map_or_else(|| msg_send![class!(NSCursor), crosshairCursor], |cursor| {
                    Retained::as_ptr(cursor).cast_mut().cast()
                })
            }),
            CursorStyle::Crosshair => msg_send![class!(NSCursor), crosshairCursor],
            CursorStyle::ClosedHand => msg_send![class!(NSCursor), closedHandCursor],
            CursorStyle::OpenHand => msg_send![class!(NSCursor), openHandCursor],
            CursorStyle::PointingHand => msg_send![class!(NSCursor), pointingHandCursor],
            CursorStyle::ResizeLeftRight => msg_send![class!(NSCursor), resizeLeftRightCursor],
            CursorStyle::ResizeUpDown => msg_send![class!(NSCursor), resizeUpDownCursor],
            CursorStyle::ResizeLeft => msg_send![class!(NSCursor), resizeLeftCursor],
            CursorStyle::ResizeRight => msg_send![class!(NSCursor), resizeRightCursor],
            CursorStyle::ResizeColumn => msg_send![class!(NSCursor), resizeLeftRightCursor],
            CursorStyle::ResizeRow => msg_send![class!(NSCursor), resizeUpDownCursor],
            CursorStyle::ResizeUp => msg_send![class!(NSCursor), resizeUpCursor],
            CursorStyle::ResizeDown => msg_send![class!(NSCursor), resizeDownCursor],

            CursorStyle::ResizeUpLeft
            | CursorStyle::ResizeUpRight
            | CursorStyle::ResizeDownLeft
            | CursorStyle::ResizeDownRight
            | CursorStyle::ResizeUpLeftDownRight
            | CursorStyle::ResizeUpRightDownLeft => {
                let (position, directions) = directional_resize_spec(cursor_style).unwrap();
                directional_resize_cursor(position, directions)
            }

            CursorStyle::IBeamCursorForVerticalLayout => {
                msg_send![class!(NSCursor), IBeamCursorForVerticalLayout]
            }
            CursorStyle::OperationNotAllowed => {
                msg_send![class!(NSCursor), operationNotAllowedCursor]
            }
            CursorStyle::DragLink => msg_send![class!(NSCursor), dragLinkCursor],
            CursorStyle::DragCopy => msg_send![class!(NSCursor), dragCopyCursor],
            CursorStyle::ContextualMenu => msg_send![class!(NSCursor), contextualMenuCursor],
            // Powermove hotfix 9.1: the private/SF Symbol cursor path aborted the app
            // inside resetCursorRects (panic across the Objective-C boundary). Use
            // stock AppKit cursors only until that path is rebuilt and tested.
            CursorStyle::Move => msg_send![class!(NSCursor), openHandCursor],
            CursorStyle::Rotate => msg_send![class!(NSCursor), crosshairCursor],
            CursorStyle::ZoomIn | CursorStyle::ZoomOut => {
                msg_send![class!(NSCursor), arrowCursor]
            }
        };

        let bounds: Objc2NSRect = msg_send![this as *const Objc2Object as ObjcId, bounds];
        let _: () = msg_send![this, addCursorRect: bounds, cursor: cursor];
    }
}

fn directional_resize_spec(
    style: CursorStyle,
) -> Option<(NSCursorFrameResizePosition, NSCursorFrameResizeDirections)> {
    Some(match style {
        CursorStyle::ResizeUpLeft => (
            NSCursorFrameResizePosition::TopLeft,
            NSCursorFrameResizeDirections::Outward,
        ),
        CursorStyle::ResizeUpRight => (
            NSCursorFrameResizePosition::TopRight,
            NSCursorFrameResizeDirections::Outward,
        ),
        CursorStyle::ResizeDownLeft => (
            NSCursorFrameResizePosition::BottomLeft,
            NSCursorFrameResizeDirections::Outward,
        ),
        CursorStyle::ResizeDownRight => (
            NSCursorFrameResizePosition::BottomRight,
            NSCursorFrameResizeDirections::Outward,
        ),
        CursorStyle::ResizeUpLeftDownRight => (
            NSCursorFrameResizePosition::TopLeft,
            NSCursorFrameResizeDirections::All,
        ),
        CursorStyle::ResizeUpRightDownLeft => (
            NSCursorFrameResizePosition::TopRight,
            NSCursorFrameResizeDirections::All,
        ),
        _ => return None,
    })
}

/// Uses AppKit's directional frame cursors when available, with a legacy fallback.
unsafe fn directional_resize_cursor(
    position: NSCursorFrameResizePosition,
    directions: NSCursorFrameResizeDirections,
) -> ObjcId {
    let cursor_class = class!(NSCursor);
    let modern_selector = sel!(frameResizeCursorFromPosition:inDirections:);
    let supports_modern_api: Bool = msg_send![cursor_class, respondsToSelector: modern_selector];
    if supports_modern_api.as_bool() {
        msg_send![
            cursor_class,
            frameResizeCursorFromPosition: position,
            inDirections: directions
        ]
    } else {
        // Legacy cursors pair opposite corners.
        let nw_se = matches!(
            position,
            NSCursorFrameResizePosition::TopLeft | NSCursorFrameResizePosition::BottomRight
        );
        unsafe { legacy_diagonal_resize_cursor(nw_se) }
    }
}

/// Uses AppKit's private diagonal selectors as a fallback.
unsafe fn legacy_diagonal_resize_cursor(nw_se: bool) -> ObjcId {
    if nw_se {
        msg_send![class!(NSCursor), _windowResizeNorthWestSouthEastCursor]
    } else {
        msg_send![class!(NSCursor), _windowResizeNorthEastSouthWestCursor]
    }
}

unsafe extern "C" fn handle_key_equivalent(
    this: &Objc2Object,
    _: Sel,
    native_event: ObjcId,
) -> Bool {
    // Powermove: while a native text view edits (a hosted field's editor is
    // the window's first responder), every key without Command or Control is
    // the field's, not a key equivalent: AppKit offers keys such as the
    // arrows and Return to every view's performKeyEquivalent: before the
    // first responder, and a GPUI element listening for keys would take an
    // arrow a number field steps with, or the Return that commits a rename
    // (the row answered it first, and the commit landed on a stale tree).
    unsafe {
        let window: ObjcId = msg_send![this, window];
        if !window.is_null() {
            let responder: ObjcId = msg_send![window, firstResponder];
            let editing: Bool = if responder.is_null() {
                Bool::new(false)
            } else {
                msg_send![responder, isKindOfClass: class!(NSTextView)]
            };
            let flags: NSUInteger = msg_send![native_event, modifierFlags];
            const COMMAND: NSUInteger = 1 << 20;
            const CONTROL: NSUInteger = 1 << 18;
            if editing.as_bool() && flags & (COMMAND | CONTROL) == 0 {
                return Bool::new(false);
            }
        }
    }
    unsafe { handle_key_event(this, native_event, true) }
}

unsafe extern "C" fn handle_key_down(this: &Objc2Object, _: Sel, native_event: ObjcId) {
    let window_state = unsafe { get_window_state(this) };
    let was_idle = window_state.lock().idle;
    unsafe { handle_key_event(this, native_event, false) };
    wake_frame(this, &window_state, was_idle);
}

unsafe extern "C" fn handle_key_up(this: &Objc2Object, _: Sel, native_event: ObjcId) {
    unsafe { handle_key_event(this, native_event, false) };
}

// Things to test if you're modifying this method:
//  U.S. layout:
//   - The IME consumes characters like 'j' and 'k', which makes paging through `less` in
//     the terminal behave incorrectly by default. This behavior should be patched by our
//     IME integration
//   - `alt-t` should open the tasks menu
//   - In vim mode, this keybinding should work:
//     ```
//        {
//          "context": "Editor && vim_mode == insert",
//          "bindings": {"j j": "vim::NormalBefore"}
//        }
//     ```
//     and typing 'j k' in insert mode with this keybinding should insert the two characters
//  Brazilian layout:
//   - `" space` should create an unmarked quote
//   - `" backspace` should delete the marked quote
//   - `" "`should create an unmarked quote and a second marked quote
//   - `" up` should insert a quote, unmark it, and move up one line
//   - `" cmd-down` should insert a quote, unmark it, and move to the end of the file
//   - `cmd-ctrl-space` and clicking on an emoji should type it
//  Czech (QWERTY) layout:
//   - in vim mode `option-4`  should go to end of line (same as $)
//  Japanese (Romaji) layout:
//   - type `a i left down up enter enter` should create an unmarked text "愛"
//   - In vim mode with `jj` bound to `vim::NormalBefore` in insert mode, typing 'j i' with
//     Japanese IME should produce "じ" (ji), not "jい"

/// Returns true if the current keyboard input source is a composition-based IME
/// (e.g. Japanese Hiragana, Korean, Chinese Pinyin) that produces non-ASCII output.
///
/// This checks two properties:
/// 1. The source type is `kTISTypeKeyboardInputMode` (an IME input mode, not a plain
///    keyboard layout). This excludes non-ASCII layouts like Armenian and Ukrainian
///    that map keys directly without composition.
/// 2. The source is not ASCII-capable, which excludes modes like Japanese Romaji that
///    produce ASCII characters and should allow multi-stroke keybindings like `jj`.
unsafe fn is_ime_input_source_active() -> bool {
    unsafe {
        let source = TISCopyCurrentKeyboardInputSource();
        if source.is_null() {
            return false;
        }

        let source_type =
            TISGetInputSourceProperty(source, kTISPropertyInputSourceType as *const c_void);
        let is_input_mode = !source_type.is_null()
            && CFEqual(
                source_type as CFTypeRef,
                kTISTypeKeyboardInputMode as CFTypeRef,
            ) != 0;

        let is_ascii = TISGetInputSourceProperty(
            source,
            kTISPropertyInputSourceIsASCIICapable as *const c_void,
        );
        let is_ascii_capable = !is_ascii.is_null() && CFBooleanGetValue(is_ascii as CFBooleanRef);

        CFRelease(source as CFTypeRef);

        is_input_mode && !is_ascii_capable
    }
}

unsafe extern "C" fn handle_key_event(
    this: &Objc2Object,
    native_event: ObjcId,
    key_equivalent: bool,
) -> Bool {
    let window_state = unsafe { get_window_state(this) };
    let mut lock = window_state.as_ref().lock();

    let window_height = lock.content_size().height;
    let event = unsafe { platform_input_from_native(native_event.cast(), Some(window_height)) };

    let Some(event) = event else {
        return Bool::new(false);
    };

    let run_callback = |event: PlatformInput| -> Bool {
        let mut callback = window_state.as_ref().lock().event_callback.take();
        let handled: Bool = if let Some(callback) = callback.as_mut() {
            Bool::new(!callback(event).propagate)
        } else {
            Bool::new(false)
        };
        window_state.as_ref().lock().event_callback = callback;
        handled
    };

    // Powermove P-FEEL: input-to-photon probe (`PM_FEEL_TRACE`).
    #[cfg(not(feature = "wgpu"))]
    if gpui_apple::feel::enabled() && matches!(event, PlatformInput::KeyDown(_)) {
        let t: f64 = unsafe { msg_send![native_event, timestamp] };
        gpui_apple::feel::note(t, "key");
    }
    match event {
        PlatformInput::KeyDown(key_down_event) => {
            // For certain keystrokes, macOS will first dispatch a "key equivalent" event.
            // If that event isn't handled, it will then dispatch a "key down" event. GPUI
            // makes no distinction between these two types of events, so we need to ignore
            // the "key down" event if we've already just processed its "key equivalent" version.
            if key_equivalent {
                lock.last_key_equivalent = Some(key_down_event.clone());
            } else if lock.last_key_equivalent.take().as_ref() == Some(&key_down_event) {
                return Bool::new(false);
            }

            drop(lock);

            let is_composing =
                with_input_handler(this, |input_handler| input_handler.marked_text_range())
                    .flatten()
                    .is_some();

            // If we're composing, send the key to the input handler first;
            // otherwise we only send to the input handler if we don't have a matching binding.
            // The input handler may call `do_command_by_selector` if it doesn't know how to handle
            // a key. If it does so, it will return Bool::new(true) so we won't send the key twice.
            // We also do this for non-printing keys (like arrow keys and escape) as the IME menu
            // may need them even if there is no marked text;
            // however we skip keys with control or the input handler adds control-characters to the buffer.
            // and keys with function, as the input handler swallows them.
            // and keys with platform (Cmd), so that Cmd+key events (e.g. Cmd+`) are not
            // consumed by the IME on non-QWERTY / dead-key layouts.
            // We also send printable keys to the IME first when an IME input source (e.g. Japanese,
            // Korean, Chinese) is active and the input handler accepts text input. This prevents
            // multi-stroke keybindings like `jj` from intercepting keys that the IME should compose
            // (e.g. typing 'ji' should produce 'じ', not 'jい'). If the IME doesn't handle the key,
            // it calls `doCommandBySelector:` which routes it back to keybinding matching.
            let is_ime_printable_key = !is_composing
                && key_down_event
                    .keystroke
                    .key_char
                    .as_ref()
                    .is_some_and(|key_char| key_char.chars().all(|c| !c.is_control()))
                && !key_down_event.keystroke.modifiers.control
                && !key_down_event.keystroke.modifiers.function
                && !key_down_event.keystroke.modifiers.platform
                && unsafe { is_ime_input_source_active() }
                && with_input_handler(this, |input_handler| {
                    input_handler.query_prefers_ime_for_printable_keys()
                })
                .unwrap_or(false);

            if is_composing
                || is_ime_printable_key
                || (key_down_event.keystroke.key_char.is_none()
                    && !key_down_event.keystroke.modifiers.control
                    && !key_down_event.keystroke.modifiers.function
                    && !key_down_event.keystroke.modifiers.platform)
            {
                {
                    let mut lock = window_state.as_ref().lock();
                    lock.keystroke_for_do_command = Some(key_down_event.keystroke.clone());
                    lock.do_command_handled.take();
                    drop(lock);
                }

                let handled: Bool = unsafe {
                    let input_context: ObjcId = msg_send![this, inputContext];
                    msg_send![input_context, handleEvent: native_event]
                };
                window_state.as_ref().lock().keystroke_for_do_command.take();
                if let Some(handled) = window_state.as_ref().lock().do_command_handled.take() {
                    return Bool::new(handled);
                } else if handled == Bool::new(true) {
                    return Bool::new(true);
                }

                let handled = run_callback(PlatformInput::KeyDown(key_down_event));
                return handled;
            }

            let handled = run_callback(PlatformInput::KeyDown(key_down_event.clone()));
            if handled == Bool::new(true) {
                return Bool::new(true);
            }

            if key_down_event.is_held
                && let Some(key_char) = key_down_event.keystroke.key_char.as_ref()
            {
                let handled = with_input_handler(this, |input_handler| {
                    if !input_handler.apple_press_and_hold_enabled() {
                        input_handler.replace_text_in_range(None, key_char);
                        return Bool::new(true);
                    }
                    Bool::new(false)
                });
                if handled == Some(Bool::new(true)) {
                    return Bool::new(true);
                }
            }

            // Don't send key equivalents to the input handler if there are key modifiers other
            // than Function key, or macOS shortcuts like cmd-` will stop working.
            if key_equivalent && key_down_event.keystroke.modifiers != Modifiers::function() {
                return Bool::new(false);
            }

            unsafe {
                let input_context: ObjcId = msg_send![this, inputContext];
                msg_send![input_context, handleEvent: native_event]
            }
        }

        PlatformInput::KeyUp(_) => {
            drop(lock);
            run_callback(event)
        }

        _ => Bool::new(false),
    }
}

unsafe extern "C" fn handle_view_event(this: &Objc2Object, _: Sel, native_event: ObjcId) {
    let window_state = unsafe { get_window_state(this) };
    let weak_window_state = Arc::downgrade(&window_state);
    let mut lock = window_state.as_ref().lock();
    let was_idle = lock.idle;
    let window_height = lock.content_size().height;
    let native_event_type = unsafe { native_event.eventType() };
    match native_event_type {
        NSEventType::LeftMouseDown => {
            // AppKit owns `native_event` for the callback; retain it so the drag session can still
            // be started later, once the pointer leaves the window.
            lock.last_left_mouse_down_event =
                unsafe { Retained::retain(native_event.cast::<Objc2Object>()) };
        }
        NSEventType::LeftMouseUp => {
            lock.last_left_mouse_down_event = None;
        }
        _ => {}
    }
    let mut event = unsafe { platform_input_from_native(native_event.cast(), Some(window_height)) };
    if let Some(event) = event.as_mut() {
        offset_position(event, lock.view_offset());
    }

    if let Some(mut event) = event {
        // AppKit unhides the cursor on the next mouse movement; mirror that here.
        if matches!(
            event,
            PlatformInput::MouseMove(_)
                | PlatformInput::MouseDown(_)
                | PlatformInput::MouseUp(_)
                | PlatformInput::MousePressure(_)
                | PlatformInput::MouseExited(_)
                | PlatformInput::ScrollWheel(_)
                | PlatformInput::Pinch(_)
        ) {
            lock.cursor_visible.store(true, Ordering::Relaxed);
        }
        // Powermove P-FEEL-OBSERVE: drags and scrolls for frame telemetry.
        #[cfg(not(feature = "wgpu"))]
        if gpui_apple::feel::observing() {
            match &event {
                PlatformInput::MouseMove(m) if m.pressed_button.is_some() => {
                    gpui_apple::feel::observed_input(1)
                }
                PlatformInput::ScrollWheel(_) | PlatformInput::Pinch(_) => {
                    gpui_apple::feel::observed_input(2)
                }
                _ => {}
            }
        }
        // Powermove P-FEEL: input-to-photon probe (`PM_FEEL_TRACE`).
        #[cfg(not(feature = "wgpu"))]
        if gpui_apple::feel::enabled() {
            let kind = match &event {
                PlatformInput::MouseDown(_) => "down",
                PlatformInput::MouseUp(_) => "up",
                PlatformInput::MouseMove(m) if m.pressed_button.is_some() => "drag",
                PlatformInput::ScrollWheel(_) => "scroll",
                PlatformInput::Pinch(_) => "pinch",
                _ => "",
            };
            if !kind.is_empty() {
                let t: f64 = unsafe { msg_send![native_event, timestamp] };
                gpui_apple::feel::note(t, kind);
            }
        }

        match &mut event {
            PlatformInput::MouseDown(
                event @ MouseDownEvent {
                    button: MouseButton::Left,
                    modifiers: Modifiers { control: true, .. },
                    ..
                },
            ) => {
                // On mac, a ctrl-left click should be handled as a right click.
                *event = MouseDownEvent {
                    button: MouseButton::Right,
                    modifiers: Modifiers {
                        control: false,
                        ..event.modifiers
                    },
                    click_count: 1,
                    ..*event
                };
            }

            // Handles focusing click.
            PlatformInput::MouseDown(
                event @ MouseDownEvent {
                    button: MouseButton::Left,
                    ..
                },
            ) if (lock.first_mouse) => {
                *event = MouseDownEvent {
                    first_mouse: true,
                    ..*event
                };
                lock.first_mouse = false;
            }

            // Because we map a ctrl-left_down to a right_down -> right_up let's ignore
            // the ctrl-left_up to avoid having a mismatch in button down/up events if the
            // user is still holding ctrl when releasing the left mouse button
            PlatformInput::MouseUp(
                event @ MouseUpEvent {
                    button: MouseButton::Left,
                    modifiers: Modifiers { control: true, .. },
                    ..
                },
            ) => {
                *event = MouseUpEvent {
                    button: MouseButton::Right,
                    modifiers: Modifiers {
                        control: false,
                        ..event.modifiers
                    },
                    click_count: 1,
                    ..*event
                };
            }

            _ => {}
        };

        match &event {
            PlatformInput::MouseDown(_) => {
                drop(lock);
                unsafe {
                    let input_context: ObjcId = msg_send![this, inputContext];
                    let _: Bool = msg_send![input_context, handleEvent: native_event];
                }
                lock = window_state.as_ref().lock();
            }
            PlatformInput::MouseMove(
                event @ MouseMoveEvent {
                    pressed_button: Some(_),
                    ..
                },
            ) => {
                // Synthetic drag is used for selecting long buffer contents while buffer is being scrolled.
                // External file drag and drop is able to emit its own synthetic mouse events which will conflict
                // with these ones.
                if !lock.external_files_dragged {
                    lock.synthetic_drag_counter += 1;
                    let executor = lock.foreground_executor.clone();
                    executor
                        .spawn(synthetic_drag(
                            weak_window_state,
                            lock.synthetic_drag_counter,
                            event.clone(),
                            lock.background_executor.clone(),
                        ))
                        .detach();
                }
            }

            PlatformInput::MouseUp(MouseUpEvent { .. }) => {
                lock.synthetic_drag_counter += 1;
            }

            PlatformInput::ModifiersChanged(ModifiersChangedEvent {
                modifiers,
                capslock,
            }) => {
                // Only raise modifiers changed event when they have actually changed
                if let Some(PlatformInput::ModifiersChanged(ModifiersChangedEvent {
                    modifiers: prev_modifiers,
                    capslock: prev_capslock,
                })) = &lock.previous_modifiers_changed_event
                    && prev_modifiers == modifiers
                    && prev_capslock == capslock
                {
                    return;
                }

                lock.previous_modifiers_changed_event = Some(event.clone());
            }

            _ => {}
        }

        if let Some(mut callback) = lock.event_callback.take() {
            drop(lock);
            callback(event);
            window_state.lock().event_callback = Some(callback);
        }
        wake_frame(this, &window_state, was_idle);
    }
}

/// Powermove P-IDLE-WAKE: an input that wakes an idle window (its link
/// paused, PM-407) draws its frame now rather than when the restarted link
/// first steps, a refresh or more later (PM-310). Only from idle: a running
/// link is the one source of frames, as two sources pace unevenly.
/// `PM_GPUI_IDLE_WAKE=0` waits for the link (a measurement).
fn wake_frame(view: &Objc2Object, window_state: &Arc<Mutex<MacWindowState>>, was_idle: bool) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let on = *ON.get_or_init(|| std::env::var_os("PM_GPUI_IDLE_WAKE").is_none_or(|v| v != "0"));
    if on && was_idle && window_state.lock().frame_requested {
        step(view as *const Objc2Object as *mut c_void);
    }
}

unsafe extern "C" fn window_did_change_occlusion_state(this: &Objc2Object, _: Sel, _: ObjcId) {
    let window_state = unsafe { get_window_state(this) };
    let lock = &mut *window_state.lock();
    unsafe {
        if lock
            .native_window
            .occlusionState()
            .contains(NSWindowOcclusionState::Visible)
        {
            lock.move_traffic_light();
            lock.request_surface_frame();
        } else if !draws_occluded(lock.native_window) {
            lock.stop_display_link();
        }
    }
}

/// Powermove: development builds may keep drawing covered windows
/// (`PM_NATIVE_DRAW_OCCLUDED=1`, the app's `--draw-occluded`) so background
/// review checks see live frames without raising anything. Release builds
/// always pause an occluded window's display link.
fn draws_occluded(window: ObjcId) -> bool {
    // Held windows work unseen behind the first run (the Agent captures them).
    !HELD.lock().map(|h| h.is_empty()).unwrap_or(true)
        || UNSEEN.lock().is_ok_and(|w| w.contains(&(window as usize)))
        || cfg!(debug_assertions) && std::env::var_os("PM_NATIVE_DRAW_OCCLUDED").is_some()
}

unsafe extern "C" fn window_did_resize(this: &Objc2Object, _: Sel, _: ObjcId) {
    let window_state = unsafe { get_window_state(this) };
    let mut lock = window_state.as_ref().lock();
    lock.move_traffic_light();
    lock.request_surface_frame();
}

unsafe extern "C" fn window_will_enter_fullscreen(this: &Objc2Object, _: Sel, _: ObjcId) {
    let window_state = unsafe { get_window_state(this) };
    let mut lock = window_state.as_ref().lock();
    lock.fullscreen_restore_bounds = lock.bounds();
    lock.restore_traffic_light();

    // Powermove: macOS 26 is the minimum (the upstream check was for 15.3).
    unsafe {
        lock.native_window
            .setTitlebarAppearsTransparent_(Bool::new(false));
    }
}

unsafe extern "C" fn window_will_exit_fullscreen(this: &Objc2Object, _: Sel, _: ObjcId) {
    let window_state = unsafe { get_window_state(this) };
    let lock = window_state.as_ref().lock();

    if lock.transparent_titlebar {
        unsafe {
            lock.native_window
                .setTitlebarAppearsTransparent_(Bool::new(true));
        }
    }
}

unsafe extern "C" fn window_did_exit_fullscreen(this: &Objc2Object, _: Sel, _: ObjcId) {
    // SAFETY: This method is registered only on GPUI window classes, which initialize
    // WINDOW_STATE_IVAR with an Arc<Mutex<MacWindowState>> during window creation.
    let window_state = unsafe { get_window_state(this) };
    window_state.as_ref().lock().move_traffic_light();
}

unsafe extern "C" fn window_did_move(this: &Objc2Object, _: Sel, _: ObjcId) {
    let window_state = unsafe { get_window_state(this) };
    let mut lock = window_state.as_ref().lock();
    if let Some(mut callback) = lock.moved_callback.take() {
        drop(lock);
        callback();
        window_state.lock().moved_callback = Some(callback);
    }
}

// Update the window scale factor and drawable size, and call the resize callback if any.
fn update_window_scale_factor(window_state: &Arc<Mutex<MacWindowState>>) {
    let mut lock = window_state.as_ref().lock();
    let scale_factor = lock.scale_factor();
    let size = lock.content_size();
    let drawable_size = size.to_device_pixels(scale_factor);
    if let Some(layer) = lock.renderer.layer() {
        unsafe {
            let _: () = msg_send![
                layer.as_ptr() as ObjcId,
                setContentsScale: scale_factor as f64
            ];
        }
    }

    lock.renderer.update_drawable_size(drawable_size);
    lock.request_surface_frame();
    #[cfg(not(feature = "wgpu"))]
    if lock.direct_moved.is_some()
        && let Some(source) = lock.direct_source.as_mut()
    {
        source.resized();
    }

    if let Some(mut callback) = lock.resize_callback.take() {
        let content_size = lock.content_size();
        let scale_factor = lock.scale_factor();
        drop(lock);
        callback(content_size, scale_factor);
        window_state.as_ref().lock().resize_callback = Some(callback);
    };
}

unsafe extern "C" fn window_did_change_screen(this: &Objc2Object, _: Sel, _: ObjcId) {
    let window_state = unsafe { get_window_state(this) };
    let mut lock = window_state.as_ref().lock();
    lock.start_display_link();
    drop(lock);
    update_window_scale_factor(&window_state);
}

unsafe extern "C" fn window_did_change_key_status(this: &Objc2Object, selector: Sel, _: ObjcId) {
    let window_state = unsafe { get_window_state(this) };
    let lock = window_state.lock();
    let is_active = unsafe { lock.native_window.isKeyWindow() == Bool::new(true) };

    // AppKit also unhides the cursor on activation changes, so mirror that here.
    lock.cursor_visible.store(true, Ordering::Relaxed);

    // When opening a pop-up while the application isn't active, Cocoa sends a spurious
    // `windowDidBecomeKey` message to the previous key window even though that window
    // isn't actually key. This causes a bug if the application is later activated while
    // the pop-up is still open, making it impossible to activate the previous key window
    // even if the pop-up gets closed. The only way to activate it again is to de-activate
    // the app and re-activate it, which is a pretty bad UX.
    // The following code detects the spurious event and invokes `resignKeyWindow`:
    // in theory, we're not supposed to invoke this method manually but it balances out
    // the spurious `becomeKeyWindow` event and helps us work around that bug.
    if selector == sel!(windowDidBecomeKey:) && !is_active {
        let native_window = lock.native_window;
        drop(lock);
        unsafe {
            let _: () = msg_send![native_window, resignKeyWindow];
        }
        return;
    }

    let executor = lock.foreground_executor.clone();
    drop(lock);

    let a11y_events = {
        let mut lock = window_state.lock();
        lock.accesskit_adapter
            .as_mut()
            .and_then(|adapter| adapter.update_view_focus_state(is_active))
    };
    if let Some(events) = a11y_events {
        events.raise();
    }

    // When a window becomes active, trigger an immediate synchronous frame request to prevent
    // tab flicker when switching between windows in native tabs mode.
    //
    // This is only done on subsequent activations (not the first) to ensure the initial focus
    // path is properly established. Without this guard, the focus state would remain unset until
    // the first mouse click, causing keybindings to be non-functional.
    if selector == sel!(windowDidBecomeKey:) && is_active {
        let window_state = unsafe { get_window_state(this) };
        let mut lock = window_state.lock();

        if lock.activated_least_once {
            if let Some(mut callback) = lock.request_frame_callback.take() {
                lock.renderer.set_presents_with_transaction(true);
                lock.sync_present_requested = true;
                lock.release_display_link_for_sync_present();
                let request = lock.next_frame_request();
                drop(lock);
                callback(request);

                let mut lock = window_state.lock();
                lock.request_frame_callback = Some(callback);
                #[cfg(not(feature = "wgpu"))]
                let direct = lock.direct_moved.is_some();
                #[cfg(feature = "wgpu")]
                let direct = false;
                lock.renderer.set_presents_with_transaction(direct);
                lock.sync_present_requested = false;
                lock.start_display_link();
            }
        } else {
            lock.activated_least_once = true;
        }
    }

    executor
        .spawn(async move {
            let mut lock = window_state.as_ref().lock();
            if is_active {
                lock.move_traffic_light();
            }

            if let Some(mut callback) = lock.activate_callback.take() {
                drop(lock);
                callback(is_active);
                window_state.lock().activate_callback = Some(callback);
            };
        })
        .detach();
}

unsafe extern "C" fn window_should_close(this: &Objc2Object, _: Sel, _: ObjcId) -> Bool {
    let window_state = unsafe { get_window_state(this) };
    let mut lock = window_state.as_ref().lock();
    if let Some(mut callback) = lock.should_close_callback.take() {
        drop(lock);
        let should_close = callback();
        window_state.lock().should_close_callback = Some(callback);
        Bool::new(should_close)
    } else {
        Bool::new(true)
    }
}

unsafe extern "C" fn close_window(this: &Objc2Object, _: Sel) {
    unsafe {
        let (close_callback, simple_fullscreen_state) = {
            let window_state = get_window_state(this);
            let mut lock = window_state.as_ref().lock();
            lock.closed.store(true, Ordering::Release);
            lock.drop_transfers.clear();
            (
                lock.close_callback.take(),
                lock.simple_fullscreen_state.take(),
            )
        };

        if simple_fullscreen_state.is_some() {
            pop_simple_fullscreen_presentation_options();
        }

        if let Some(callback) = close_callback {
            callback();
        }

        let _: () = msg_send![super(this, class!(NSWindow)), close];
    }
}

unsafe extern "C" fn make_backing_layer(this: &Objc2Object, _: Sel) -> ObjcId {
    let window_state = unsafe { get_window_state(this) };
    let window_state = window_state.as_ref().lock();
    window_state.renderer.layer_ptr() as ObjcId
}

unsafe extern "C" fn view_did_change_backing_properties(this: &Objc2Object, _: Sel) {
    let window_state = unsafe { get_window_state(this) };
    update_window_scale_factor(&window_state);
}

unsafe extern "C" fn set_frame_size(this: &Objc2Object, _: Sel, size: NSSize) {
    fn convert(value: NSSize) -> Size<Pixels> {
        Size {
            width: px(value.width as f32),
            height: px(value.height as f32),
        }
    }

    let old_size = unsafe {
        let old_frame: Objc2NSRect = msg_send![this, frame];
        convert(old_frame.size)
    };
    unsafe {
        let _: () = msg_send![super(this, class!(NSView)), setFrameSize: size];
    }

    // `initWithFrame:` may dispatch here before `windowState` is installed. Superclass
    // initialization is complete at this point, but there is no renderer to resize yet.
    let Some(window_state) = (unsafe { initialized_window_state(this) }) else {
        return;
    };
    let mut lock = window_state.as_ref().lock();
    let new_size = convert(size);
    if old_size == new_size {
        return;
    }

    let scale_factor = lock.scale_factor();
    let drawable_size = new_size.to_device_pixels(scale_factor);
    lock.renderer.update_drawable_size(drawable_size);
    lock.request_surface_frame();
    #[cfg(not(feature = "wgpu"))]
    if lock.direct_moved.is_some()
        && let Some(source) = lock.direct_source.as_mut()
    {
        source.resized();
    }

    if let Some(mut callback) = lock.resize_callback.take() {
        let content_size = lock.content_size();
        let scale_factor = lock.scale_factor();
        drop(lock);
        callback(content_size, scale_factor);
        window_state.lock().resize_callback = Some(callback);
    };
}

unsafe extern "C" fn display_layer(this: &Objc2Object, _: Sel, _: ObjcId) {
    let window_state = unsafe { get_window_state(this) };
    let mut lock = window_state.lock();
    if let Some(mut callback) = lock.request_frame_callback.take() {
        lock.renderer.set_presents_with_transaction(true);
        lock.sync_present_requested = true;
        lock.release_display_link_for_sync_present();
        let request = lock.next_frame_request();
        drop(lock);
        {
            // Inside CA's commit: hosted views join and leave the window
            // after it (P-NO-HIERARCHY-IN-DISPLAY, GitHub #272).
            let _pass = crate::hierarchy::DisplayPass::enter();
            callback(request);
        }

        let mut lock = window_state.lock();
        lock.request_frame_callback = Some(callback);
        #[cfg(not(feature = "wgpu"))]
        let direct = lock.direct_moved.is_some();
        #[cfg(feature = "wgpu")]
        let direct = false;
        lock.renderer.set_presents_with_transaction(direct);
        lock.sync_present_requested = false;
        lock.start_display_link();
    }
}

unsafe extern "C" fn metal_display_link_step(
    view: &Objc2Object,
    _: Sel,
    _: &Objc2Object,
    update: &Objc2Object,
) {
    #[cfg(not(feature = "wgpu"))]
    unsafe {
        let state = get_window_state(view);
        let deadline: f64 = msg_send![update, targetTimestamp];
        if !crate::composition::has_frame_budget(
            objc2_quartz_core::CACurrentMediaTime(),
            deadline,
            state.lock().frame_budget_seconds,
        ) {
            if std::env::var_os("PM_FRAME_PACING").is_some() {
                println!("PM_GPUI_SKIP_DEADLINE");
            }
            return;
        }
        let drawable: *mut Objc2Object = msg_send![update, drawable];
        let drawable = metal::MetalDrawableRef::from_ptr(drawable.cast()).to_owned();
        state
            .lock()
            .renderer
            .set_display_link_drawable(Some(drawable));
        let target: f64 = msg_send![update, targetPresentationTimestamp];
        gpui_apple::feel::set_target(target);
        if std::env::var_os("PM_FRAME_PACING").is_some() {
            let deadline: f64 = msg_send![update, targetTimestamp];
            println!(
                "PM_GPUI_TARGET {target:.9} deadline_lead_ms={:.6}",
                (deadline - objc2_quartz_core::CACurrentMediaTime()) * 1000.
            );
        }
        step(view as *const _ as *mut c_void);
        state.lock().renderer.set_display_link_drawable(None);
    }
}

unsafe extern "C" fn ca_display_link_step(view: &Objc2Object, _: Sel, link: &Objc2Object) {
    unsafe {
        let target: f64 = msg_send![link, targetTimestamp];
        if std::env::var_os("PM_FRAME_PACING").is_some() {
            println!("PM_GPUI_TARGET {target:.9}");
        }
        step(view as *const _ as *mut c_void);
    }
}

extern "C" fn step(view: *mut c_void) {
    objc2::rc::autoreleasepool(|_| unsafe {
        let view = view as ObjcId;
        let window_state = get_window_state(&*view);
        let mut lock = window_state.lock();

        // Dirty views and animations mark demand through frame_waker while
        // GPUI serves this frame. Keep a running animation's link uninterrupted.
        if let Some(mut callback) = lock.request_frame_callback.take() {
            // A nested tick with no callback must not erase the outer
            // frame's demand and let it pause with work still outstanding.
            lock.frame_requested = false;
            let request = lock.next_frame_request();
            drop(lock);
            gpui_apple::feel::set_frame_start();
            callback(request);
            let mut lock = window_state.lock();
            lock.request_frame_callback = Some(callback);
            // Device recovery can demand a forced retry during presentation.
            if lock.force_render_pending || lock.present_pending {
                lock.start_display_link();
            }
            // Only pause once GPUI has finished and no next frame was asked
            // for. The legacy CV source has different callback threading.
            if !lock.frame_requested {
                if let Some(link) = &lock.ca_display_link {
                    let _: () = msg_send![&**link, setPaused: true];
                    lock.idle = true;
                    // Preserve the existing delayed GPU-target release without
                    // keeping a display link alive to check its deadline.
                    #[cfg(not(feature = "wgpu"))]
                    {
                        let weak = Arc::downgrade(&window_state);
                        let timer = lock.background_executor.timer(IDLE_TARGETS);
                        lock.idle_cleanup = Some(lock.foreground_executor.spawn(async move {
                            timer.await;
                            if let Some(state) = weak.upgrade() {
                                if state.lock().renderer.release_idle_targets(IDLE_TARGETS) {
                                    unsafe extern "C" {
                                        fn malloc_zone_pressure_relief(
                                            zone: *mut std::ffi::c_void,
                                            goal: usize,
                                        ) -> usize;
                                    }
                                    malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
                                }
                            }
                        }));
                    }
                }
            }
            // Release intermediates when a continuing animation has left
            // them unused. A fully idle window no longer ticks this callback.
            #[cfg(not(feature = "wgpu"))]
            lock.renderer.release_idle_targets(IDLE_TARGETS);
            #[cfg(not(feature = "wgpu"))]
            lock.leave_direct();
        }
    });
}

/// How long a window draws nothing before its intermediates go.
#[cfg(not(feature = "wgpu"))]
const IDLE_TARGETS: std::time::Duration = std::time::Duration::from_secs(3);

unsafe extern "C" fn valid_attributes_for_marked_text(_: &Objc2Object, _: Sel) -> ObjcId {
    unsafe { msg_send![class!(NSArray), array] }
}

unsafe extern "C" fn has_marked_text(this: &Objc2Object, _: Sel) -> Bool {
    let has_marked_text_result =
        with_input_handler(this, |input_handler| input_handler.marked_text_range()).flatten();

    Bool::new(has_marked_text_result.is_some())
}

unsafe extern "C" fn marked_range(this: &Objc2Object, _: Sel) -> NSRange {
    let marked_range_result =
        with_input_handler(this, |input_handler| input_handler.marked_text_range()).flatten();

    marked_range_result.map_or(invalid_ns_range(), |range| range.into())
}

unsafe extern "C" fn selected_range(this: &Objc2Object, _: Sel) -> NSRange {
    let selected_range_result = with_input_handler(this, |input_handler| {
        input_handler.selected_text_range(false)
    })
    .flatten();

    selected_range_result.map_or(invalid_ns_range(), |selection| selection.range.into())
}

unsafe extern "C" fn first_rect_for_character_range(
    this: &Objc2Object,
    _: Sel,
    range: NSRange,
    actual_range: NSRangePointer,
) -> Objc2NSRect {
    if !actual_range.is_null() {
        unsafe { actual_range.write(range) };
    }
    let frame = get_frame(this);
    with_input_handler(this, |input_handler| {
        input_handler.bounds_for_range(range.to_range_option()?)
    })
    .flatten()
    .map_or(
        Objc2NSRect::new(Objc2NSPoint::new(0., 0.), NSSize::new(0., 0.)),
        |bounds| {
            Objc2NSRect::new(
                Objc2NSPoint::new(
                    frame.origin.x + bounds.origin.x.as_f32() as f64,
                    frame.origin.y + frame.size.height
                        - bounds.origin.y.as_f32() as f64
                        - bounds.size.height.as_f32() as f64,
                ),
                NSSize::new(
                    bounds.size.width.as_f32() as f64,
                    bounds.size.height.as_f32() as f64,
                ),
            )
        },
    )
}

fn get_frame(this: &Objc2Object) -> Objc2NSRect {
    unsafe {
        let state = get_window_state(this);
        let lock = state.lock();
        let mut frame: Objc2NSRect = msg_send![lock.native_window, frame];
        let content_layout_rect: Objc2NSRect = msg_send![lock.native_window, contentLayoutRect];
        let style_mask: NSWindowStyleMask = msg_send![lock.native_window, styleMask];
        if !style_mask.contains(NSWindowStyleMask::FullSizeContentView) {
            frame.origin.y -= frame.size.height - content_layout_rect.size.height;
        }
        frame
    }
}

unsafe extern "C" fn insert_text(
    this: &Objc2Object,
    _: Sel,
    text: ObjcId,
    replacement_range: NSRange,
) {
    unsafe {
        let is_attributed_string: Bool = msg_send![text, isKindOfClass: class!(NSAttributedString)];
        let text: ObjcId = if is_attributed_string == Bool::new(true) {
            msg_send![text, string]
        } else {
            text
        };

        let text = objc_string(text);
        let replacement_range = replacement_range.to_range_option();
        with_input_handler(this, |input_handler| {
            input_handler.replace_text_in_range(replacement_range, &text)
        });
    }
}

unsafe extern "C" fn set_marked_text(
    this: &Objc2Object,
    _: Sel,
    text: ObjcId,
    selected_range: NSRange,
    replacement_range: NSRange,
) {
    unsafe {
        let is_attributed_string: Bool = msg_send![text, isKindOfClass: class!(NSAttributedString)];
        let text: ObjcId = if is_attributed_string == Bool::new(true) {
            msg_send![text, string]
        } else {
            text
        };
        let selected_range = selected_range.to_range_option();
        let replacement_range = replacement_range.to_range_option();
        let text = objc_string(text);
        with_input_handler(this, |input_handler| {
            input_handler.replace_and_mark_text_in_range(replacement_range, &text, selected_range)
        });
    }
}
unsafe extern "C" fn unmark_text(this: &Objc2Object, _: Sel) {
    with_input_handler(this, |input_handler| input_handler.unmark_text());
}

unsafe extern "C" fn attributed_substring_for_proposed_range(
    this: &Objc2Object,
    _: Sel,
    range: NSRange,
    actual_range: NSRangePointer,
) -> ObjcId {
    with_input_handler(this, |input_handler| {
        let range = range.to_range_option()?;
        if range.is_empty() {
            return None;
        }
        let mut adjusted: Option<Range<usize>> = None;

        let selected_text = input_handler.text_for_range(range.clone(), &mut adjusted)?;
        if !actual_range.is_null() {
            let actual_range_value = adjusted.as_ref().unwrap_or(&range);
            unsafe { actual_range.write(NSRange::from(actual_range_value.clone())) };
        }
        unsafe {
            let string: ObjcId = msg_send![class!(NSAttributedString), alloc];
            let selected_text = ns_string(&selected_text);
            let string: ObjcId = msg_send![string, initWithString: &*selected_text];
            Some(string)
        }
    })
    .flatten()
    .unwrap_or(NIL)
}

// We ignore which selector it asks us to do because the user may have
// bound the shortcut to something else.
unsafe extern "C" fn do_command_by_selector(this: &Objc2Object, _: Sel, _: Sel) {
    let state = unsafe { get_window_state(this) };
    let mut lock = state.as_ref().lock();
    let keystroke = lock.keystroke_for_do_command.take();
    let mut event_callback = lock.event_callback.take();
    drop(lock);

    if let Some((keystroke, callback)) = keystroke.zip(event_callback.as_mut()) {
        let handled = (callback)(PlatformInput::KeyDown(KeyDownEvent {
            keystroke,
            is_held: false,
            prefer_character_input: false,
        }));
        state.as_ref().lock().do_command_handled = Some(!handled.propagate);
    }

    state.as_ref().lock().event_callback = event_callback;
}

unsafe extern "C" fn view_did_change_effective_appearance(this: &Objc2Object, _: Sel) {
    unsafe {
        let state = get_window_state(this);
        let appearance_changed_callback = {
            let mut lock = state.as_ref().lock();
            lock.appearance_changed_callback.take()
        };

        if let Some(mut callback) = appearance_changed_callback {
            callback();
            state.lock().appearance_changed_callback = Some(callback);
        }

        // AppKit can relayout the standard traffic light buttons as part of
        // applying a new appearance, so reapply GPUI's custom position.
        state.lock().move_traffic_light();
    }
}

unsafe extern "C" fn accepts_first_mouse(this: &Objc2Object, _: Sel, _: ObjcId) -> Bool {
    let window_state = unsafe { get_window_state(this) };
    let mut lock = window_state.as_ref().lock();
    lock.first_mouse = true;
    Bool::new(true)
}

// Reports which region of the view AppKit should treat as app-owned titlebar content
// (rather than a system-owned window-move region). When `app_owns_titlebar_drag` is
// true, we claim the entire view so AppKit neither drags the window from the titlebar
// nor waits to disambiguate double-clicks before delivering titlebar clicks (the macOS
// 27 delay); such windows implement dragging themselves via [`Window::start_window_move`].
// Otherwise we return an empty rect so AppKit's native titlebar dragging keeps working.
// This is independent of `NSWindow.isMovable`, so the Window-menu tiling items stay
// enabled regardless.
unsafe extern "C" fn opaque_rect_for_window_move_when_in_titlebar(
    this: &Objc2Object,
    _: Sel,
) -> Objc2NSRect {
    let zero_rect = Objc2NSRect::new(Objc2NSPoint::new(0., 0.), NSSize::new(0., 0.));
    let window_state = unsafe { get_window_state(this) };
    let app_owns_titlebar_drag = window_state.as_ref().lock().app_owns_titlebar_drag;
    if app_owns_titlebar_drag {
        unsafe { msg_send![this, bounds] }
    } else {
        zero_rect
    }
}

unsafe extern "C" fn character_index_for_point(
    this: &Objc2Object,
    _: Sel,
    position: Objc2NSPoint,
) -> u64 {
    let position = screen_point_to_gpui_point(this, position);
    with_input_handler(this, |input_handler| {
        input_handler.character_index_for_point(position)
    })
    .flatten()
    .map(|index| index as u64)
    .unwrap_or(NSNotFound as u64)
}

fn screen_point_to_gpui_point(this: &Objc2Object, position: Objc2NSPoint) -> Point<Pixels> {
    let frame = get_frame(this);
    let window_x = position.x - frame.origin.x;
    let window_y = frame.size.height - (position.y - frame.origin.y);

    point(px(window_x as f32), px(window_y as f32))
}

/// `this` is the window, or its drawing view (which takes drags too).
fn is_drag_from_this_window(this: &Objc2Object, dragging_info: ObjcId) -> bool {
    let source: ObjcId = unsafe { msg_send![dragging_info, draggingSource] };
    if std::ptr::eq(source as *const Objc2Object, this as *const Objc2Object) {
        return true;
    }
    let is_view: bool = unsafe { msg_send![this, isKindOfClass: class!(NSView)] };
    if !is_view {
        return false;
    }
    let window: ObjcId = unsafe { msg_send![this, window] };
    !window.is_null() && std::ptr::eq(source as *const Objc2Object, window as *const Objc2Object)
}

/// A window with a sheet takes no drops: the sheet is modal to it.
/// `this` is the window, or its drawing view.
fn covered_by_sheet(this: &Objc2Object) -> bool {
    let is_view: bool = unsafe { msg_send![this, isKindOfClass: class!(NSView)] };
    let window: ObjcId = if is_view {
        unsafe { msg_send![this, window] }
    } else {
        this as *const Objc2Object as ObjcId
    };
    if window.is_null() {
        return false;
    }
    let sheet: ObjcId = unsafe { msg_send![window, attachedSheet] };
    !sheet.is_null()
}

fn current_modifiers() -> Modifiers {
    let flags: NSEventModifierFlags = unsafe { msg_send![class!(NSEvent), modifierFlags] };
    Modifiers {
        control: flags.contains(NSEventModifierFlags::Control),
        alt: flags.contains(NSEventModifierFlags::Option),
        shift: flags.contains(NSEventModifierFlags::Shift),
        platform: flags.contains(NSEventModifierFlags::Command),
        function: flags.contains(NSEventModifierFlags::Function),
    }
}

fn drag_operation(this: &Objc2Object, dragging_info: ObjcId) -> NSDragOperation {
    if is_drag_from_this_window(this, dragging_info) {
        NSDragOperationMove
    } else {
        NSDragOperationCopy
    }
}

unsafe extern "C" fn dragging_entered(
    this: &Objc2Object,
    _: Sel,
    dragging_info: ObjcId,
) -> NSDragOperation {
    if covered_by_sheet(this) {
        return NSDragOperationNone;
    }
    let window_state = unsafe { get_window_state(this) };
    let storage = {
        let mut state = window_state.lock();
        state.classified_drop = true;
        state.drop_storage.clone()
    };
    let pasteboard: Option<Retained<NSPasteboard>> =
        unsafe { msg_send![dragging_info, draggingPasteboard] };
    let Some(source) = pasteboard.and_then(|board| DropSource::read(&board, storage.is_some()))
    else {
        return NSDragOperationNone;
    };
    if let Some(storage) = &storage {
        storage.prepare(&source);
    }
    let background = window_state.lock().background_executor.clone();
    if let Some(probe) = source.probe_urls(&background) {
        probe.detach();
    }
    let position = drag_event_position(&window_state, dragging_info);
    let paths = source.hover_paths();
    if send_file_drop_event(
        window_state.clone(),
        FileDropEvent::Entered { position, paths },
    ) {
        window_state.lock().incoming_drop = Some(source);
        drag_operation(this, dragging_info)
    } else {
        NSDragOperationNone
    }
}

unsafe extern "C" fn dragging_updated(
    this: &Objc2Object,
    selector: Sel,
    dragging_info: ObjcId,
) -> NSDragOperation {
    let window_state = unsafe { get_window_state(this) };
    if covered_by_sheet(this) {
        exit_file_drop(window_state);
        return NSDragOperationNone;
    }
    {
        let state = window_state.lock();
        if state.classified_drop && state.incoming_drop.is_none() {
            return NSDragOperationNone;
        }
        if !state.classified_drop {
            // A sheet can dismiss while the drag is still over this window.
            drop(state);
            return unsafe { dragging_entered(this, selector, dragging_info) };
        }
    }
    let position = drag_event_position(&window_state, dragging_info);
    if send_file_drop_event(window_state, FileDropEvent::Pending { position }) {
        drag_operation(this, dragging_info)
    } else {
        NSDragOperationNone
    }
}

fn exit_file_drop(window_state: Arc<Mutex<MacWindowState>>) {
    let was_dragging = {
        let mut state = window_state.lock();
        state.classified_drop = false;
        state.incoming_drop.take().is_some()
    };
    if was_dragging {
        send_file_drop_event(window_state, FileDropEvent::Exited);
    }
}

unsafe extern "C" fn dragging_exited(this: &Objc2Object, _: Sel, _: ObjcId) {
    exit_file_drop(unsafe { get_window_state(this) });
}

unsafe extern "C" fn perform_drag_operation(
    this: &Objc2Object,
    _: Sel,
    dragging_info: ObjcId,
) -> Bool {
    let window_state = unsafe { get_window_state(this) };
    if covered_by_sheet(this) {
        exit_file_drop(window_state);
        return Bool::NO;
    }
    let position = drag_event_position(&window_state, dragging_info);
    let (source, storage, foreground, background) = {
        let mut state = window_state.lock();
        (
            state.incoming_drop.take(),
            state.drop_storage.clone(),
            state.foreground_executor.clone(),
            state.background_executor.clone(),
        )
    };
    let Some(source) = source else {
        return Bool::NO;
    };
    match source.into_paths() {
        Ok(_) => {
            let submitted =
                send_file_drop_event(window_state.clone(), FileDropEvent::Submit { position });
            send_file_drop_event(window_state, FileDropEvent::Exited);
            Bool::new(submitted)
        }
        Err(source) => {
            // The start event records the document at release. If AppKit
            // nested a new drag inside an input callback, it cannot start here.
            if !send_file_drop_event(window_state.clone(), FileDropEvent::Exited) {
                return Bool::NO;
            }
            let pasteboard: Option<Retained<NSPasteboard>> =
                unsafe { msg_send![dragging_info, draggingPasteboard] };
            let Some(pending) = storage
                .zip(pasteboard)
                .and_then(|(storage, board)| storage.begin(source, &board))
            else {
                return Bool::NO;
            };
            let (cancel, closed) = oneshot::channel();
            let id = {
                let mut state = window_state.lock();
                state.drop_sequence += 1;
                let id = state.drop_sequence;
                state.drop_transfers.insert(id, cancel);
                id
            };
            send_file_drop_event(window_state.clone(), FileDropEvent::Receiving { id });
            let window_state = Arc::downgrade(&window_state);
            let modifiers = current_modifiers();
            foreground
                .spawn(async move {
                    let receive = pending.finish(&background);
                    let received = match futures::future::select(Box::pin(receive), closed).await {
                        futures::future::Either::Left((received, _)) => received,
                        futures::future::Either::Right(_) => None,
                    };
                    deliver_file_drop(&window_state, &background, || match &received {
                        Some(files) => FileDropEvent::Received {
                            id,
                            position,
                            modifiers,
                            paths: files.paths().clone(),
                        },
                        None => FileDropEvent::ReceiveFailed { id },
                    })
                    .await;
                    if let Some(state) = window_state.upgrade() {
                        state.lock().drop_transfers.remove(&id);
                    }
                    // The host can retain its own lease during dispatch. A
                    // listener consuming the event does not own the files.
                    drop(received);
                })
                .detach();
            Bool::YES
        }
    }
}

async fn deliver_file_drop(
    window: &Weak<Mutex<MacWindowState>>,
    background: &BackgroundExecutor,
    event: impl Fn() -> FileDropEvent,
) {
    retry_file_drop(background, || {
        let Some(state) = window.upgrade() else {
            return true;
        };
        let native = {
            let lock = state.lock();
            if lock.closed.load(Ordering::Acquire) {
                return true;
            }
            if lock.event_callback.is_none() {
                return false;
            }
            lock.native_window
        };
        let event = match event() {
            FileDropEvent::Received { id, .. } if covered_by_sheet(unsafe { &*native }) => {
                FileDropEvent::ReceiveFailed { id }
            }
            event => event,
        };
        send_file_drop_event(state, event)
    })
    .await;
}

/// A nested AppKit loop can retire a transfer while its input callback is
/// borrowed. Wait for it to be restored instead of losing the completion.
pub(crate) async fn retry_file_drop(
    background: &BackgroundExecutor,
    mut deliver: impl FnMut() -> bool,
) {
    while !deliver() {
        background.timer(Duration::from_millis(16)).await;
    }
}

unsafe extern "C" fn conclude_drag_operation(this: &Objc2Object, _: Sel, _: ObjcId) {
    exit_file_drop(unsafe { get_window_state(this) });
}

unsafe extern "C" fn dragging_session_source_operation_mask(
    _: &Objc2Object,
    _: Sel,
    _: ObjcId,
    context: NSInteger,
) -> NSDragOperation {
    let operation = match context {
        NSDRAGGING_CONTEXT_OUTSIDE_APPLICATION => NSDragOperationCopy,
        NSDRAGGING_CONTEXT_WITHIN_APPLICATION => NSDragOperationCopy | NSDragOperationMove,
        _ => NSDragOperationCopy | NSDragOperationMove,
    };
    log::debug!(
        "dragging_session_source_operation_mask: context={}, operation={}",
        context,
        operation
    );
    operation
}

unsafe extern "C" fn dragging_session_ended(
    this: &Objc2Object,
    _: Sel,
    _: ObjcId,
    _: Objc2NSPoint,
    operation: NSDragOperation,
) {
    log::debug!("dragging_session_ended operation={operation}");
    // SAFETY: AppKit invokes this selector on the GPUIWindow instance registered in build_classes,
    // which always has WINDOW_STATE_IVAR initialized to the owning MacWindowState.
    let window_state = unsafe { get_window_state(this) };
    {
        let mut lock = window_state.lock();
        lock.synthetic_drag_counter += 1;
        lock.last_left_mouse_down_event = None;
    }
    send_file_drop_event(window_state, FileDropEvent::Ended);
}

async fn synthetic_drag(
    window_state: Weak<Mutex<MacWindowState>>,
    drag_id: usize,
    event: MouseMoveEvent,
    executor: BackgroundExecutor,
) {
    loop {
        executor.timer(Duration::from_millis(16)).await;
        if let Some(window_state) = window_state.upgrade() {
            let mut lock = window_state.lock();
            if lock.synthetic_drag_counter == drag_id {
                if let Some(mut callback) = lock.event_callback.take() {
                    drop(lock);
                    callback(PlatformInput::MouseMove(event.clone()));
                    window_state.lock().event_callback = Some(callback);
                }
            } else {
                break;
            }
        }
    }
}

/// Sends the specified FileDropEvent using `PlatformInput::FileDrop` to the window
/// state and updates the window state according to the event passed.
fn send_file_drop_event(
    window_state: Arc<Mutex<MacWindowState>>,
    file_drop_event: FileDropEvent,
) -> bool {
    let external_files_dragged = match file_drop_event {
        FileDropEvent::Entered { .. } => Some(true),
        FileDropEvent::Exited | FileDropEvent::Ended => Some(false),
        _ => None,
    };

    let mut lock = window_state.lock();
    if let Some(mut callback) = lock.event_callback.take() {
        drop(lock);
        callback(PlatformInput::FileDrop(file_drop_event));
        let mut lock = window_state.lock();
        lock.event_callback = Some(callback);
        if let Some(external_files_dragged) = external_files_dragged {
            lock.external_files_dragged = external_files_dragged;
        }
        true
    } else {
        false
    }
}

fn drag_event_position(
    window_state: &Mutex<MacWindowState>,
    dragging_info: ObjcId,
) -> Point<Pixels> {
    let drag_location: Objc2NSPoint = unsafe { msg_send![dragging_info, draggingLocation] };
    window_state.lock().view_position(drag_location)
}

fn with_input_handler<F, R>(window: &Objc2Object, f: F) -> Option<R>
where
    F: FnOnce(&mut PlatformInputHandler) -> R,
{
    let window_state = unsafe { get_window_state(window) };
    let mut lock = window_state.as_ref().lock();
    if let Some(mut input_handler) = lock.input_handler.take() {
        drop(lock);
        let result = f(&mut input_handler);
        window_state.lock().input_handler = Some(input_handler);
        Some(result)
    } else {
        None
    }
}

fn display_id_for_screen(screen: ObjcId) -> Option<CGDirectDisplayID> {
    // The raw window bridge gives us an untyped object, but it is documented to return an
    // NSScreen. Rebind it immediately, then use the stable NSScreenNumber bridge rather than
    // the newer -[NSScreen CGDirectDisplayID] selector, which is absent on older macOS.
    unsafe {
        screen
            .cast::<NSScreen>()
            .as_ref()
            .and_then(crate::display::screen_id)
    }
}

unsafe extern "C" fn blurred_view_init_with_frame(
    this: &Objc2Object,
    _: Sel,
    frame: Objc2NSRect,
) -> ObjcId {
    unsafe {
        let view = msg_send![super(this, class!(NSVisualEffectView)), initWithFrame: frame];
        // Use a colorless semantic material. The default value `AppearanceBased`, though not
        // manually set, is deprecated.
        let _: () = msg_send![view, setMaterial: NSVisualEffectMaterial::Selection];
        let _: () = msg_send![view, setState: NSVisualEffectState::Active];
        view
    }
}

unsafe extern "C" fn blurred_view_update_layer(this: &Objc2Object, _: Sel) {
    unsafe {
        let _: () = msg_send![super(this, class!(NSVisualEffectView)), updateLayer];
        let layer: ObjcId = msg_send![this, layer];
        if !layer.is_null() {
            remove_layer_background(layer);
        }
    }
}

unsafe fn remove_layer_background(layer: ObjcId) {
    unsafe {
        let _: () = msg_send![layer, setBackgroundColor:NIL];

        let class_name: ObjcId = msg_send![layer, className];
        if class_name.isEqualToString("CAChameleonLayer").as_bool() {
            // Remove the desktop tinting effect.
            let _: () = msg_send![layer, setHidden: Bool::new(true)];
            return;
        }

        let filters: ObjcId = msg_send![layer, filters];
        if !filters.is_null() {
            // Remove the increased saturation.
            // The effect of a `CAFilter` or `CIFilter` is determined by its name, and the
            // `description` reflects its name and some parameters. Currently `NSVisualEffectView`
            // uses a `CAFilter` named "colorSaturate". If one day they switch to `CIFilter`, the
            // `description` will still contain "Saturat" ("... inputSaturation = ...").
            let test_string = ns_string("Saturat");
            let count = msg_send![filters, count];
            for i in 0..count {
                let description: ObjcId = msg_send![filters.objectAtIndex(i), description];
                let hit: Bool = msg_send![description, containsString: &*test_string];
                if hit == Bool::new(false) {
                    continue;
                }

                let all_indices = NSRange {
                    location: 0,
                    length: count,
                };
                let indices: ObjcId = msg_send![class!(NSMutableIndexSet), indexSet];
                let _: () = msg_send![indices, addIndexesInRange: all_indices];
                let _: () = msg_send![indices, removeIndex:i];
                let filtered: ObjcId = msg_send![filters, objectsAtIndexes: indices];
                let _: () = msg_send![layer, setFilters: filtered];
                break;
            }
        }

        let sublayers: ObjcId = msg_send![layer, sublayers];
        if !sublayers.is_null() {
            let count = msg_send![sublayers, count];
            for i in 0..count {
                let sublayer = sublayers.objectAtIndex(i);
                remove_layer_background(sublayer);
            }
        }
    }
}

// P-120 / shell3: leave addTitlebarAccessoryViewController: to NSWindow.
// Upstream hid and collapsed every accessory for its custom tab strip, which
// made Window > Show Tab Bar invisible even when AppKit reported it visible.
unsafe extern "C" fn move_tab_to_new_window(this: &Objc2Object, _: Sel, _: ObjcId) {
    unsafe {
        let _: () = msg_send![super(this, class!(NSWindow)), moveTabToNewWindow:NIL];

        let window_state = get_window_state(this);
        let mut lock = window_state.as_ref().lock();
        if let Some(mut callback) = lock.move_tab_to_new_window_callback.take() {
            drop(lock);
            callback();
            window_state.lock().move_tab_to_new_window_callback = Some(callback);
        }
    }
}

unsafe extern "C" fn merge_all_windows(this: &Objc2Object, _: Sel, _: ObjcId) {
    unsafe {
        let _: () = msg_send![super(this, class!(NSWindow)), mergeAllWindows:NIL];

        let window_state = get_window_state(this);
        let mut lock = window_state.as_ref().lock();
        if let Some(mut callback) = lock.merge_all_windows_callback.take() {
            drop(lock);
            callback();
            window_state.lock().merge_all_windows_callback = Some(callback);
        }
    }
}

unsafe extern "C" fn select_next_tab(this: &Objc2Object, _sel: Sel, _id: ObjcId) {
    let window_state = unsafe { get_window_state(this) };
    let mut lock = window_state.as_ref().lock();
    if let Some(mut callback) = lock.select_next_tab_callback.take() {
        drop(lock);
        callback();
        window_state.lock().select_next_tab_callback = Some(callback);
    }
}

unsafe extern "C" fn select_previous_tab(this: &Objc2Object, _sel: Sel, _id: ObjcId) {
    let window_state = unsafe { get_window_state(this) };
    let mut lock = window_state.as_ref().lock();
    if let Some(mut callback) = lock.select_previous_tab_callback.take() {
        drop(lock);
        callback();
        window_state.lock().select_previous_tab_callback = Some(callback);
    }
}

unsafe extern "C" fn toggle_tab_bar(this: &Objc2Object, _sel: Sel, _id: ObjcId) {
    unsafe {
        let _: () = msg_send![super(this, class!(NSWindow)), toggleTabBar:NIL];

        let window_state = get_window_state(this);
        let mut lock = window_state.as_ref().lock();
        lock.move_traffic_light();

        if let Some(mut callback) = lock.toggle_tab_bar_callback.take() {
            drop(lock);
            callback();
            window_state.lock().toggle_tab_bar_callback = Some(callback);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_id_for_screen_returns_none_for_null_screen() {
        assert_eq!(display_id_for_screen(NIL), None);
    }

    #[test]
    fn directional_resize_specs_preserve_each_corner() {
        assert_eq!(
            directional_resize_spec(CursorStyle::ResizeUpLeft),
            Some((
                NSCursorFrameResizePosition::TopLeft,
                NSCursorFrameResizeDirections::Outward
            ))
        );
        assert_eq!(
            directional_resize_spec(CursorStyle::ResizeUpRight),
            Some((
                NSCursorFrameResizePosition::TopRight,
                NSCursorFrameResizeDirections::Outward
            ))
        );
        assert_eq!(
            directional_resize_spec(CursorStyle::ResizeDownLeft),
            Some((
                NSCursorFrameResizePosition::BottomLeft,
                NSCursorFrameResizeDirections::Outward
            ))
        );
        assert_eq!(
            directional_resize_spec(CursorStyle::ResizeDownRight),
            Some((
                NSCursorFrameResizePosition::BottomRight,
                NSCursorFrameResizeDirections::Outward
            ))
        );
        assert_eq!(
            directional_resize_spec(CursorStyle::ResizeUpLeftDownRight),
            Some((
                NSCursorFrameResizePosition::TopLeft,
                NSCursorFrameResizeDirections::All
            ))
        );
        assert_eq!(
            directional_resize_spec(CursorStyle::ResizeUpRightDownLeft),
            Some((
                NSCursorFrameResizePosition::TopRight,
                NSCursorFrameResizeDirections::All
            ))
        );
    }
}

// Powermove P-A11Y: keep AccessKit's host-focus flag aligned with the real
// responder, including native-to-native handoffs inside the same key window.
unsafe extern "C" fn composition_make_first_responder(
    this: &Objc2Object,
    _: Sel,
    responder: ObjcId,
) -> Bool {
    unsafe {
        let panel: bool = msg_send![this, isKindOfClass: class!(NSPanel)];
        let base = if panel {
            class!(NSPanel)
        } else {
            class!(NSWindow)
        };
        let accepted: Bool = msg_send![super(this, base), makeFirstResponder: responder];
        if accepted.as_bool() {
            crate::composition_accessibility::responder_changed(
                crate::composition_accessibility::adapter_host(this),
            );
        }
        accepted
    }
}

// Powermove P-A11Y: AppKit hits the GPUI drawing subview, but the
// AccessKit adapter belongs to its separate parent content view.
unsafe extern "C" fn composition_accessibility_hit_test(
    this: &Objc2Object,
    _: Sel,
    point: Objc2NSPoint,
) -> ObjcId {
    unsafe {
        // The adapter is on GPUI's view's parent (the window's content view,
        // or the detail view of a split view that hosts it).
        let content: ObjcId = msg_send![this, superview];
        if !content.is_null() && crate::composition_accessibility::has_adapter(content as usize) {
            msg_send![content, accessibilityHitTest: point]
        } else {
            msg_send![super(this, class!(NSView)), accessibilityHitTest: point]
        }
    }
}

// Powermove P-HIT: convert AppKit superview coordinates to top-left window points.
unsafe extern "C" fn composition_hit_test(
    view: &Objc2Object,
    _sel: Sel,
    point: Objc2NSPoint,
) -> ObjcId {
    let parent: ObjcId = unsafe { msg_send![view, superview] };
    let mut local: Objc2NSPoint = unsafe { msg_send![view, convertPoint: point, fromView: parent] };
    let flipped: bool = unsafe { msg_send![view, isFlipped] };
    if !flipped {
        let bounds: Objc2NSRect = unsafe { msg_send![view, bounds] };
        local.y = bounds.size.height - local.y;
    }
    if !crate::composition::accepts(view as *const _ as usize, local) {
        return NIL;
    }
    unsafe { msg_send![super(view, class!(NSView)), hitTest: point] }
}
