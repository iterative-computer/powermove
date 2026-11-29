//! Cloud media (files on demand: iCloud Drive and other File Providers), as
//! v1's `core/cloud-media.ts`. A linked original whose bytes are still in the
//! cloud is not read on open (reading would download it unasked): it stays
//! offline until the person agrees to download it, or has turned on
//! “Automatically download cloud media when opening projects”. Downloads run
//! off the main thread; the status line shows their progress, and each file
//! joins the project as it lands.
use crate::session::Controller;
use gpui::Context;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

/// v1's checkbox and Settings label.
pub const PREFERENCE: &str = "Automatically download cloud media when opening projects";

/// Where cloud files are asked about and downloaded. The platform answers in
/// the app; tests and on-screen checks use [`Fixture`] so nothing touches a
/// real cloud account.
pub trait CloudFiles: Send + Sync {
    /// The provider's name (`iCloud`, `Cloud`) when `path` is cloud-only.
    fn provider(&self, path: &Path) -> Option<String>;
    /// Brings `path` local. Blocking; `progress(done, total)` as bytes arrive.
    fn download(&self, path: &Path, progress: &dyn Fn(u64, u64)) -> Result<(), String>;
}

/// macOS: a dataless file (`SF_DATALESS`) is a cloud placeholder. Reading it
/// through to the end makes its File Provider download it.
struct Platform;
const SF_DATALESS: u32 = 0x4000_0000;
/// The file `path` resolves to (through any symlinks) and its `st_flags`:
/// a link to a placeholder is a placeholder, whatever the link's own flags.
fn target_flags(path: &Path) -> Option<(PathBuf, u32)> {
    use std::os::macos::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    meta.is_file().then(|| {
        let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        (resolved, meta.st_flags())
    })
}
impl CloudFiles for Platform {
    fn provider(&self, path: &Path) -> Option<String> {
        let (resolved, flags) = target_flags(path)?;
        (flags & SF_DATALESS != 0).then(|| {
            if resolved
                .to_string_lossy()
                .contains("/Library/Mobile Documents/")
            {
                "iCloud".into()
            } else {
                "Cloud".into()
            }
        })
    }
    fn download(&self, path: &Path, progress: &dyn Fn(u64, u64)) -> Result<(), String> {
        use std::io::Read;
        let total = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
        let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut buffer = vec![0u8; 4 << 20];
        let mut done = 0u64;
        loop {
            let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            done += n as u64;
            progress(done.min(total), total);
        }
        if done < total {
            return Err("The file ended before it finished downloading.".into());
        }
        Ok(())
    }
}

/// A stand-in cloud for tests and on-screen checks (`PM_CLOUD_FIXTURE` names
/// a JSON file: `{"cloud": [paths], "fail": [paths], "ms": 1500}`). Listed
/// files read as cloud-only until a download, which takes `ms` and reports
/// progress; `fail` ones fail.
pub struct Fixture {
    cloud: Mutex<BTreeSet<PathBuf>>,
    fail: BTreeSet<PathBuf>,
    ms: u64,
}
impl Fixture {
    pub fn new(cloud: &[PathBuf], fail: &[PathBuf], ms: u64) -> Self {
        Self {
            cloud: Mutex::new(cloud.iter().cloned().collect()),
            fail: fail.iter().cloned().collect(),
            ms,
        }
    }
    fn load(file: &Path) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
        let paths = |k: &str| -> Vec<PathBuf> {
            v[k].as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p.as_str().map(PathBuf::from))
                .collect()
        };
        Some(Self::new(
            &paths("cloud"),
            &paths("fail"),
            v["ms"].as_u64().unwrap_or(1500),
        ))
    }
}
impl CloudFiles for Fixture {
    fn provider(&self, path: &Path) -> Option<String> {
        self.cloud
            .lock()
            .unwrap()
            .contains(path)
            .then(|| "iCloud".into())
    }
    fn download(&self, path: &Path, progress: &dyn Fn(u64, u64)) -> Result<(), String> {
        let steps = 10;
        for i in 1..=steps {
            std::thread::sleep(std::time::Duration::from_millis(self.ms / steps));
            progress(i, steps);
            if self.fail.contains(path) && i == steps / 2 {
                return Err("The connection was lost.".into());
            }
        }
        self.cloud.lock().unwrap().remove(path);
        Ok(())
    }
}

/// The app's cloud: the platform's, or the fixture a development run names.
pub fn files() -> Arc<dyn CloudFiles> {
    static FILES: OnceLock<Arc<dyn CloudFiles>> = OnceLock::new();
    FILES
        .get_or_init(|| {
            if cfg!(debug_assertions)
                && let Some(fixture) =
                    std::env::var_os("PM_CLOUD_FIXTURE").and_then(|f| Fixture::load(Path::new(&f)))
            {
                return Arc::new(fixture);
            }
            Arc::new(Platform)
        })
        .clone()
}

