//! Players on real footage: the engine's fixtures and generated HDR
//! patterns.
use crate::Test;
use crate::support::{self, fixture, media, pixel, until};
use pm_storyboard_media::player::{Frame, Player, PlayerOptions, Seek, Status};
use pm_storyboard_media::{Error, host_time};
use std::time::{Duration, Instant};

pub fn tests() -> Vec<(&'static str, Test)> {
    vec![
        (
            "player::a_clip_opens_with_its_facts",
            Test::Worker(a_clip_opens_with_its_facts),
        ),
        (
            "player::frames_are_bgra_srgb_on_the_callers_device",
            Test::Worker(frames_are_bgra_srgb_on_the_callers_device),
        ),
        (
            "player::hlg_and_pq_footage_is_tone_mapped_to_sdr",
            Test::Worker(hlg_and_pq_footage_is_tone_mapped_to_sdr),
        ),
        (
            "player::playback_delivers_each_frame_once_in_order",
            Test::Worker(playback_delivers_each_frame_once_in_order),
        ),
        (
            "player::seeks_land_exactly_and_the_latest_wins",
            Test::Worker(seeks_land_exactly_and_the_latest_wins),
        ),
        (
            "player::resizing_changes_the_bucket_without_a_gap",
            Test::Worker(resizing_changes_the_bucket_without_a_gap),
        ),
        (
            "player::looping_returns_to_the_in_point",
            Test::Worker(looping_returns_to_the_in_point),
        ),
        (
            "player::ranges_of_any_length_keep_looping",
            Test::Worker(ranges_of_any_length_keep_looping),
        ),
        (
            "player::a_clip_that_does_not_loop_stops_at_its_end",
            Test::Worker(a_clip_that_does_not_loop_stops_at_its_end),
        ),
        (
            "player::the_clock_stops_where_playback_stops",
            Test::Worker(the_clock_stops_where_playback_stops),
        ),
        (
            "player::files_that_cannot_play_say_why",
            Test::Worker(files_that_cannot_play_say_why),
        ),
        (
            "player::one_player_is_heard_at_a_time",
            Test::Worker(one_player_is_heard_at_a_time),
        ),
        (
            "player::a_rotated_clip_plays_upright",
            Test::Worker(a_rotated_clip_plays_upright),
        ),
        (
            "player::info_reads_a_clip_as_its_player_does",
            Test::Worker(info_reads_a_clip_as_its_player_does),
        ),
    ]
}

fn ready(player: &Player) {
    until(
        "the player to be ready",
        Duration::from_secs(10),
        || match player.status() {
            Status::Ready => true,
            Status::Failed(e) => panic!("{e}"),
            Status::Opening => false,
        },
    );
}

/// Polls like a 120 Hz canvas until a frame arrives.
fn next_frame(player: &Player, timeout: Duration) -> Frame {
    let start = Instant::now();
    loop {
        if let Some(frame) = player.poll(host_time() + 1. / 60.) {
            return frame;
        }
        assert!(start.elapsed() < timeout, "no frame within {timeout:?}");
        std::thread::sleep(Duration::from_micros(8_333));
    }
}

fn a_clip_opens_with_its_facts() {
    let media = media();
    let player = Player::open(&media, &fixture("h264-aac.mp4"), PlayerOptions::default());
    assert_eq!(player.status(), Status::Opening);
    ready(&player);
    let info = player.info().unwrap();
    assert!((info.duration - 2.).abs() < 0.05, "{info:?}");
    assert_eq!((info.width, info.height), (160, 90));
    assert!((info.fps - 30.).abs() < 0.1);
    assert!(info.audio && !info.hdr);
    assert_eq!(info.codec, "H.264");
}

fn info_reads_a_clip_as_its_player_does() {
    let media = media();
    let clip = fixture("h264-aac.mp4");
    let info = pm_storyboard_media::player::info(&clip).unwrap();
    let player = Player::open(&media, &clip, PlayerOptions::default());
    ready(&player);
    assert_eq!(Some(&info), player.info());
    let missing = support::scratch().join("gone.mov");
    assert_eq!(
        pm_storyboard_media::player::info(&missing),
        Err(Error::Missing(missing.clone()))
    );
    let audio = fixture("tone.m4a");
    assert_eq!(
        pm_storyboard_media::player::info(&audio),
        Err(Error::NoVideo(audio.clone()))
    );
}

