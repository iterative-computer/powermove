//! What another process opens is what this one would have opened: every file
//! of `engine/fixtures`, read here first and then through `pm-open`.

use std::collections::BTreeMap;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use pm_audio::SourceCache;
use pm_frames::contract::{Asset, ENGINE, FILES, Hash, MANIFEST, Manifest, VERSION};
use pm_frames::link;
use pm_frames::reading::Reading;
use pm_media::clip::ClipTiming;
use pm_media::decode::DecodePurpose;
use pm_media::decode::service::{DecodeService, MediaSource, ServiceConfig};
use pm_media::image::{self, Rendition};
use pm_media::pool::FramePool;
use pm_protocol::color::{OutputColor, Precision};
use pm_protocol::common::{FrameRate, Size, TickRange, Ticks};
use pm_protocol::priority::{AlphaOutput, ExportFormat, ExportSettings, QualityTier};

const LINKS: usize = 4;

fn fixtures(folder: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let kind = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
        if path.is_dir() {
            fixtures(&path, out);
        } else if !["md", "json", "sh", "txt", "py"].contains(&kind) {
            out.push(path);
        }
    }
    out.sort();
}

/// A folder's manifest for an empty project with `files`.
fn manifest(files: &[PathBuf], put: impl Fn(&[u8]) -> Hash) -> Manifest {
    let project = put(br#"{"assets":{},"compId":"main","comps":{"main":{"layers":[]}}}"#);
    let settings = ExportSettings {
        format: ExportFormat::PngSequence { sixteen_bit: false },
        alpha: AlphaOutput::None,
        quality: QualityTier::High,
        size: Size::new(64, 36),
        frame_rate: FrameRate::new(30, 1),
        range: TickRange { start: Ticks::ZERO, end: Ticks::new(1).unwrap() },
        audio: false,
        audio_index_playhead: None,
        motion_blur: true,
        color: OutputColor::SrgbImage,
        precision: Precision::Float16,
        dither: false,
        draft_from_proxies: false,
        delivery: Default::default(),
    };
    let asset = |path: &PathBuf| {
        let file = Hash::try_from(path.file_name().unwrap().to_str().unwrap().to_owned()).unwrap();
        (file.to_string(), Asset::File { reads: Reading::of(path).unwrap(), file })
    };
    let assets: BTreeMap<_, _> = files.iter().map(asset).collect();
    let listed = assets.values().flat_map(Asset::files).cloned().chain([project.clone()]);
    Manifest {
        version: VERSION,
        engine: ENGINE.into(),
        composition: "main".into(),
        saving_app_version: None,
        settings,
        solid: Default::default(),
        text: project.clone(),
        project,
        definitions: None,
        layers: None,
        left_out: Default::default(),
        files: listed.map(|hash| (hash, 1)).collect(),
        assets,
    }
}

/// Everything there is to know about a file, in words.
fn look(path: &Path) -> Vec<String> {
    let reading = Reading::of(path);
    let mut all = vec![format!("{reading:?}")];
    let pool = FramePool::new(0);
    // As a texture inside a model.
    let inside = image::read_bytes(&std::fs::read(path).unwrap(), &pool);
    let inside = inside.map(|still| (still.frame.md5_hex().unwrap(), format!("{still:?}")));
    all.push(format!("{inside:?}"));
    for rendition in [Rendition::Hdr, Rendition::SdrBase] {
        let still = image::read_with(path, &pool, rendition).map(|still| {
            (still.frame.md5_hex().unwrap(), still.frame.format.clone(), format!("{still:?}"))
        });
        all.push(format!("{still:?}"));
    }
    all.push(format!("{:?} {:?}", image::animation(path), image::has_gain_map(path)));
    if reading.unwrap().get("kind") != Some(&"movie".into()) {
        return all;
    }
    all.push(match pm_media::probe::probe(path) {
        Ok(mut probed) => {
            // How long it took.
            probed.index.iter_mut().for_each(|index| index.stats.build_ms = 0.0);
            probed.probe.video.iter_mut().for_each(|video| video.index.build_ms = 0.0);
            format!("{:?} {:?}", probed.probe, probed.index)
        }
        Err(e) => format!("{e:?}"),
    });
    let sound = SourceCache::new(64 << 20, 1);
    sound.set_blocking_lengths(true);
    for timing in [ClipTiming::Legacy, ClipTiming::Presentation] {
        let read = sound.open_as(path, None, timing).and_then(|source| {
            let mut words = format!("{:?} {}", source.info, source.lead());
            for start in [40_000, 0, 1_000] {
                let mut out = vec![vec![0f32; 5_000]; source.channels()];
                let mut slices: Vec<_> = out.iter_mut().map(Vec::as_mut_slice).collect();
                sound.read(&source, start, 5_000, &mut slices, true)?;
                let bytes: Vec<u8> = out.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
                words += &format!(" {}", Hash::of(&bytes));
            }
            Ok(words)
        });
        all.push(format!("{read:?}"));
    }
    let movie = match MediaSource::open(path) {
        Ok(movie) => movie,
        Err(e) => {
            all.push(format!("{e:?}"));
            return all;
        }
    };
    let service = DecodeService::new(ServiceConfig::default());
    for purpose in [DecodePurpose::Display, DecodePurpose::Export] {
        let mut session = service.session(&movie, 1, purpose).unwrap();
        let last = movie.index.frames.len() - 1;
        // Back and forth, so that it seeks.
        for n in [last, 0, 1, 2, last / 2, last] {
            all.push(match session.frame(n.min(last)) {
                Ok(frame) => format!(
                    "{n} {} {} {:?} {:?}",
                    frame.pts,
                    frame.md5_hex().unwrap(),
                    frame.format,
                    frame.color
                ),
                Err(e) => format!("{n} {e:?}"),
            });
        }
    }
    all
}

/// `pm-open` for a folder. From here on this process opens nothing itself.
fn open_elsewhere(folder: &Path) -> Child {
    let (ours, theirs): (Vec<_>, Vec<_>) = (0..LINKS).map(|_| UnixStream::pair().unwrap()).unzip();
    let mut open = Command::new(env!("CARGO_BIN_EXE_pm-open"));
    open.arg(folder).arg(LINKS.to_string());
    let handles: Vec<_> = theirs.iter().map(AsRawFd::as_raw_fd).collect();
    // SAFETY: only calls that are allowed between a fork and an exec.
    unsafe {
        open.pre_exec(move || {
            for (n, fd) in handles.iter().enumerate() {
                // Out of the way of the numbers they get.
                let high = libc::fcntl(*fd, libc::F_DUPFD_CLOEXEC, 200);
                if high == -1 || libc::dup2(high, link::FIRST + n as i32) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let open = open.spawn().unwrap();
    drop(theirs);
    link::open_elsewhere(folder, ours).unwrap();
    open
}

#[test]
fn a_file_opened_elsewhere_reads_the_same() {
    let folder = std::env::temp_dir().join(format!("pm-link-{}", std::process::id()));
    std::fs::create_dir_all(folder.join(FILES)).unwrap();
    let mut files = vec![];
    fixtures(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures"), &mut files);
    let mut there = vec![];
    for file in &files {
        let bytes = std::fs::read(file).unwrap();
        let path = Hash::of(&bytes).path(&folder);
        std::fs::write(&path, bytes).unwrap();
        there.push(path);
    }
    // A Mac reads all of them, and says so before anything is sent.
    let reads: Vec<_> = there.iter().map(|path| Reading::of(path).is_ok()).collect();
    assert!(!cfg!(target_os = "macos") || !reads.contains(&false));
    let mut read = reads.iter();
    files.retain(|_| *read.next().unwrap());
    let mut read = reads.iter();
    there.retain(|_| *read.next().unwrap());
    std::fs::write(folder.join(FILES).join("not a hash"), "x").unwrap();
    let put = |bytes: &[u8]| {
        let hash = Hash::of(bytes);
        std::fs::write(hash.path(&folder), bytes).unwrap();
        hash
    };
    std::fs::write(folder.join(MANIFEST), manifest(&there, put).to_bytes()).unwrap();
    let shader = || {
        let source = "precision mediump float; void main() { gl_FragColor = vec4(0.25); }";
        format!("{:?}", pm_glsl::compiler::prepare(source, 0, Duration::from_secs(20)))
    };
    let (here, compiled) = (there.iter().map(|path| look(path)).collect::<Vec<_>>(), shader());

    let mut open = open_elsewhere(&folder);

    for ((file, path), here) in files.iter().zip(&there).zip(&here) {
        let elsewhere = look(path);
        for (a, b) in here.iter().zip(&elsewhere) {
            let same = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
            let from = |text: &str| text[same.saturating_sub(80)..].chars().take(200).collect::<String>();
            assert!(a == b, "{}:\n{}\n{}", file.display(), from(a), from(b));
        }
        assert_eq!(here.len(), elsewhere.len(), "{}", file.display());
    }
    assert_eq!(compiled, shader());
    // Nothing else can be asked for, and nothing is opened here instead.
    for other in [folder.join(FILES).join("not a hash"), files[0].clone()] {
        assert!(image::read(&other, &FramePool::new(0)).unwrap_err().is_unsupported());
    }
    // With the other side gone nothing hangs.
    open.kill().unwrap();
    open.wait().unwrap();
    for _ in 0..LINKS + 1 {
        image::read(&there[0], &FramePool::new(0)).unwrap_err();
    }
    let _ = std::fs::remove_dir_all(&folder);
}

/// What the way between the two costs: every frame of `PM_FOOTAGE`, a sent
/// folder, read as an export reads them, here and then elsewhere.
#[test]
#[ignore = "takes a folder with a lot of footage, by itself"]
fn how_long_footage_takes() {
    let folder = PathBuf::from(std::env::var_os("PM_FOOTAGE").unwrap());
    let manifest = Manifest::open(&folder).unwrap();
    let movies: Vec<_> = manifest.assets.values().flat_map(Asset::files).map(|file| file.path(&folder)).collect();
    let all = || {
        let service = DecodeService::new(ServiceConfig::default());
        let (started, bytes) = (Instant::now(), AtomicU64::new(0));
        std::thread::scope(|scope| {
            for (n, path) in movies.iter().enumerate() {
                let (service, bytes) = (&service, &bytes);
                scope.spawn(move || {
                    let movie = MediaSource::open(path).unwrap();
                    let mut session = service.session(&movie, n as u64, DecodePurpose::Export).unwrap();
                    for n in 0..movie.index.frames.len() {
                        bytes.fetch_add(session.frame(n).unwrap().bytes() as u64, Ordering::Relaxed);
                    }
                });
            }
        });
        let (seconds, bytes) = (started.elapsed().as_secs_f64(), bytes.into_inner() as f64);
        println!("{:.1} GB of pixels in {seconds:.2} s", bytes / 1e9);
    };
    (0..2).for_each(|_| all());
    let mut open = open_elsewhere(&folder);
    println!("elsewhere");
    (0..2).for_each(|_| all());
    open.kill().unwrap();
    open.wait().unwrap();
}
