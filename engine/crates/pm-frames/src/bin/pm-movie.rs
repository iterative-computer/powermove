//! `pm-movie <folder> <out>`: the finished video of a folder a Mac packed,
//! checked, or nothing (`docs/engine/whole-video.md`).
//!
//! It tells its progress and why it stopped in numbers on the standard output;
//! words for a person go to the standard error. SIGTERM and SIGINT cancel it.
//! What an earlier one left half made next to `out` is removed first.

use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use pm_export::atomic::{clean_ledger, set_ledger};
use pm_frames::movie::{Code, Lines, Stopped, make};
use pm_frames::{Sent, Work};
use pm_render::Renderer;

static CANCEL: AtomicBool = AtomicBool::new(false);

extern "C" fn cancel(_: libc::c_int) {
    CANCEL.store(true, Ordering::Relaxed);
}

/// A renderer that draws as one without Metal and fonts does, on a Mac too.
fn renderer() -> Result<Renderer, Stopped> {
    let gpu = pm_gpu::Gpu::without_msl("pm-movie")
        .map_err(|e| Stopped::new(Code::NoCard, e.to_string()))?;
    eprintln!("{} ({:?})", gpu.info.name, gpu.info.backend);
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
    let mut lines = Lines(std::io::stdout());
    let work = Work::new();
    let made = Sent::open(folder, &work, &CANCEL)
        .map_err(Stopped::from)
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