fn frames_are_bgra_srgb_on_the_callers_device() {
    let media = media();
    let player = Player::open(&media, &fixture("h264-aac.mp4"), PlayerOptions::default());
    ready(&player);
    let first = next_frame(&player, Duration::from_secs(5));
    let p = &first.picture;
    assert_eq!(p.texture.pixel_format(), metal::MTLPixelFormat::BGRA8Unorm);
    let device = media.device().registry_id();
    assert_eq!(p.texture.device().registry_id(), device);
    assert_eq!(
        p.event.device().registry_id(),
        device,
        "GPUI refuses an event from another device"
    );
    assert_eq!(p.value, 1);
    // The smallest bucket: 64 on the long edge, the source's aspect.
    assert_eq!(p.size(), (64, 36));
    // Solid red until 1 s, colour-managed into sRGB.
    let [b, g, r, a] = pixel(&media, p, 32, 18);
    assert!(
        r > 200 && g < 80 && b < 60 && a == 255,
        "{:?}",
        [b, g, r, a]
    );
    player.seek(1.5, Seek::Exact);
    let green = next_frame(&player, Duration::from_secs(5));
    assert!((green.time - 1.5).abs() < 0.04, "{}", green.time);
    let [b, g, r, _] = pixel(&media, &green.picture, 32, 18);
    assert!(g > 200 && r < 100 && b < 60, "{:?}", [b, g, r]);
}

fn hlg_and_pq_footage_is_tone_mapped_to_sdr() {
    let media = media();
    // HLG at 75 % (reference white) and 50 %; PQ at 203 and 33 cd/m². Shown
    // as if they were sRGB they would read 191 and 128, 149 and 102.
    // AVFoundation's SDR rendition (AVAssetImageGenerator's is the same)
    // reads 154 and 98, 231 and 111: HLG's range is fitted into SDR's, and
    // PQ's reference white lands near SDR white.
    for (path, white_side, dark_side) in [
        (
            support::hdr_pattern("hlg.mov", "arib-std-b67", 0xBF, 0x80),
            140..=170,
            85..=112,
        ),
        (
            support::hdr_pattern("pq.mov", "smpte2084", 0x95, 0x66),
            215..=245,
            100..=125,
        ),
    ] {
        let player = Player::open(
            &media,
            &path,
            PlayerOptions {
                drawn: 320.,
                ..Default::default()
            },
        );
        ready(&player);
        assert!(player.info().unwrap().hdr, "{path:?} is HDR");
        let frame = next_frame(&player, Duration::from_secs(5));
        let (w, h) = frame.picture.size();
        let white = pixel(&media, &frame.picture, w / 4, h / 2);
        let dark = pixel(&media, &frame.picture, 3 * w / 4, h / 2);
        println!(
            "    {}: white {:?} dark {:?}",
            path.file_name().unwrap().to_string_lossy(),
            white,
            dark
        );
        for patch in [white, dark] {
            assert!(
                patch[..3].iter().all(|c| c.abs_diff(patch[1]) <= 2),
                "{path:?} stays neutral: {patch:?}"
            );
        }
        assert!(white_side.contains(&white[1]), "{path:?}: {white:?}");
        assert!(dark_side.contains(&dark[1]), "{path:?}: {dark:?}");
    }
}

fn playback_delivers_each_frame_once_in_order() {
    let media = media();
    let player = Player::open(
        &media,
        &fixture("h264-aac.mp4"),
        PlayerOptions {
            muted: true,
            looping: false,
            ..Default::default()
        },
    );
    ready(&player);
    next_frame(&player, Duration::from_secs(5));
    player.play();
    let start = Instant::now();
    let mut times = vec![];
    while start.elapsed() < Duration::from_millis(1500) {
        if let Some(frame) = player.poll(host_time() + 1. / 60.) {
            times.push(frame.time);
        }
        std::thread::sleep(Duration::from_micros(8_333));
    }
    assert!(
        times.windows(2).all(|w| w[1] > w[0]),
        "in order, never twice: {times:?}"
    );
    // 1.5 s of 30 fps, less the start-up.
    assert!(times.len() >= 38, "{} frames: {times:?}", times.len());
    let gaps: Vec<f64> = times.windows(2).map(|w| w[1] - w[0]).collect();
    let skipped = gaps.iter().filter(|g| **g > 1.5 / 30.).count();
    assert!(skipped <= 1, "frames skipped: {gaps:?}");
}

