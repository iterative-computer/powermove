//! Combining a YouTube video's picture and sound, as its download does
//! when YouTube serves them apart.
use crate::Test;
use crate::support::{generated, scratch};
use pm_storyboard_media::{
    player,
    youtube::{Cancel, mux},
};
use std::path::PathBuf;

pub fn tests() -> Vec<(&'static str, Test)> {
    vec![
        (
            "youtube::picture_and_sound_combine_into_one_clip",
            Test::Worker(picture_and_sound_combine_into_one_clip),
        ),
        (
            "youtube::a_picture_read_as_longer_than_youtube_says_ends_with_its_sound",
            Test::Worker(a_picture_read_as_longer_than_youtube_says_ends_with_its_sound),
        ),
    ]
}

/// Four seconds of picture with no sound, as YouTube's video streams are.
fn picture() -> PathBuf {
    generated(
        "picture-only.mp4",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=160x90:rate=30:duration=4",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-an",
        ],
    )
}

/// Two and a half seconds of sound with no picture.
fn sound() -> PathBuf {
    generated(
        "sound-only.m4a",
        &["-f", "lavfi", "-i", "sine=frequency=440:duration=2.5", "-c:a", "aac"],
    )
}

fn picture_and_sound_combine_into_one_clip() {
    let out = scratch().join("combined.mp4");
    mux(&picture(), &sound(), &out, None, &Cancel::new()).unwrap();
    let info = player::info(&out).unwrap();
    assert!(info.audio);
    assert_eq!((info.width, info.height), (160, 90));
    assert!((info.duration - 4.).abs() < 0.1, "{}", info.duration);
}

fn a_picture_read_as_longer_than_youtube_says_ends_with_its_sound() {
    let out = scratch().join("cut.mp4");
    mux(&picture(), &sound(), &out, Some(2.), &Cancel::new()).unwrap();
    let cut = player::info(&out).unwrap().duration;
    assert!((cut - 2.5).abs() < 0.1, "{cut}");
    let out = scratch().join("kept.mp4");
    mux(&picture(), &sound(), &out, Some(4.), &Cancel::new()).unwrap();
    let kept = player::info(&out).unwrap().duration;
    assert!((kept - 4.).abs() < 0.1, "{kept}");
}
