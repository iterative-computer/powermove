//! The program that shows visual replies on Linux (`visual/helper.rs`), beside
//! the app. Elsewhere the app shows them itself.
fn main() {
    #[cfg(target_os = "linux")]
    std::process::exit(pm_compat_host::visual::helper());
}