/// One cloud-only original the resolver left out: asset id, file, provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cloud {
    pub id: String,
    pub path: PathBuf,
    pub provider: String,
}

/// What this window is doing about cloud media.
#[derive(Default)]
pub struct State {
    /// Documents whose cloud media was offered (asked once per open, as v1).
    asked: BTreeSet<(String, u64)>,
    /// Files downloading now.
    downloading: BTreeSet<PathBuf>,
}

/// Independent File Provider downloads overlap, bounded so one batch does
/// not crowd out the rest of the app.
const DOWNLOADS_AT_ONCE: usize = 3;

#[derive(Debug)]
enum CloudEvent {
    Progress(PathBuf, u64, u64),
    Finished(PathBuf, Result<(), String>),
}

fn download_one(
    file: &Cloud,
    cloud: &Arc<dyn CloudFiles>,
    events: &async_channel::Sender<CloudEvent>,
) {
    let result = cloud.download(&file.path, &|done, total| {
        let _ = events.try_send(CloudEvent::Progress(file.path.clone(), done, total));
    });
    let _ = events.try_send(CloudEvent::Finished(file.path.clone(), result));
}

/// Downloads `files` with a small ordered worker pool. Completion events can
/// be in completion order rather than selection order: each file joins the
/// project as soon as it lands.
fn download_batch(
    files: &[Cloud],
    cloud: Arc<dyn CloudFiles>,
    events: async_channel::Sender<CloudEvent>,
) {
    if files.len() == 1 {
        download_one(&files[0], &cloud, &events);
        return;
    }
    let workers = files.len().min(DOWNLOADS_AT_ONCE);
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let (cloud, events) = (cloud.clone(), events.clone());
            let next = &next;
            scope.spawn(move || {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(file) = files.get(index) else { break };
                    download_one(file, &cloud, &events);
                }
            });
        }
    });
}

fn progress_line(
    total_files: usize,
    finished: usize,
    active: &BTreeMap<PathBuf, (u64, u64)>,
    noun: &str,
    provider: &str,
) -> Option<String> {
    let (done, total): (u64, u64) = active
        .values()
        .fold((0, 0), |(done, total), (a, b)| (done + a, total + b));
    if total == 0 {
        return None;
    }
    let pct = (done as f64 / total as f64 * 100.).round();
    let count = if total_files > 1 {
        format!("{finished} of {total_files} finished, ")
    } else {
        String::new()
    };
    Some(format!(
        "Downloading {noun} from {provider}… {count}{pct:.0}%"
    ))
}

/// v1's prompt copy.
pub fn prompt(files: &[Cloud]) -> (String, String) {
    let n = files.len();
    let mut info = "These files are stored in the cloud and need to be downloaded to use them in this project.\n\n".to_string();
    let names: Vec<String> = files
        .iter()
        .take(8)
        .map(|f| {
            f.path
                .file_name()
                .map_or_else(|| f.id.clone(), |n| n.to_string_lossy().into_owned())
        })
        .collect();
    info.push_str(&names.join("\n"));
    if n > 8 {
        info.push_str(&format!("\n…and {} more", n - 8));
    }
    let message = if n == 1 {
        "Download cloud media?".into()
    } else {
        format!("Download {n} cloud media files?")
    };
    (message, info)
}

