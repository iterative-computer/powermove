//! Warm Vulkan on a separate model in the editor. An already open Vulkan
//! process doesn't see new disk cache entries from another process.
use super::{runtime, store};
use std::{
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

static STOP: AtomicBool = AtomicBool::new(false);
static PROBE: Mutex<()> = Mutex::new(());
// One worker drains requests in order, so the recognizer is ready before
// the optional word timing graph starts compiling.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Pending,
    Ready,
    Unavailable,
}
static MODELS: Mutex<Vec<(PathBuf, State)>> = Mutex::new(Vec::new());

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
        if let Some(file) = store().and_then(|s| s.aligner_file()) {
            request(&file);
        }
    });
}

/// Always return immediately. Until the probe succeeds, use the CPU.
pub(super) fn request(file: &Path) -> bool {
    let Some(service) = crate::transcripts::get() else {
        return false;
    };
    let mut models = MODELS.lock().unwrap();
    if let Some((_, state)) = models.iter().find(|(path, _)| path == file) {
        return *state == State::Ready;
    }
    let running = models.iter().any(|(_, state)| *state == State::Pending);
    models.push((file.to_owned(), State::Pending));
    if running {
        return false;
    }
    let spawned = std::thread::Builder::new()
        .name("pm-prepare-speech".into())
        .spawn(move || {
            // On Linux nice applies to the calling thread alone.
            // SAFETY: no pointers or borrowed data.
            unsafe { libc::nice(10) };
            while !STOP.load(Ordering::Relaxed) {
                let Some(file) = MODELS
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(_, state)| *state == State::Pending)
                    .map(|(path, _)| path.clone())
                else {
                    break;
                };
                std::thread::sleep(Duration::from_millis(500));
                let _one = PROBE.lock().unwrap();
                if STOP.load(Ordering::Relaxed) || service.busy() {
                    continue;
                }
                let cancel = AtomicBool::new(false);
                let ready = file.is_file()
                    && std::thread::scope(|scope| {
                        let task = scope.spawn(|| probe(&file, &cancel));
                        while !task.is_finished() {
                            if STOP.load(Ordering::Relaxed) || service.busy() {
                                cancel.store(true, Ordering::Relaxed);
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        matches!(task.join(), Ok(Ok(())))
                    });
                if cancel.load(Ordering::Relaxed) {
                    continue;
                }
                let mut models = MODELS.lock().unwrap();
                if let Some((_, state)) = models.iter_mut().find(|(path, _)| *path == file) {
                    *state = if ready {
                        State::Ready
                    } else {
                        State::Unavailable
                    };
                }
                if !models.iter().any(|(_, state)| *state == State::Pending) {
                    break;
                }
            }
        });
    if spawned.is_err() {
        models.pop();
    }
    false
}

/// Drop the probe model before the GPU library tears down its device.
pub(super) fn stop() {
    STOP.store(true, Ordering::Relaxed);
    drop(PROBE.lock());
}

/// Transcribe.cpp has no readiness query. Exercise three encoder sizes
/// at idle. Drop weights and scratch buffers as soon as they finish.
fn probe(file: &Path, cancel: &AtomicBool) -> anyhow::Result<()> {
    // NVIDIA won't create the parent of its own cache directory.
    if let Some(cache) = std::env::var_os("XDG_CACHE_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache")))
    {
        std::fs::create_dir_all(cache)?;
    }
    let runtime = runtime().map_err(|_| anyhow::anyhow!("Missing speech runtime"))?;
    if file.extension().is_some_and(|ext| ext == "safetensors") {
        let aligner = pm_transcribe::align::Aligner::load(runtime, file, false)
            .map_err(anyhow::Error::msg)?;
        anyhow::ensure!(aligner.prepare(cancel), "Word timing unavailable on Vulkan");
        return Ok(());
    }
    let mut model = runtime.model(file, 1)?;
    anyhow::ensure!(
        model.backend()?.starts_with("Vulkan"),
        "No Vulkan speech backend"
    );
    for n in [64_000, 104_000, 392_000] {
        anyhow::ensure!(!cancel.load(Ordering::Relaxed), "Interrupted");
        let samples: Vec<f32> = (0..n).map(|i| ((i % 64) as f32 - 32.) / 512.).collect();
        match model.run(&samples, None, cancel) {
            Ok(_) | Err(pm_transcribe::runtime::Error::Partial(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    anyhow::ensure!(
        model.backend()?.starts_with("Vulkan"),
        "Speech fell back to CPU"
    );
    Ok(())
}
