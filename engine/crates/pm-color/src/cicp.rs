//! Output tags and H.273 code points (section 9, "Output tags"; amendment 7).
//!
//! Every output writes ITU-T H.273 code points (VUI, `colr nclx`, PNG
//! `cICP`, WebM Colour). Amendment 7 settles "Rec.709 (QuickTime and
//! Safari)" as CICP 1-13-1, limited range: S2 measured 1-13-1 passing bar
//! (3) and 1-2-1 with a gamma 2.2 tag failing it, so the losing candidate
//! the draft contract still carries is refused here rather than written.

use pm_protocol::color::{OutputColor, QuickTimeTag};

/// The tag amendment 7 chose for "Rec.709 (QuickTime and Safari)".
pub const QUICKTIME_TAG: QuickTimeTag = QuickTimeTag::Cicp1_13_1;

/// The QuickTime output as amendment 7 defines it.
pub const fn quicktime_output() -> OutputColor {
    OutputColor::Rec709QuickTime {
        candidate: QUICKTIME_TAG,
    }
}
