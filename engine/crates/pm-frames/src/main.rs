//! `pm-frames <folder> <out> [--floats] [--portable] <seconds>...`: a PNG for
//! each time, named by it, drawn from a folder a Mac packed and nothing else.
//! Exits 3, naming what it is, when something cannot be drawn here.
//!
//! `--portable` draws on a Mac as a machine without Metal does; `--floats`
//! writes the values beside each PNG.

use std::path::Path;
use std::process::ExitCode;

use pm_frames::{Frames, Sent, Stop, save};
use pm_render::Renderer;

const USAGE: &str = "pm-frames <folder> <out> [--floats] [--portable] <seconds>...";

fn run(args: &[String]) -> Result<(), Stop> {
    let (flags, rest): (Vec<_>, Vec<_>) = args.iter().partition(|a| a.starts_with("--"));
    let has = |name: &str| flags.iter().any(|f| *f == name);
    let [folder, out, times @ ..] = rest.as_slice() else {
        return Err(Stop::Folder(USAGE.into()));
    };
    if let Some(unknown) = flags
        .iter()
        .find(|f| !["--floats", "--portable"].contains(&f.as_str()))
    {
        return Err(Stop::Folder(format!("{unknown}? {USAGE}")));
    }
    let gpu = if has("--portable") {
        pm_gpu::Gpu::without_msl("pm-frames")
    } else {
        pm_gpu::Gpu::new("pm-frames")
    }
    .map_err(|e| Stop::Failed(e.to_string()))?;
    eprintln!("{} ({:?})", gpu.info.name, gpu.info.backend);
    let work = std::env::temp_dir().join(format!("pm-frames-{}", std::process::id()));
    let _work = Work(&work);
    let sent = Sent::open(Path::new(folder), &work)?;
    let mut renderer = Renderer::new(gpu.device, gpu.queue);
    sent.equip(&mut renderer)?;
    let mut frames = Frames::new(sent.job.clone(), renderer)?;
    for time in times {
        let seconds = time
            .parse::<f64>()
            .map_err(|_| Stop::Folder(format!("{time:?} is not a time. {USAGE}")))?;
        let started = std::time::Instant::now();
        let frame = frames.draw(seconds)?;
        let drawn = started.elapsed().as_secs_f64() * 1e3;
        save(&frame, Path::new(out), time, has("--floats"))?;
        println!("{time} s: {}x{} in {drawn:.0} ms", frame.width, frame.height);
    }
    Ok(())
}

/// The names of image sequences, gone when the program ends.
struct Work<'a>(&'a Path);

impl Drop for Work<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.0);
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(stop) => {
            eprintln!("pm-frames: {stop}");
            match stop {
                Stop::CannotDraw(_) => ExitCode::from(3),
                _ => ExitCode::FAILURE,
            }
        }
    }
}
