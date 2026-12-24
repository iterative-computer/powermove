//! The scheduling class (QoS) of a job's threads. A new thread starts at the
//! default class whatever started it, so the threads of a quiet background
//! job take its class themselves.

/// The calling thread's class.
#[cfg(target_os = "macos")]
pub fn current() -> libc::qos_class_t {
    let mut class = libc::qos_class_t::QOS_CLASS_DEFAULT;
    // SAFETY: writes the calling thread's class to the local above.
    unsafe {
        libc::pthread_get_qos_class_np(libc::pthread_self(), &mut class, std::ptr::null_mut());
    }
    class
}
/// Gives the calling thread `class`.
#[cfg(target_os = "macos")]
pub fn adopt(class: libc::qos_class_t) {
    // SAFETY: sets the calling thread's class; no pointers involved.
    unsafe { libc::pthread_set_qos_class_self_np(class, 0) };
}
#[cfg(not(target_os = "macos"))]
pub fn current() {}
#[cfg(not(target_os = "macos"))]
pub fn adopt((): ()) {}