impl Controller {
    /// The resolver found cloud-only originals for the open document: download
    /// them when the person said to always, else ask once for this open.
    pub(crate) fn offer_cloud_media(&mut self, found: Vec<Cloud>, cx: &mut Context<Self>) {
        let found: Vec<Cloud> = found
            .into_iter()
            .filter(|c| !self.cloud.downloading.contains(&c.path))
            .collect();
        let (Some(session), Some(p)) = (&self.session, &self.published) else {
            return;
        };
        let key = (session.project.clone(), p.snapshot.doc_id);
        if found.is_empty() || !self.cloud.asked.insert(key) {
            return;
        }
        let automatic = self
            .kernel
            .state()
            .settings
            .get("autoDownloadCloudMedia")
            .and_then(pm_model::Value::as_bool)
            == Some(true);
        if automatic {
            return self.download_cloud_media(found, cx);
        }
        use crate::alert::{Alert, Button};
        let (message, info) = prompt(&found);
        let alert = Alert::new(
            message,
            info,
            vec![
                Button::new("Download", true).default(),
                Button::new("Not Now", false).cancel(),
            ],
        );
        let checkbox: std::rc::Rc<
            std::cell::RefCell<Option<objc2::rc::Retained<objc2_app_kit::NSButton>>>,
        > = Default::default();
        let keep = checkbox.clone();
        let answer = alert.sheet_with(&self.host.borrow().window.clone(), move |a| {
            a.setShowsSuppressionButton(true);
            if let Some(b) = a.suppressionButton() {
                b.setTitle(&objc2_foundation::NSString::from_str(PREFERENCE));
                *keep.borrow_mut() = Some(b);
            }
        });
        cx.spawn(async move |this, cx| {
            let download = answer.recv().await == Ok(Some(true));
            let always = checkbox
                .borrow()
                .as_ref()
                .is_some_and(|b| b.state() == objc2_app_kit::NSControlStateValueOn);
            let _ = this.update(cx, |v, cx| {
                // Checking the box opts into later openings even when this
                // batch waits (v1).
                if always {
                    drop(
                        v.kernel
                            .state_transaction(pm_kernel::state::StateTransaction {
                                expected_revision: None,
                                ops: vec![pm_kernel::state::StateOp::Setting {
                                    key: "autoDownloadCloudMedia".into(),
                                    value: Some(pm_model::Value::Bool(true)),
                                }],
                            }),
                    );
                }
                if download {
                    v.download_cloud_media(found, cx);
                } else {
                    v.note("Some media is still in the cloud.".into(), cx);
                }
            });
        })
        .detach();
    }
    /// Downloads `files` one after another off the main thread; the status line
    /// follows, and each file is resolved into the project as it lands.
    fn download_cloud_media(&mut self, files: Vec<Cloud>, cx: &mut Context<Self>) {
        let cloud = self::files();
        for f in &files {
            self.cloud.downloading.insert(f.path.clone());
        }
        let total = files.len();
        let provider = files
            .first()
            .map_or("the cloud".into(), |f| f.provider.clone());
        let noun = if total == 1 {
            "1 file".into()
        } else {
            format!("{total} files")
        };
        self.note(format!("Downloading {noun} from {provider}…"), cx);
        cx.spawn(async move |this, cx| {
            let names: BTreeMap<PathBuf, String> = files
                .iter()
                .map(|f| {
                    (
                        f.path.clone(),
                        f.path
                            .file_name()
                            .map_or_else(|| f.id.clone(), |n| n.to_string_lossy().into_owned()),
                    )
                })
                .collect();
            let batch = files.clone();
            let (events, rx) = async_channel::unbounded();
            let job = cx
                .background_executor()
                .spawn(async move { download_batch(&batch, cloud, events) });
            let mut done = 0;
            let mut active = BTreeMap::new();
            let mut shown = std::time::Instant::now();
            while let Ok(event) = rx.recv().await {
                match event {
                    CloudEvent::Progress(path, a, b) => {
                        active.insert(path, (a, b));
                        if shown.elapsed().as_millis() >= 250
                            && let Some(line) =
                                progress_line(total, done, &active, &noun, &provider)
                        {
                            shown = std::time::Instant::now();
                            let _ = this.update(cx, |v, cx| v.note(line, cx));
                        }
                    }
                    CloudEvent::Finished(path, result) => {
                        active.remove(&path);
                        let name = names
                            .get(&path)
                            .cloned()
                            .unwrap_or_else(|| path.display().to_string());
                        let _ = this.update(cx, |v, cx| {
                            v.cloud.downloading.remove(&path);
                            match result {
                                Ok(()) => {
                                    done += 1;
                                    v.resolve_media_again(cx);
                                }
                                Err(e) => v.note(format!("Could not restore “{name}” · {e}"), cx),
                            }
                        });
                    }
                }
            }
            job.await;
            let _ = this.update(cx, |v, cx| {
                if done == total {
                    v.note(format!("{done} of {total} downloaded"), cx);
                }
            });
        })
        .detach();
    }
    /// Resolves the open document's media again without retiring what shows
    /// (a file that came down from the cloud joins the catalog).
    fn resolve_media_again(&mut self, cx: &mut Context<Self>) {
        self.media_refresh.retry();
        self.refresh_media(cx);
    }
}
#[cfg(test)]
mod tests {
    use super::{
        Cloud, CloudEvent, CloudFiles, Fixture, download_batch, progress_line, prompt, target_flags,
    };
    use std::{
        collections::BTreeMap,
        path::PathBuf,
        sync::{Arc, Condvar, Mutex},
    };

