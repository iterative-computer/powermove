//! Writes `tests/fixtures/card`, the streams that stand in for a card's in
//! the tests of `movie`, which run off the Mac:
//!
//! ```sh
//! cargo test -p pm-export --test card_stream -- --ignored
//! ```

#![cfg(target_os = "macos")]

use pm_export::*;

#[path = "support/card.rs"]
mod card;

#[test]
#[ignore = "writes fixtures"]
fn write_the_streams() {
    for spec in [card::h264(), card::hevc()] {
        let (width, height, frames) = (spec.width, spec.height, spec.frames);
        let path = spec.destination.clone();
        let mut to = export(spec).unwrap();
        for n in 0..frames {
            let rgba = &card::picture(n);
            let frame = WorkingFrame {
                width,
                height,
                rgba,
            };
            to.push_frame(&frame).unwrap();
        }
        let made = to.finish().unwrap();
        println!("{}: {} bytes", path.display(), made.report.bytes);
    }
}
