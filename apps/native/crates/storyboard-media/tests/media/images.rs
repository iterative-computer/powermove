//! Image files of every kind macOS reads, through `Images`.
use crate::Test;
use crate::support::{fixture, media, pixel};
use pm_storyboard_media::images::{self, Images};
use pm_storyboard_media::{Priority, lod};
use std::time::Duration;

pub fn tests() -> Vec<(&'static str, Test)> {
    vec![(
        "images::every_format_decodes_at_its_bucket",
        Test::Worker(every_format_decodes_at_its_bucket),
    )]
}

fn every_format_decodes_at_its_bucket() {
    let media = media();
    let images = Images::new(&media);
    for name in [
        "still.heic",
        "still.avif",
        "still.webp",
        "still.tiff",
        "still-red.png",
        "still-jpeg-rgb-baseline.jpg",
        "animated.gif",
        "animated.webp",
    ] {
        let path = fixture(name);
        let info = images::info(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let ticket = images.request(&path, 100., Priority::Visible, None);
        let image = ticket
            .wait_timeout(Duration::from_secs(10))
            .expect("in time")
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(image.source, (info.width, info.height), "{name}");
        assert_eq!(
            image.picture.size(),
            lod::fit((info.width, info.height), 128),
            "{name}"
        );
        let opaque = media
            .read_pixels(&image.picture)
            .chunks(4)
            .filter(|p| p[3] == 255)
            .count();
        assert!(opaque > 0, "{name} has pixels");
        if !name.starts_with("animated") {
            let (w, h) = image.picture.size();
            let centre = pixel(&media, &image.picture, w / 2, h / 2);
            assert_eq!(centre[3], 255, "{name} is opaque: {centre:?}");
        }
    }
    let red = images
        .cached(&fixture("still-red.png"), 2000.)
        .expect("the nearest bucket in memory");
    let p = pixel(&media, &red.picture, 10, 10);
    assert!(p[2] > 200 && p[1] < 60 && p[0] < 60, "{p:?}");
    assert_eq!(images.stats().decoded, 8);
}
