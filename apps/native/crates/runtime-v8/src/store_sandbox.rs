//! Confinement is complete after trusted V8 initialization, before extension
//! input. Each system has its own walls; what is asked of them is the same.
use crate::{Error, Result};
use serde_json::{Value, json};
pub const STORE_SEATBELT: &str = include_str!("../store.sb");
/// Whether this system has walls an extension of others may run behind, or what
/// it lacks, for the person to read. Without them its code is never evaluated,
/// not even to ask.
pub fn require_walls() -> Result<()> {
    walls::require_walls()
}
/// Whether what a helper said of its confinement means that its walls stand.
pub(super) fn confined(said: &Value) -> bool {
    said[if cfg!(target_os = "macos") {
        "seatbelt"
    } else {
        "walls"
    }] == true
}
/// The three moments a helper's walls are put up at. An error ends it.
pub trait StoreSandbox {
    /// First of all, with one thread and without V8.
    fn prepare(&self) -> Result<()>;
    /// V8 runs. The extension's code comes after this; what it returns says
    /// that the walls stand ([`confined`]).
    fn confine(&self) -> Result<Value>;
    /// Every thread the helper will have has started.
    fn settle(&self) -> Result<()>;
}
pub struct PlatformStoreSandbox;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "linux_walls.rs"]
mod walls;
#[cfg(target_os = "macos")]
mod walls {
    pub fn require_walls() -> super::Result<()> {
        Ok(())
    }
}
#[cfg(target_os = "macos")]
impl StoreSandbox for PlatformStoreSandbox {
    fn prepare(&self) -> Result<()> {
        Ok(())
    }
    fn settle(&self) -> Result<()> {
        Ok(())
    }
    fn confine(&self) -> Result<Value> {
        use std::ffi::{CStr, CString};
        #[link(name = "sandbox")]
        unsafe extern "C" {
            fn sandbox_init(profile: *const i8, flags: u64, error: *mut *mut i8) -> i32;
            fn sandbox_free_error(error: *mut i8);
        }
        let profile = CString::new(STORE_SEATBELT).unwrap();
        let mut error = std::ptr::null_mut();
        // SAFETY: owned NUL-terminated profile and a valid out pointer.
        if unsafe { sandbox_init(profile.as_ptr(), 0, &mut error) } != 0 {
            let reason = if error.is_null() {
                "seatbelt failed".into()
            } else {
                // SAFETY: sandbox_init returned this C string; release with its matching API.
                let text = unsafe { CStr::from_ptr(error) }
                    .to_string_lossy()
                    .into_owned();
                unsafe { sandbox_free_error(error) };
                text
            };
            return Err(Error::Host(reason));
        }
        Ok(json!({"platform":"macos", "seatbelt":true}))
    }
}
#[cfg(not(any(target_os = "macos", all(target_os = "linux", target_arch = "x86_64"))))]
mod walls {
    use super::*;
    const NONE: Error = Error::Invalid("Store extensions can’t run on this kind of computer yet");
    pub fn require_walls() -> Result<()> {
        Err(NONE)
    }
    impl StoreSandbox for PlatformStoreSandbox {
        fn prepare(&self) -> Result<()> {
            Err(NONE)
        }
        fn confine(&self) -> Result<Value> {
            Err(NONE)
        }
        fn settle(&self) -> Result<()> {
            Err(NONE)
        }
    }
}