fn seeks_land_exactly_and_the_latest_wins() {
    let media = media();
    let player = Player::open(&media, &fixture("hevc.mov"), PlayerOptions::default());
    ready(&player);
    next_frame(&player, Duration::from_secs(5));
    for t in [0.2, 1.7, 0.9, 1.3] {
        player.seek(t, Seek::Exact);
    }
    let frame = next_frame(&player, Duration::from_secs(5));
    // Seeks while one is under way are chased: the frames that arrive end
    // at the last one asked for.
    let mut last = frame;
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(600) {
        if let Some(f) = player.poll(host_time()) {
            last = f;
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    assert!((last.time - 1.3).abs() < 1. / 30., "{}", last.time);
    assert!((player.time() - 1.3).abs() < 1. / 30.);
    player.seek(0.5, Seek::Fast);
    let fast = next_frame(&player, Duration::from_secs(5));
    assert!(fast.time <= 1.3, "{}", fast.time);
}

fn resizing_changes_the_bucket_without_a_gap() {
    let media = media();
    let clip = support::generated(
        "count.mov",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=1280x720:r=30:d=4",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "30",
        ],
    );
    let player = Player::open(
        &media,
        &clip,
        PlayerOptions {
            drawn: 200.,
            muted: true,
            ..Default::default()
        },
    );
    ready(&player);
    assert_eq!(
        next_frame(&player, Duration::from_secs(5)).picture.size(),
        (256, 144)
    );
    player.play();
    let start = Instant::now();
    let mut sizes = vec![];
    let mut last_time = None;
    let mut longest = 0f64;
    while start.elapsed() < Duration::from_millis(2000) {
        if start.elapsed() > Duration::from_millis(600) && sizes.len() < 1000 {
            player.set_size(900.);
        }
        if let Some(frame) = player.poll(host_time() + 1. / 60.) {
            if let Some(t) = last_time {
                longest = longest.max(frame.time - t);
            }
            last_time = Some(frame.time);
            sizes.push(frame.picture.size());
        }
        std::thread::sleep(Duration::from_micros(8_333));
    }
    assert_eq!(sizes.first(), Some(&(256, 144)));
    assert_eq!(sizes.last(), Some(&(1024, 576)));
    assert!(
        longest <= 2.5 / 30.,
        "the switch held a frame for {longest} s"
    );
    // Hysteresis: a little smaller keeps the bucket.
    player.set_size(700.);
    std::thread::sleep(Duration::from_millis(300));
    let frame = next_frame(&player, Duration::from_secs(2));
    assert_eq!(frame.picture.size(), (1024, 576));
}

fn looping_returns_to_the_in_point() {
    let media = media();
    let player = Player::open(
        &media,
        &fixture("hevc.mov"),
        PlayerOptions {
            range: Some((0.5, 1.2)),
            autoplay: true,
            muted: true,
            ..Default::default()
        },
    );
    ready(&player);
    let start = Instant::now();
    let mut times = vec![];
    while start.elapsed() < Duration::from_millis(2600) {
        if let Some(frame) = player.poll(host_time() + 1. / 60.) {
            times.push((start.elapsed().as_secs_f64(), frame.time));
        }
        std::thread::sleep(Duration::from_micros(8_333));
    }
    let clip: Vec<f64> = times.iter().map(|(_, t)| *t).collect();
    assert!(
        clip.iter().all(|t| (0.5 - 0.04..1.2).contains(t)),
        "inside the range: {clip:?}"
    );
    let wraps: Vec<usize> = (1..clip.len()).filter(|i| clip[*i] < clip[i - 1]).collect();
    assert!(wraps.len() >= 2, "it looped: {clip:?}");
    // The time the last frame before the out point stays up.
    let holds: Vec<f64> = wraps.iter().map(|i| times[*i].0 - times[i - 1].0).collect();
    println!("    loop holds {holds:?} s");
    assert!(holds.iter().all(|h| *h < 0.2), "{holds:?}");
}

fn ranges_of_any_length_keep_looping() {
    let media = media();
    // A range shorter than a quarter second loops as an ordinary one does.
    for (range, loops) in [((0.5, 0.6), 4), ((0.4, 1.), 2)] {
        let player = Player::open(
            &media,
            &fixture("hevc.mov"),
            PlayerOptions {
                range: Some(range),
                autoplay: true,
                muted: true,
                ..Default::default()
            },
        );
        ready(&player);
        let start = Instant::now();
        let mut times = vec![];
        while start.elapsed() < Duration::from_millis(2600) {
            if let Some(frame) = player.poll(host_time() + 1. / 60.) {
                times.push((start.elapsed().as_secs_f64(), frame.time));
            }
            std::thread::sleep(Duration::from_micros(8_333));
        }
        let clip: Vec<f64> = times.iter().map(|(_, t)| *t).collect();
        assert!(
            clip.iter().all(|t| (range.0 - 0.04..range.1).contains(t)),
            "inside {range:?}: {clip:?}"
        );
        let wraps = (1..clip.len()).filter(|i| clip[*i] < clip[i - 1]).count();
        println!("    {range:?} looped {wraps} times");
        assert!(wraps >= loops, "{range:?} looped {wraps} times: {clip:?}");
        let last = times.last().map_or(0., |(at, _)| *at);
        assert!(
            last > 2.2,
            "{range:?}: frames stopped at {last} s: {clip:?}"
        );
        assert!(player.is_playing());
    }
}

fn a_clip_that_does_not_loop_stops_at_its_end() {
    let media = media();
    let player = Player::open(
        &media,
        &fixture("h264-aac.mp4"),
        PlayerOptions {
            looping: false,
            autoplay: true,
            muted: true,
            range: Some((1.2, 1.6)),
            ..Default::default()
        },
    );
    ready(&player);
    until("the end", Duration::from_secs(5), || !player.is_playing());
    assert!((player.time() - 1.6).abs() < 0.1, "{}", player.time());
    player.play();
    std::thread::sleep(Duration::from_millis(150));
    assert!(player.is_playing());
    assert!(
        player.time() < 1.5,
        "played again from the in point: {}",
        player.time()
    );
}

/// Waits for `time()` to hold still, and returns where it stopped.
fn stopped(player: &Player) -> f64 {
    let mut last = player.time();
    until("the clock to stop", Duration::from_secs(2), || {
        std::thread::sleep(Duration::from_millis(50));
        let now = player.time();
        let still = now == last;
        last = now;
        still
    });
    last
}

fn the_clock_stops_where_playback_stops() {
    let media = media();
    let player = Player::open(
        &media,
        &fixture("h264-aac.mp4"),
        PlayerOptions {
            muted: true,
            ..Default::default()
        },
    );
    ready(&player);
    next_frame(&player, Duration::from_secs(5));
    player.play();
    let start = Instant::now();
    let mut shown = 0.;
    while start.elapsed() < Duration::from_millis(500) {
        if let Some(frame) = player.poll(host_time() + 1. / 60.) {
            shown = frame.time;
        }
        std::thread::sleep(Duration::from_micros(8_333));
    }
    player.pause();
    let paused = stopped(&player);
    assert!(
        (paused - shown).abs() < 0.1,
        "paused at {paused} s showing {shown} s"
    );
    // The frame due at the pause, then none: the frames fetched ahead wait
    // for playback to go on.
    let _ = player.poll(host_time() + 1. / 60.);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(player.time(), paused, "the clock stands still");
    assert!(
        player.poll(host_time() + 1. / 60.).is_none(),
        "no frame after the one paused on"
    );
    // A seek while paused stops the clock at the frame it lands on.
    player.seek(1.5, Seek::Exact);
    let frame = next_frame(&player, Duration::from_secs(5));
    let landed = stopped(&player);
    assert!((landed - 1.5).abs() < 0.001, "{landed}");
    assert!((frame.time - 1.5).abs() < 0.04, "{}", frame.time);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(player.time(), landed);
    assert!(player.poll(host_time() + 1. / 60.).is_none());
    // A clip that doesn't loop stops its clock at its end.
    let ending = Player::open(
        &media,
        &fixture("h264-aac.mp4"),
        PlayerOptions {
            looping: false,
            autoplay: true,
            muted: true,
            range: Some((1.2, 1.6)),
            ..Default::default()
        },
    );
    ready(&ending);
    until("the end", Duration::from_secs(5), || !ending.is_playing());
    let end = stopped(&ending);
    assert!((end - 1.6).abs() < 0.1, "{end}");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(ending.time(), end);
}

fn files_that_cannot_play_say_why() {
    let media = media();
    let failed = |path: &std::path::Path| {
        let player = Player::open(&media, path, PlayerOptions::default());
        let mut error = None;
        until("the failure", Duration::from_secs(10), || {
            match player.status() {
                Status::Failed(e) => {
                    error = Some(e);
                    true
                }
                Status::Ready => panic!("{path:?} opened"),
                Status::Opening => false,
            }
        });
        error.unwrap()
    };
    let missing = support::scratch().join("nowhere.mov");
    assert_eq!(failed(&missing), Error::Missing(missing.clone()));
    let text = support::scratch().join("notes.mov");
    std::fs::write(&text, "not a movie").unwrap();
    let error = failed(&text);
    assert!(matches!(error, Error::Unreadable { .. }), "{error:?}");
    println!("    {error}");
    let hap = fixture("hap/hap1.mov");
    let error = failed(&hap);
    assert_eq!(
        error,
        Error::Unsupported {
            path: hap.clone(),
            format: "HAP video".into()
        }
    );
    assert_eq!(
        error.to_string(),
        "“hap1.mov” uses HAP video, which this Mac can’t play."
    );
    let audio = fixture("tone.m4a");
    assert_eq!(failed(&audio), Error::NoVideo(audio.clone()));
}

fn one_player_is_heard_at_a_time() {
    let media = media();
    let open = |exclusive| {
        let p = Player::open(
            &media,
            &fixture("h264-aac.mp4"),
            PlayerOptions {
                exclusive_audio: exclusive,
                volume: 0.01,
                ..Default::default()
            },
        );
        ready(&p);
        p
    };
    let (a, b, c) = (open(true), open(true), open(false));
    let settle = || std::thread::sleep(Duration::from_millis(120));
    a.play();
    settle();
    assert!(a.is_audible());
    b.play();
    settle();
    assert!(b.is_audible() && !a.is_audible(), "b took the sound from a");
    c.play();
    settle();
    assert!(c.is_audible() && b.is_audible(), "c mixes with the others");
    b.set_muted(true);
    settle();
    assert!(!b.is_audible() && !a.is_audible());
    a.set_muted(false);
    settle();
    assert!(a.is_audible(), "unmuting a playing player takes the sound");
    for p in [&a, &b, &c] {
        p.pause();
    }
}

fn a_rotated_clip_plays_upright() {
    let media = media();
    // Red over blue, 360×160, stored as a 160×360 quarter turn clockwise
    // with a display matrix that turns it back (`-noautorotate` keeps FFmpeg
    // from turning the pixels instead).
    let clip = support::generated(
        "rotated.mov",
        &[
            "-noautorotate",
            "-display_rotation",
            "90",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=360x80:d=1[a];color=c=blue:s=360x80:d=1[b];[a][b]vstack,transpose=1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ],
    );
    let player = Player::open(
        &media,
        &clip,
        PlayerOptions {
            drawn: 400.,
            ..Default::default()
        },
    );
    ready(&player);
    let info = player.info().unwrap().clone();
    assert_eq!((info.width, info.height), (360, 160), "the upright size");
    let frame = next_frame(&player, Duration::from_secs(5));
    let (w, h) = frame.picture.size();
    assert_eq!((w, h), (360, 160), "never above the source");
    for x in [w / 8, w / 2, 7 * w / 8] {
        let top = pixel(&media, &frame.picture, x, h / 4);
        let bottom = pixel(&media, &frame.picture, x, 3 * h / 4);
        assert!(top[2] > 180 && top[0] < 90, "red on top at {x}: {top:?}");
        assert!(
            bottom[0] > 180 && bottom[2] < 90,
            "blue below at {x}: {bottom:?}"
        );
    }
}
