//! `pm-movie <folder> <out>`: the finished video of a folder a Mac packed,
//! checked, or nothing (`docs/engine/whole-video.md`).
//!
//! It tells its progress and why it stopped in numbers on the standard output;
//! words for a person go to the standard error. SIGTERM and SIGINT cancel it.
//! What an earlier one left half made next to `out` is removed first.

use std::io::{Stdout, Write, stdout};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use pm_export::atomic::{clean_ledger, set_ledger};
use pm_frames::movie::{Code, Lines, Stopped, make};
use pm_frames::{Sent, Work};
use pm_render::Renderer;

static CANCEL: AtomicBool = AtomicBool::new(false);

static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);
/// When something was last told, in seconds since [`STARTED`].
static TOLD: AtomicU64 = AtomicU64::new(0);

/// The standard output, and when it was last written to.
struct Out(Stdout);

impl Write for Out {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        TOLD.store(STARTED.elapsed().as_secs(), Ordering::Relaxed);
        self.0.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// Ends the program at once, for what no `Err` comes back from: a card that
/// ran out of memory or never finishes.
fn end(code: Code, words: String) -> ! {
    Lines(Out(stdout())).stopped(&Stopped::new(code, ""), &CANCEL);
    eprintln!("pm-movie: {words}");
    std::process::exit(1)
}

/// Ends the program when nothing is told for as long as `PM_MOVIE_PATIENCE`
/// says, in seconds: a picture is told of when it is done.
fn watch() {
    let patience = std::env::var("PM_MOVIE_PATIENCE").ok().and_then(|s| s.parse().ok());
    let patience: u64 = patience.unwrap_or(15 * 60);
    LazyLock::force(&STARTED);
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let since = STARTED.elapsed().as_secs().saturating_sub(TOLD.load(Ordering::Relaxed));
            if since > patience {
                end(Code::TooSlow, format!("nothing was finished for {since} s"));
            }
        }
    });
}

extern "C" fn cancel(_: libc::c_int) {
    CANCEL.store(true, Ordering::Relaxed);
}

/// Where another process opens the folder's files (`docs/engine/walls.md`),
/// `POWERMOVE_OPENERS` says how many connections to it there are. A number
/// that isn't one, or connections that aren't there, are no reason to open
/// them here.
fn opener(folder: &Path) -> Result<(), Stopped> {
    let Some(links) = std::env::var_os("POWERMOVE_OPENERS") else { return Ok(()) };
    let links = links.to_str().and_then(|n| n.parse().ok()).ok_or("not a number".to_owned());
    links
        .and_then(|n| {
            let links = pm_frames::link::handed(n).map_err(|e| e.to_string())?;
            pm_frames::link::open_elsewhere(folder, links).map_err(|e| e.to_string())
        })
        .map_err(|e| Stopped::new(Code::Folder, format!("the opener: {e}")))
}

/// A renderer that draws as one without Metal and fonts does, on a Mac too.
fn renderer() -> Result<Renderer, Stopped> {
    let gpu = pm_gpu::Gpu::without_msl("pm-movie")
        .map_err(|e| Stopped::new(Code::NoCard, e.to_string()))?;
    eprintln!("{} ({:?})", gpu.info.name, gpu.info.backend);
    gpu.device.on_uncaptured_error(Arc::new(|error| match error {
        wgpu::Error::OutOfMemory { .. } => end(Code::NoRoom, error.to_string()),
        _ => panic!("{error}"),
    }));
    Ok(Renderer::new(gpu.device, gpu.queue))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [folder, out] = args.as_slice() else {
        eprintln!("pm-movie <folder> <out>");
        return ExitCode::from(2);
    };
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let handler = cancel as extern "C" fn(libc::c_int);
        // SAFETY: the handler only stores to an atomic.
        unsafe { libc::signal(signal, handler as libc::sighandler_t) };
    }
    let Ok(out) = std::path::absolute(out) else {
        return ExitCode::from(2);
    };
    let (folder, out) = (Path::new(folder), out.as_path());
    let ledger = out.with_file_name(".pm-movie");
    clean_ledger(&ledger);
    set_ledger(Some(ledger.clone()));
    let mut lines = Lines(Out(stdout()));
    watch();
    let work = Work::new();
    let made = opener(folder)
        .and_then(|()| Sent::open(folder, &work, &CANCEL).map_err(Stopped::from))
        .and_then(|sent| make(&sent, out, renderer()?, &CANCEL, &mut lines));
    drop(work);
    // Empty now, unless another one is at work.
    let _ = std::fs::remove_dir(&ledger);
    match made {
        Ok(made) => {
            lines.finished(&made, &CANCEL);
            ExitCode::SUCCESS
        }
        Err(stopped) => {
            lines.stopped(&stopped, &CANCEL);
            eprintln!("pm-movie: {}", stopped.words);
            ExitCode::FAILURE
        }
    }
}
