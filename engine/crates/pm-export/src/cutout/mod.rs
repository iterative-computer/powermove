//! Cutting the subject out of a video or a picture: what is asked for and what
//! comes of it. The Mac's own subject detection finds it (`mac::cutout`);
//! elsewhere the app's model does ([`set_finder`]).

#[cfg(not(target_os = "macos"))]
mod again;
#[cfg(not(target_os = "macos"))]
mod linux;
mod mask;
mod movie;
mod played;
mod still;
mod times;
#[cfg(not(target_os = "macos"))]
mod webm;

use std::path::PathBuf;
use std::time::Duration;

#[cfg(target_os = "macos")]
use crate::mac::cutout as system;
#[cfg(not(target_os = "macos"))]
use linux as system;

use crate::Error;
#[cfg(not(target_os = "macos"))]
pub use linux::{Found, Look, SIDE, set_finder};
pub(crate) use mask::Mask;
pub use movie::cut_out;
pub(crate) use played::Played;
pub use still::cut_out_still;

/// Why no subject can be cut out on this system.
pub const ABSENT: Option<&str> =
    if cfg!(target_os = "macos") { None } else { Some("Cut Out Subject isn’t on Linux yet.") };

/// What a cut-out video is: HEVC with alpha or ProRes 4444 in a QuickTime
/// movie, or VP9 with alpha in a WebM.
pub const KIND: &str = if cfg!(target_os = "macos") { "mov" } else { "webm" };

/// What to keep. The model off the Mac finds what stands out, people or not,
/// and can't tell which it was: there every choice is [`Subject::Object`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    /// People if there are any, else whatever stands out.
    Auto,
    Person,
    Object,
}

#[derive(Debug, Clone)]
pub struct Cutout {
    /// A movie with alpha ([`KIND`]), or a PNG.
    pub path: PathBuf,
    /// Frames cut out.
    pub frames: u64,
    /// What was kept: [`Subject::Person`] or [`Subject::Object`].
    pub subject: Subject,
    /// The share of the picture the subject fills, on average.
    pub coverage: f64,
    pub reading: Reading,
}

/// Where the source's Interpret Footage choices don't fit its cutout.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reading {
    /// The `interpret` members the cutout must not take over.
    pub dropped: &'static [&'static str],
    /// The `fieldOrder` the source's file states, which the cutout's doesn't.
    pub field_order: Option<&'static str>,
}

/// Who waits for a cutout.
pub struct Watch<'a> {
    /// Hears how far it is, 0 to 1.
    pub progress: &'a dyn Fn(f64),
    /// Whether to stop, with [`Error::Cancelled`].
    pub stop: &'a dyn Fn() -> bool,
    /// Told once how long the rest of a video will take, when the processor
    /// has to find the subject in it and each picture takes long. Whether to
    /// go on.
    pub slow: &'a dyn Fn(Duration) -> bool,
}

impl Watch<'static> {
    pub const NOBODY: Self = Self { progress: &|_| {}, stop: &|| false, slow: &|_| true };
}

/// Why a cutout failed, as a sentence for the person who asked for it.
pub fn reason(error: &Error) -> String {
    let what = match error {
        Error::InvalidSpec(what) | Error::Encode(what) => what.clone(),
        other => other.to_string(),
    };
    let mut letters = what.trim_end_matches([':', ' ', '.']).chars();
    letters.next().map_or(String::new(), |first| format!("{}{}.", first.to_uppercase(), letters.as_str()))
}

/// Less than this share of the picture is no subject.
pub(crate) const NOTHING: f64 = 0.002;
/// Above this many frames a second, every other frame takes a mask between
/// its neighbours': so little moves in that time that finding the subject in
/// each only takes twice as long.
pub(crate) const FAST: f64 = 45.0;

pub(crate) fn fail(what: &str, detail: impl std::fmt::Display) -> Error {
    Error::Encode(format!("{what}: {detail}"))
}

/// Nothing in the `shot` or `picture` is a subject.
pub(crate) fn nothing_found(what: &str) -> Error {
    Error::InvalidSpec(format!("nothing in the {what} stands out enough to cut out"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_cutout_says_why_in_a_sentence() {
        assert_eq!(reason(&nothing_found("shot")), "Nothing in the shot stands out enough to cut out.");
        assert_eq!(reason(&fail("reading the video", "Disk full.")), "Reading the video: Disk full.");
    }
}