    #[test]
    fn a_symlinked_original_is_judged_by_the_file_it_points_to() {
        // No test can make a real placeholder (only a File Provider sets
        // SF_DATALESS), so a flag only the target carries stands in for it.
        const UF_HIDDEN: u32 = 0x8000;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("Mobile Documents").join("clip.mov");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"clip").unwrap();
        let status = std::process::Command::new("/usr/bin/chflags")
            .arg("hidden")
            .arg(&target)
            .status()
            .unwrap();
        assert!(status.success());
        let link = dir.path().join("link.mov");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let (resolved, flags) = target_flags(&link).unwrap();
        assert_eq!(resolved, std::fs::canonicalize(&target).unwrap());
        assert_ne!(flags & UF_HIDDEN, 0, "the link's own flags were read");
        assert!(
            target_flags(dir.path()).is_none(),
            "a folder is never a cloud file"
        );
    }

    #[test]
    fn the_fixture_cloud_downloads_with_progress_and_fails_what_it_names() {
        let (a, b) = (PathBuf::from("/x/a.mov"), PathBuf::from("/x/b.mov"));
        let cloud = Fixture::new(&[a.clone(), b.clone()], std::slice::from_ref(&b), 20);
        assert_eq!(cloud.provider(&a).as_deref(), Some("iCloud"));
        let seen = std::sync::Mutex::new(vec![]);
        cloud
            .download(&a, &|x, y| seen.lock().unwrap().push((x, y)))
            .unwrap();
        assert_eq!(seen.lock().unwrap().last(), Some(&(10, 10)));
        assert_eq!(cloud.provider(&a), None);
        assert!(cloud.download(&b, &|_, _| {}).is_err());
        assert!(cloud.provider(&b).is_some());
    }

    struct PairCloud {
        state: Mutex<(usize, bool)>,
        ready: Condvar,
    }
    impl CloudFiles for PairCloud {
        fn provider(&self, _: &std::path::Path) -> Option<String> {
            None
        }
        fn download(&self, _: &std::path::Path, progress: &dyn Fn(u64, u64)) -> Result<(), String> {
            let mut state = self.state.lock().unwrap();
            state.0 += 1;
            if state.0 == 2 {
                state.1 = true;
                self.ready.notify_all();
            }
            let started = std::time::Instant::now();
            while !state.1 {
                let left = std::time::Duration::from_secs(1).saturating_sub(started.elapsed());
                if left.is_zero() {
                    return Err("the downloads never overlapped".into());
                }
                let (next, _) = self.ready.wait_timeout(state, left).unwrap();
                state = next;
            }
            progress(1, 1);
            Ok(())
        }
    }

    #[test]
    fn independent_cloud_downloads_overlap_and_all_report_completion() {
        let cloud = Arc::new(PairCloud {
            state: Mutex::new((0, false)),
            ready: Condvar::new(),
        });
        let files: Vec<Cloud> = ["a.mov", "b.mov"]
            .into_iter()
            .map(|name| Cloud {
                id: name.into(),
                path: PathBuf::from(format!("/x/{name}")),
                provider: "iCloud".into(),
            })
            .collect();
        let (events, rx) = async_channel::unbounded();
        download_batch(&files, cloud, events);
        let mut finished = vec![];
        while let Ok(event) = rx.try_recv() {
            if let CloudEvent::Finished(_, result) = event {
                finished.push(result);
            }
        }
        assert_eq!(finished.len(), 2);
        assert!(finished.into_iter().all(|result| result.is_ok()));
    }

    #[test]
    fn parallel_progress_counts_finished_files_and_active_bytes() {
        let active = BTreeMap::from([
            (PathBuf::from("/x/a.mov"), (50, 100)),
            (PathBuf::from("/x/b.mov"), (25, 100)),
        ]);
        assert_eq!(
            progress_line(4, 1, &active, "4 files", "iCloud").as_deref(),
            Some("Downloading 4 files from iCloud… 1 of 4 finished, 38%")
        );
        assert_eq!(
            progress_line(1, 0, &active, "1 file", "iCloud").as_deref(),
            Some("Downloading 1 file from iCloud… 38%")
        );
        assert!(progress_line(2, 0, &BTreeMap::new(), "2 files", "iCloud").is_none());
    }

    #[test]
    fn the_prompt_names_up_to_eight_files() {
        let files: Vec<Cloud> = (0..10)
            .map(|i| Cloud {
                id: format!("a{i}"),
                path: PathBuf::from(format!("/x/clip{i}.mov")),
                provider: "iCloud".into(),
            })
            .collect();
        let (message, info) = prompt(&files);
        assert_eq!(message, "Download 10 cloud media files?");
        assert!(info.contains("clip7.mov") && !info.contains("clip8.mov"));
        assert!(info.ends_with("…and 2 more"));
        assert_eq!(prompt(&files[..1]).0, "Download cloud media?");
    }
}
