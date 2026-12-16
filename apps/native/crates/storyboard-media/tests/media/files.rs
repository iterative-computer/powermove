//! Quick Look thumbnails and Finder's icons and kinds.
use crate::Test;
use crate::support::{self, media};
use pm_storyboard_media::Priority;
use pm_storyboard_media::files::{self, Files};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(20);

pub fn tests() -> Vec<(&'static str, Test)> {
    vec![
        (
            "files::quick_look_pictures_a_document",
            Test::Worker(quick_look_pictures_a_document),
        ),
        (
            "files::a_file_quick_look_cannot_picture_gets_its_icon",
            Test::Worker(a_file_quick_look_cannot_picture_gets_its_icon),
        ),
    ]
}

fn quick_look_pictures_a_document() {
    let media = media();
    let text = support::scratch().join("notes.txt");
    std::fs::write(&text, "Powermove Storyboard\n".repeat(40)).unwrap();
    let thumbnail = Files::new(&media, None)
        .thumbnail(&text, 256., Priority::Now, None)
        .wait_timeout(WAIT)
        .expect("in time")
        .unwrap();
    let (w, h) = thumbnail.picture.size();
    println!("    notes.txt: {w}×{h}, icon {}", thumbnail.icon);
    assert!(!thumbnail.icon, "a picture of the text");
    assert!(w.max(h) <= 256 && w.max(h) >= 64, "{w}×{h}");
    let info = files::info(&text).unwrap();
    assert_eq!(info.size, 21 * 40);
    assert!(!info.kind.is_empty());
    println!("    kind: {}", info.kind);
}

fn a_file_quick_look_cannot_picture_gets_its_icon() {
    let media = media();
    let odd = support::scratch().join("data.pm-storyboard-unknown");
    std::fs::write(&odd, [0u8, 159, 146, 150]).unwrap();
    let thumbnail = Files::new(&media, None)
        .thumbnail(&odd, 128., Priority::Now, None)
        .wait_timeout(WAIT)
        .expect("in time")
        .unwrap();
    let (w, h) = thumbnail.picture.size();
    assert!(thumbnail.icon, "{w}×{h}");
    assert!(w.max(h) <= 128 && w.min(h) >= 16, "{w}×{h}");
}
