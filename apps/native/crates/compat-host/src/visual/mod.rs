//! The viewer for an agent's visual reply (`publish_visual_reply`): a window
//! per reply, whose page a model wrote. On the Mac the window is the app's. On
//! Linux it is a program's of its own, which finds the system's WebKitGTK.
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::show;
#[cfg(target_os = "linux")]
mod helper;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use helper::helper;
#[cfg(target_os = "linux")]
pub use linux::{Reply, available, show};

/// Whether this system can show one. Where it can't, a reply is its text.
#[cfg(not(target_os = "linux"))]
pub fn available() -> bool {
    cfg!(target_os = "macos")
}

/// The smallest a viewer's page gets, in points.
pub(crate) const SMALLEST: (f64, f64) = (320., 160.);
/// A new viewer's page, for a reply that asked for `height`.
pub(crate) fn size(height: f64) -> (f64, f64) {
    (720., height.clamp(160., 900.))
}
/// Whether a viewer's page may go to `url`: only the document it was given,
/// once (`first`); fragment links stay in it.
pub(crate) fn allowed(url: &str, first: bool) -> bool {
    url == "about:blank" && first || url.starts_with("about:blank#")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_page_stays_in_the_document_it_was_given() {
        assert!(allowed("about:blank", true));
        assert!(allowed("about:blank#part", false));
        for url in ["about:blank", "https://example.com/", "file:///etc/hosts", "about:srcdoc", ""] {
            assert!(!allowed(url, false), "{url}");
        }
        assert!(!allowed("https://example.com/#about:blank", true));
        assert_eq!(size(20.), (720., 160.));
        assert_eq!(size(4000.), (720., 900.));
    }
}
