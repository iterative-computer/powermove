//! The pipelines the driver compiled, kept between runs, and the slowest of
//! them made off the drawing thread. Vulkan's drivers take seconds over the
//! pass that reads video; Metal keeps its own programs, so the Mac has none
//! of this.
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

/// First in the file: what wrote it. Then a hash of the rest.
const MAGIC: &[u8; 8] = b"PMPIPES1";
const HEAD: usize = MAGIC.len() + blake3::OUT_LEN;
/// A file larger than this is not one of ours.
const MOST_BYTES: u64 = 256 << 20;

/// A device's pipelines and the file they are kept in.
pub(crate) struct Kept {
    device: wgpu::Device,
    cache: wgpu::PipelineCache,
    file: PathBuf,
    /// The pipelines made ([`wgpu::Device::cached_pipelines`]) when it was
    /// last written.
    saved: Mutex<u64>,
}
impl Kept {
    /// Gives `device` the pipelines kept in `dir` for this card, driver and
    /// build of the engine. A file that is damaged or another's is not read.
    pub(crate) fn open(device: &wgpu::Device, dir: &Path) -> Option<Arc<Self>> {
        Self::open_in(device, dir, "pipelines")
    }
    /// The same for a job's device, written when the job drops it. Jobs have a
    /// folder of their own, as each process writes its file whole; the first
    /// begins with the viewer's.
    pub(crate) fn open_for_job(device: &wgpu::Device, dir: &Path) -> Option<OfJob> {
        Self::open_in(device, dir, "pipelines-jobs").map(OfJob)
    }
    fn open_in(device: &wgpu::Device, dir: &Path, folder: &str) -> Option<Arc<Self>> {
        if !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
            return None;
        }
        let name = name(&device.adapter_info(), &build());
        let file = dir.join(folder).join(&name);
        let data = read(&file).or_else(|| read(&dir.join("pipelines").join(&name)));
        // SAFETY: the data is what this same driver gave, by the file's name
        // and its hash; wgpu and the driver check their own headers too, and
        // start empty from what they don't take (`fallback`).
        let cache = unsafe {
            device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                label: Some("pm pipelines"),
                data: data.as_deref(),
                fallback: true,
            })
        };
        device.set_pipeline_cache(cache.clone());
        Some(Arc::new(Self {
            device: device.clone(),
            cache,
            file,
            saved: Mutex::new(0),
        }))
    }
    /// Whether pipelines were made since it was last written.
    pub(crate) fn grew(&self) -> bool {
        self.device.cached_pipelines() != *self.saved.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Writes them, if there are new ones. Takes milliseconds: not on the
    /// drawing thread.
    pub(crate) fn save(&self) {
        let mut saved = self.saved.lock().unwrap_or_else(PoisonError::into_inner);
        let made = self.device.cached_pipelines();
        if made == *saved {
            return;
        }
        *saved = made;
        if let Some(data) = self.cache.get_data()
            && let Err(error) = write(&self.file, &data)
        {
            eprintln!("The compiled pipelines were not kept: {error}");
        }
    }
}

pub(crate) struct OfJob(Arc<Kept>);
impl Drop for OfJob {
    fn drop(&mut self) {
        self.0.save();
    }
}

