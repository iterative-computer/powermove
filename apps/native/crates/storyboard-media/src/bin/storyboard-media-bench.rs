//! Measures what the canvas pays for media: a player's first frame, the
//! cost of `Player::poll` on the canvas's thread, image decodes by bucket
//! and skimming strips. Arguments are clips and images; without any it
//! measures the engine's fixtures.
//!
//! `cargo run --release -p pm-storyboard-media --bin storyboard-media-bench [files…]`
#[cfg(target_os = "macos")]
fn main() {
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSRunLoop};
    let files: Vec<std::path::PathBuf> = std::env::args().skip(1).map(Into::into).collect();
    let worker = std::thread::spawn(move || bench::run(files));
    // AVFoundation posts its players' state to the main run loop.
    while !worker.is_finished() {
        // SAFETY: the default mode; a date 5 ms from now.
        unsafe {
            NSRunLoop::currentRunLoop().runMode_beforeDate(
                NSDefaultRunLoopMode,
                &NSDate::dateWithTimeIntervalSinceNow(0.005),
            );
        }
    }
    if worker.join().is_err() {
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("storyboard-media-bench runs on macOS.");
}

#[cfg(target_os = "macos")]
mod bench {
    use pm_storyboard_media::player::{Player, PlayerOptions, Status};
    use pm_storyboard_media::stills::Stills;
    use pm_storyboard_media::{Media, Priority, host_time, images};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    const VIDEO: &[&str] = &["mov", "mp4", "m4v"];

    pub fn run(files: Vec<PathBuf>) {
        let media = Media::system_default().expect("a Metal device");
        let files = if files.is_empty() { fixtures() } else { files };
        let (clips, stills): (Vec<_>, Vec<_>) = files.into_iter().partition(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| VIDEO.contains(&e.to_ascii_lowercase().as_str()))
        });
        println!(
            "{:<34} {:>10} {:>10} {:>10} {:>10}",
            "clip", "ready ms", "frame ms", "poll p99 µs", "strip ms"
        );
        for clip in &clips {
            player(&media, clip);
        }
        println!();
        println!(
            "{:<34} {:>10} {:>10} {:>10}",
            "image", "256 ms", "1024 ms", "4096 ms"
        );
        for image in &stills {
            decode(&media, image);
        }
    }

    fn fixtures() -> Vec<PathBuf> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../engine/fixtures");
        [
            "h264-aac.mp4",
            "hevc.mov",
            "prores422.mov",
            "still.heic",
            "still.avif",
            "still-jpeg-rgb-baseline.jpg",
            "still-red.png",
        ]
        .iter()
        .map(|name| dir.join(name))
        .collect()
    }

    fn name(path: &Path) -> String {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn ms(d: Duration) -> String {
        format!("{:.1}", d.as_secs_f64() * 1e3)
    }

    fn player(media: &Media, clip: &Path) {
        let opened = Instant::now();
        let player = Player::open(
            media,
            clip,
            PlayerOptions {
                muted: true,
                drawn: 1024.,
                ..Default::default()
            },
        );
        let ready = loop {
            match player.status() {
                Status::Ready => break opened.elapsed(),
                Status::Failed(e) => {
                    println!("{:<34} {e}", name(clip));
                    return;
                }
                Status::Opening if opened.elapsed() > Duration::from_secs(20) => {
                    println!("{:<34} not ready in 20 s", name(clip));
                    return;
                }
                Status::Opening => std::thread::sleep(Duration::from_millis(1)),
            }
        };
        let frame = loop {
            if player.poll(host_time() + 1. / 60.).is_some() {
                break opened.elapsed();
            }
            if opened.elapsed() > Duration::from_secs(20) {
                println!("{:<34} no frame in 20 s", name(clip));
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        // The canvas's side while it plays: one poll a 120 Hz refresh.
        player.play();
        let mut polls = vec![];
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(1) {
            let t = Instant::now();
            let _ = player.poll(host_time() + 1. / 60.);
            polls.push(t.elapsed());
            std::thread::sleep(Duration::from_micros(8_333));
        }
        player.pause();
        polls.sort();
        let p99 = polls[polls.len() * 99 / 100];
        let strip = Instant::now();
        let made = Stills::new(media, None)
            .strip(clip, 32, 256., Priority::Now, None)
            .wait_timeout(Duration::from_secs(60))
            .map(|r| r.map(|_| strip.elapsed()));
        let strip = match made {
            Some(Ok(d)) => ms(d),
            Some(Err(e)) => e.to_string(),
            None => "timeout".into(),
        };
        println!(
            "{:<34} {:>10} {:>10} {:>10.1} {:>10}",
            name(clip),
            ms(ready),
            ms(frame),
            p99.as_secs_f64() * 1e6,
            strip
        );
    }

    fn decode(media: &Media, path: &Path) {
        let times: Vec<String> = [256, 1024, 4096]
            .iter()
            .map(|bucket| {
                let start = Instant::now();
                match images::decode(media, path, *bucket) {
                    Ok(_) => ms(start.elapsed()),
                    Err(e) => e.to_string(),
                }
            })
            .collect();
        println!(
            "{:<34} {:>10} {:>10} {:>10}",
            name(path),
            times[0],
            times[1],
            times[2]
        );
    }
}
