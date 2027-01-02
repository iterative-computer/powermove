//! Cutting the subject out of a video or a picture: what is asked for and what
//! comes of it. The Mac's own subject detection finds it (`mac::cutout`);
//! elsewhere nothing does yet.

use std::path::PathBuf;

use crate::Error;

#[cfg(target_os = "macos")]
pub use crate::mac::cutout::{cut_out, cut_out_still};

/// Why no subject can be cut out on this system.
pub const ABSENT: Option<&str> =
    if cfg!(target_os = "macos") { None } else { Some("Cut Out Subject isn’t on Linux yet.") };

/// What to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    /// People if there are any, else whatever stands out.
    Auto,
    Person,
    Object,
}

#[derive(Debug, Clone)]
pub struct Cutout {
    /// A QuickTime movie with alpha.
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

/// Why a cutout failed, as a sentence for the person who asked for it.
pub fn reason(error: &Error) -> String {
    let what = match error {
        Error::InvalidSpec(what) | Error::Encode(what) => what.clone(),
        other => other.to_string(),
    };
    let mut letters = what.trim_end_matches([':', ' ', '.']).chars();
    letters.next().map_or(String::new(), |first| format!("{}{}.", first.to_uppercase(), letters.as_str()))
}

#[cfg(not(target_os = "macos"))]
mod absent {
    use super::{ABSENT, Cutout, Subject};
    use crate::Error;
    use pm_media::interpret::Interpretation;
    use std::path::Path;

    fn absent() -> Result<Cutout, Error> {
        Err(Error::InvalidSpec(ABSENT.unwrap_or_default().into()))
    }

    pub fn cut_out(
        _source: &Path,
        _out: &Path,
        _range: (f64, f64),
        _subject: Subject,
        _interp: &Interpretation,
        _progress: &dyn Fn(f64),
        _stop: &dyn Fn() -> bool,
    ) -> Result<Cutout, Error> {
        absent()
    }

    pub fn cut_out_still(
        _source: &Path,
        _out: &Path,
        _subject: Subject,
        _interp: &Interpretation,
        _stop: &dyn Fn() -> bool,
    ) -> Result<Cutout, Error> {
        absent()
    }
}
#[cfg(not(target_os = "macos"))]
pub use absent::{cut_out, cut_out_still};