/// One file for a card, its driver and a build of the engine.
fn name(info: &wgpu::AdapterInfo, build: &str) -> String {
    let card = format!(
        "{:?} {:x} {:x} {} {}",
        info.backend, info.vendor, info.device, info.driver, info.driver_info
    );
    let [build, card] = [build, &card].map(|key| blake3::hash(key.as_bytes()).to_hex());
    format!("{}-{}", &build[..16], &card[..16])
}
/// This build: its version, and its program's size and time, which tell two
/// builds of one version apart.
fn build() -> String {
    let program = std::env::current_exe().and_then(std::fs::metadata).ok();
    let made = program.as_ref().and_then(|program| program.modified().ok());
    let size = program.as_ref().map(std::fs::Metadata::len);
    format!("{} {size:?} {made:?}", env!("CARGO_PKG_VERSION"))
}
fn read(file: &Path) -> Option<Vec<u8>> {
    if std::fs::metadata(file).ok()?.len() > MOST_BYTES {
        return None;
    }
    let mut bytes = std::fs::read(file).ok()?;
    let sound = bytes.len() > HEAD
        && bytes.starts_with(MAGIC)
        && bytes[MAGIC.len()..HEAD] == *blake3::hash(&bytes[HEAD..]).as_bytes();
    sound.then(|| bytes.split_off(HEAD))
}
/// Whole or not at all. The files of other builds go; those of this one stay,
/// as the window may be on another card than an export.
fn write(file: &Path, data: &[u8]) -> std::io::Result<()> {
    let dir = file.parent().expect("a file in a folder");
    std::fs::create_dir_all(dir)?;
    // A device replaced while it still made pipelines writes the same file.
    static ALONE: Mutex<()> = Mutex::new(());
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let part = file.with_extension(format!("{}.part", std::process::id()));
    let mut bytes = Vec::with_capacity(HEAD + data.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(blake3::hash(data).as_bytes());
    bytes.extend_from_slice(data);
    std::fs::write(&part, bytes)?;
    std::fs::rename(&part, file)?;
    let build = file.file_name().and_then(|name| name.to_str()?.split('-').next());
    for other in std::fs::read_dir(dir)?.flatten() {
        let name = other.file_name();
        let same = name.to_str().is_some_and(|name| name.split('-').next() == build && !name.ends_with(".part"));
        if !same {
            let _ = std::fs::remove_file(other.path());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_cut_or_foreign_file_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pipelines").join("mine");
        assert_eq!(read(&file), None, "none yet");
        let data: Vec<u8> = (0..5000u32).map(|n| (n % 251) as u8).collect();
        write(&file, &data).unwrap();
        assert_eq!(read(&file).as_deref(), Some(&data[..]));

        let whole = std::fs::read(&file).unwrap();
        for at in [0, MAGIC.len(), HEAD, whole.len() - 1] {
            let mut bytes = whole.clone();
            bytes[at] ^= 1;
            std::fs::write(&file, bytes).unwrap();
            assert_eq!(read(&file), None, "byte {at} changed");
        }
        for length in [0, 5, HEAD, whole.len() - 1] {
            std::fs::write(&file, &whole[..length]).unwrap();
            assert_eq!(read(&file), None, "cut to {length}");
        }

        // Another build's file goes when this one's is written, but not what
        // the same build kept for another card.
        let older = file.with_file_name("older-card");
        let beside = file.with_file_name("mine-other");
        std::fs::write(&older, &whole).unwrap();
        std::fs::write(&beside, &whole).unwrap();
        write(&file, &data).unwrap();
        assert!(file.exists() && beside.exists() && !older.exists());
    }

    #[test]
    fn another_driver_card_or_build_has_another_file() {
        let gpu = pm_gpu::Gpu::new("pipelines name").unwrap();
        let mine = name(&gpu.info, "1");
        assert_eq!(mine, name(&gpu.info, "1"));
        assert_ne!(mine, name(&gpu.info, "2"));
        let mut other = gpu.info.clone();
        other.driver_info.push('x');
        assert_ne!(mine, name(&other, "1"));
        let mut other = gpu.info.clone();
        other.device += 1;
        assert_ne!(mine, name(&other, "1"));
    }

    /// A job's first file begins with what the viewer kept, and neither
    /// writes the other's.
    #[test]
    fn a_job_begins_with_the_viewers_pipelines() {
        let dir = tempfile::tempdir().unwrap();
        let gpu = pm_gpu::Gpu::new("pipelines viewer").unwrap();
        let viewer = Kept::open(&gpu.device, dir.path()).expect("Vulkan keeps pipelines");
        let renderer = pm_render::Renderer::new(gpu.device.clone(), gpu.queue.clone());
        renderer.prewarm_source(wgpu::TextureFormat::Rgba8Unorm).expect("not made yet")();
        viewer.save();
        let kept = std::fs::read(&viewer.file).unwrap();

        let gpu = pm_gpu::Gpu::new("pipelines job").unwrap();
        let job = Kept::open_for_job(&gpu.device, dir.path()).unwrap();
        // (Mesa's own cache keeps what it compiled; its Vulkan one stays empty.)
        let begun = job.0.cache.get_data().unwrap().len();
        assert!(begun * 2 > kept.len() - HEAD, "{begun} of {} bytes", kept.len());
        let renderer = pm_render::Renderer::new(gpu.device.clone(), gpu.queue.clone());
        renderer.prewarm_source(wgpu::TextureFormat::Rgba16Float).expect("not made yet")();
        let file = job.0.file.clone();
        assert_ne!(file, viewer.file);
        drop(job);
        let after = read(&file).unwrap().len();
        eprintln!("{}: a job began with {begun} bytes and left {after}", gpu.info.name);
        assert!(after >= begun, "{after}");
        assert_eq!(std::fs::read(&viewer.file).unwrap(), kept);
    }

    /// The pass that reads video, made by a device of its own each time: with
    /// nothing kept, with what the first kept, and with that file damaged.
    /// Prints what each took.
    #[test]
    fn kept_pipelines_come_back_and_a_damaged_file_is_made_anew() {
        let dir = tempfile::tempdir().unwrap();
        let make = |what: &str| {
            let gpu = pm_gpu::Gpu::new("pipelines kept").unwrap();
            let kept = Kept::open(&gpu.device, dir.path()).expect("Vulkan keeps pipelines");
            let renderer = pm_render::Renderer::new(gpu.device.clone(), gpu.queue.clone());
            let format = wgpu::TextureFormat::Rgba8Unorm;
            let started = std::time::Instant::now();
            renderer.prewarm_source(format).expect("not made yet")();
            eprintln!("{}: source pass, {what}: {:?}", gpu.info.name, started.elapsed());
            assert!(renderer.prewarm_source(format).is_none(), "made once");
            assert!(kept.grew());
            kept.save();
            assert!(!kept.grew());
            kept.file.clone()
        };
        let file = make("nothing kept");
        assert!(read(&file).is_some());
        make("kept");
        let mut bytes = std::fs::read(&file).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0xff;
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(read(&file), None);
        make("damaged");
        assert!(read(&file).is_some(), "a sound one is in its place");
    }
}
