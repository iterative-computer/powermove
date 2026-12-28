//! This app's own composited window, read from the window server: the GPUI
//! content with the native toolbar and hosted AppKit controls, exactly as
//! shown. A process may always read its own windows, so no Screen Recording
//! permission is asked. Safe off the main thread.
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use std::{ffi::c_void, ptr::NonNull};

/// An area of the screen in global top-left points (CoreGraphics' space).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[repr(C)]
struct CGRectRaw {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGImageGetWidth(image: *const c_void) -> usize;
    fn CGImageGetHeight(image: *const c_void) -> usize;
    fn CGImageGetBytesPerRow(image: *const c_void) -> usize;
    fn CGImageGetDataProvider(image: *const c_void) -> *const c_void;
    fn CGDataProviderCopyData(provider: *const c_void) -> *const c_void;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFDataGetLength(data: *const c_void) -> isize;
    fn CFRelease(object: *mut c_void);
}

/// A window as the window server showed it, in the window's own colours.
pub struct Picture(pub CFRetained<CGImage>);
// SAFETY: a CGImage never changes and is counted atomically.
unsafe impl Send for Picture {}
unsafe impl Sync for Picture {}

/// Window `number` inside `area` (the whole window without its shadow when
/// `None`), at the backing resolution, or at one pixel a point when `nominal`.
pub fn picture(number: u32, area: Option<Area>, nominal: bool) -> Option<Picture> {
    type Create = unsafe extern "C" fn(CGRectRaw, u32, u32, u32) -> *mut CGImage;
    // CGWindowListCreateImage: still in CoreGraphics, no longer in the SDK's
    // headers.
    let symbol = unsafe { libc_dlsym(c"CGWindowListCreateImage") };
    if symbol.is_null() {
        return None;
    }
    let create: Create = unsafe { std::mem::transmute(symbol) };
    let rect = match area {
        Some(Area { x, y, w, h }) => CGRectRaw { x, y, w, h },
        None => CGRectRaw {
            x: f64::INFINITY,
            y: f64::INFINITY,
            w: 0.,
            h: 0.,
        },
    };
    // kCGWindowListOptionIncludingWindow; kCGWindowImageBoundsIgnoreFraming
    // with kCGWindowImageBestResolution or kCGWindowImageNominalResolution.
    let options = 1 << 0 | if nominal { 1 << 4 } else { 1 << 3 };
    let image = NonNull::new(unsafe { create(rect, 1 << 3, number, options) })?;
    // SAFETY: the call returns an image this side owns.
    Some(Picture(unsafe { CFRetained::from_raw(image) }))
}

/// [`picture`]'s pixels, un-premultiplied RGBA.
pub fn capture(number: u32, area: Option<Area>, nominal: bool) -> Option<image::RgbaImage> {
    pixels(&picture(number, area, nominal)?)
}
/// A picture's pixels, un-premultiplied RGBA. Slow for a whole window: off
/// the main thread.
pub fn pixels(picture: &Picture) -> Option<image::RgbaImage> {
    let image: *const c_void = CFRetained::as_ptr(&picture.0).as_ptr().cast();
    let result = unsafe {
        let (w, h, row) = (
            CGImageGetWidth(image),
            CGImageGetHeight(image),
            CGImageGetBytesPerRow(image),
        );
        if w == 0 || h == 0 {
            return None;
        }
        let data = CGDataProviderCopyData(CGImageGetDataProvider(image));
        if data.is_null() {
            return None;
        }
        let len = CFDataGetLength(data).max(0) as usize;
        let bytes = std::slice::from_raw_parts(CFDataGetBytePtr(data), len);
        let mut out = image::RgbaImage::new(w as u32, h as u32);
        for y in 0..h {
            let row_start = y * row;
            if row_start + w * 4 > bytes.len() {
                break;
            }
            for x in 0..w {
                let p = &bytes[row_start + x * 4..row_start + x * 4 + 4];
                let a = p[3];
                let un = |v: u8| {
                    if a == 0 {
                        0
                    } else {
                        ((v as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8
                    }
                };
                out.put_pixel(x as u32, y as u32, image::Rgba([un(p[2]), un(p[1]), un(p[0]), a]));
            }
        }
        CFRelease(data as *mut c_void);
        out
    };
    Some(result)
}

unsafe fn libc_dlsym(name: &std::ffi::CStr) -> *mut c_void {
    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, symbol: *const std::ffi::c_char) -> *mut c_void;
    }
    // RTLD_DEFAULT
    unsafe { dlsym(-2isize as *mut c_void, name.as_ptr()) }
}
