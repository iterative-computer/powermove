//! Vulkan builds pipelines lazily. Exercise the model in a separate process:
//! a real request need never queue behind compilation, and even a shader
//! compiler which ignores cancellation can be stopped for playback. Exiting
//! releases all its device memory. Only the driver's normal cache persists.
use super::{Runtime, runtime_dir, store};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, OnceLock, atomic::AtomicBool},
    time::{Duration, Instant},
};

pub(crate) const FLAG: &str = "--prepare-speech";
static MODELS: Mutex<Vec<(PathBuf, bool)>> = Mutex::new(Vec::new());

/// Opening the captions panel or a project with captions is a hint. Don't
/// look up the model on every frame, or load it just for launching the app.
pub(crate) fn likely() {
    static FIRST: OnceLock<()> = OnceLock::new();
    FIRST.get_or_init(|| {
        if let Some((model, dir)) = store().and_then(|s| s.model_for(true))
            && let Some(file) = model.files.first()
        {
            request(&dir.join(&file.name));
        }
    });
}

/// Always return immediately. Until both processes succeed, use the CPU.
pub(super) fn request(file: &Path) -> bool {
    let Some(service) = crate::transcripts::get() else {
        return false;
    };
    let mut models = MODELS.lock().unwrap();
    if let Some((_, ready)) = models.iter().find(|(path, _)| path == file) {
        return *ready;
    }
    models.push((file.to_owned(), false));
    drop(models);
    let file = file.to_owned();
    let _ = std::thread::Builder::new()
        .name("pm-prepare-speech".into())
        .spawn(move || {
            // Don't load multiple models together during a batch download.
            static ONE: Mutex<()> = Mutex::new(());
            let _one = ONE.lock().unwrap();
            if prepare(&file, || service.busy()).unwrap_or(false)
                && let Some((_, ready)) = MODELS
                    .lock()
                    .unwrap()
                    .iter_mut()
                    .find(|(path, _)| *path == file)
            {
                *ready = true;
            }
        });
    false
}

fn prepare(file: &Path, busy: impl Fn() -> bool) -> std::io::Result<bool> {
    let Some(profile) = store().and_then(|s| s.root().parent()?.parent()) else {
        return Ok(false);
    };
    for mode in ["compile", "check"] {
        'idle: loop {
            std::thread::sleep(Duration::from_millis(500));
            if !file.is_file() {
                return Ok(false);
            }
            if busy() {
                continue;
            }
            let mut child = Command::new(std::env::current_exe()?)
                .arg(FLAG)
                .arg(file)
                .arg(mode)
                .arg("--profile")
                .arg(profile)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            let start = Instant::now();
            loop {
                if let Some(status) = child.try_wait()? {
                    if !status.success() {
                        return Ok(false);
                    }
                    break;
                }
                let timeout = start.elapsed() > Duration::from_secs(120);
                if busy() || timeout {
                    let _ = child.kill();
                    child.wait()?;
                    if timeout {
                        return Ok(false);
                    }
                    continue 'idle;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            break;
        }
    }
    Ok(true)
}

/// Only in the helper. Transcribe.cpp has no shader-readiness query. Try
/// three encoder sizes, then check that another process finds the cache.
pub(crate) fn probe(file: &Path, check: bool) -> anyhow::Result<()> {
    // SAFETY: no borrowed data. Lower only this helper's priority and
    // ensure the driver stops if the editor exits in the middle of a run.
    unsafe {
        libc::nice(10);
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
    }
    // NVIDIA won't create the parent of its own cache directory.
    if let Some(cache) = std::env::var_os("XDG_CACHE_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache")))
    {
        std::fs::create_dir_all(cache)?;
    }
    let dir = runtime_dir().ok_or_else(|| anyhow::anyhow!("Missing speech runtime"))?;
    let runtime = Runtime::load(&dir)?;
    let mut model = runtime.model(file, 1)?;
    anyhow::ensure!(
        model.backend()?.starts_with("Vulkan"),
        "No Vulkan speech backend"
    );
    let cancel = AtomicBool::new(false);
    let started = Instant::now();
    for n in [64_000, 104_000, 392_000] {
        let samples: Vec<f32> = (0..n).map(|i| ((i % 64) as f32 - 32.) / 512.).collect();
        match model.run(&samples, None, &cancel) {
            Ok(_) | Err(pm_transcribe::runtime::Error::Partial(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    anyhow::ensure!(
        model.backend()?.starts_with("Vulkan"),
        "Speech fell back to CPU"
    );
    anyhow::ensure!(
        !check || started.elapsed() < Duration::from_secs(3),
        "Shader cache was cold"
    );
    Ok(())
}
