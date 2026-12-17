//! Running yt-dlp and downloading over HTTPS (NSURLSession, so the system's
//! proxy settings apply).
use super::runtime::{self, YT_DLP_SHA256, YT_DLP_SIZE, YT_DLP_URL};
use super::{
    Cancel, Metadata, PROGRESS_TEMPLATE, Plan, Progress, Runtime, Stage, error_from,
    parse_metadata, parse_progress, plan, watch_url,
};
use crate::{Error, Result};
use block2::RcBlock;
use objc2_foundation::{
    NSError, NSHTTPURLResponse, NSString, NSURL, NSURLResponse, NSURLSession,
    NSURLSessionConfiguration,
};
use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// How long yt-dlp may take to answer with a video's details.
const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a stopped yt-dlp has to end before it is killed.
const GRACE: Duration = Duration::from_secs(2);

/// A downloaded video.
#[derive(Clone, Debug, PartialEq)]
pub struct Download {
    /// `<folder>/<video id>.mp4`.
    pub path: PathBuf,
    /// Seconds.
    pub duration: Option<f64>,
    pub width: u32,
    pub height: u32,
    pub fps: Option<f64>,
    pub audio: bool,
}

/// Fetches YouTube videos with yt-dlp.
#[derive(Clone, Debug)]
pub struct YouTube {
    runtime: Runtime,
    cache: Option<PathBuf>,
}

impl YouTube {
    pub fn new(runtime: Runtime) -> Self {
        Self {
            runtime,
            cache: None,
        }
    }

    /// Where yt-dlp keeps what it learns about YouTube's player between runs
    /// (`<profile>/caches/yt-dlp`); without one it keeps nothing.
    pub fn with_cache(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cache = Some(dir.into());
        self
    }

    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    /// The yt-dlp to run, downloading and checking the pinned release first
    /// if it isn't installed (and PATH isn't allowed or has none).
    pub fn prepare(&self, progress: &dyn Fn(Progress), cancel: &Cancel) -> Result<PathBuf> {
        if let Some(binary) = self.runtime.binary() {
            return Ok(binary);
        }
        install(&self.runtime, progress, cancel)
    }

    /// The facts of the video `link` points to.
    pub fn metadata(
        &self,
        link: &str,
        progress: &dyn Fn(Progress),
        cancel: &Cancel,
    ) -> Result<Metadata> {
        let id = super::video_id(link)
            .ok_or_else(|| Error::Video("That link isn’t a YouTube video.".into()))?;
        let binary = self.prepare(progress, cancel)?;
        progress(Progress {
            stage: Stage::Reading,
            fraction: None,
        });
        let mut args = self.common();
        args.extend(["-J".into(), "--".into(), watch_url(&id).into()]);
        let output = run(&binary, &args, cancel, Some(READ_TIMEOUT), &mut |_| {})?;
        if !output.success {
            return Err(error_from(&output.stderr));
        }
        parse_metadata(&output.stdout)
    }

    /// Downloads the video's thumbnail into `folder` as `<id>.jpg` (or the
    /// format YouTube has it in).
    pub fn thumbnail(
        &self,
        metadata: &Metadata,
        folder: &Path,
        cancel: &Cancel,
    ) -> Result<PathBuf> {
        let url = metadata
            .thumbnail
            .as_deref()
            .ok_or_else(|| Error::Video("This video has no thumbnail.".into()))?;
        let ext = url
            .split('?')
            .next()
            .and_then(|u| u.rsplit_once('.'))
            .map(|(_, ext)| ext)
            .filter(|ext| matches!(*ext, "jpg" | "jpeg" | "png" | "webp"))
            .unwrap_or("jpg");
        std::fs::create_dir_all(folder).map_err(|e| Error::from_io(folder, &e))?;
        let target = folder.join(format!("{}.{ext}", metadata.id));
        let partial = folder.join(format!(
            ".{}.{ext}.{}.partial",
            metadata.id,
            crate::unique()
        ));
        let result = download(url, &partial, &|_, _| {}, cancel).and_then(|()| {
            std::fs::rename(&partial, &target).map_err(|e| Error::from_io(&target, &e))
        });
        if result.is_err() {
            let _ = std::fs::remove_file(&partial);
        }
        result.map(|()| target)
    }

    /// Downloads the video into `folder` as `<id>.mp4`: H.264 at most
    /// 1080 lines with AAC sound, picture and sound combined when YouTube
    /// serves them apart. Replaces an earlier download of the same video;
    /// downloads of one video at once keep their pieces apart, and the last
    /// to finish is the one kept.
    pub fn download(
        &self,
        metadata: &Metadata,
        folder: &Path,
        progress: &dyn Fn(Progress),
        cancel: &Cancel,
    ) -> Result<Download> {
        if metadata.live {
            return Err(Error::Video(
                "Live streams can be downloaded once they have ended.".into(),
            ));
        }
        let plan = plan(&metadata.formats)?;
        let binary = self.prepare(progress, cancel)?;
        std::fs::create_dir_all(folder).map_err(|e| Error::from_io(folder, &e))?;
        // Pieces go in a folder of their own beside the result, removed after.
        let work = folder.join(format!(".{}.download-{}", metadata.id, crate::unique()));
        std::fs::create_dir_all(&work).map_err(|e| Error::from_io(&work, &e))?;
        let result = self.fetch(&binary, metadata, &plan, folder, &work, progress, cancel);
        let _ = std::fs::remove_dir_all(&work);
        let path = result?;
        let video = plan.video();
        Ok(Download {
            path,
            duration: metadata.duration,
            width: video.width.unwrap_or(0),
            height: video.height.unwrap_or(0),
            fps: video.fps,
            audio: plan.has_audio(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn fetch(
        &self,
        binary: &Path,
        metadata: &Metadata,
        plan: &Plan,
        folder: &Path,
        work: &Path,
        progress: &dyn Fn(Progress),
        cancel: &Cancel,
    ) -> Result<PathBuf> {
        let target = folder.join(format!("{}.mp4", metadata.id));
        let formats: Vec<&super::Format> = match plan {
            Plan::Single(f) => vec![f],
            Plan::Pair { video, audio } => vec![video, audio],
        };
        let total: u64 = formats.iter().map(|f| f.size.unwrap_or(0)).sum();
        let mut done_before = 0u64;
        let mut files = vec![];
        for format in &formats {
            let name: String = format
                .id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            let file = work.join(format!("{name}.{}", format.ext));
            let mut args = self.common();
            args.extend(
                [
                    "--newline",
                    "--progress",
                    "--no-mtime",
                    "--progress-template",
                    PROGRESS_TEMPLATE,
                    "-f",
                    format.id.as_str(),
                    "-o",
                ]
                .map(OsString::from),
            );
            args.push(file.clone().into_os_string());
            args.extend(["--".into(), watch_url(&metadata.id).into()]);
            let size = format.size;
            let before = done_before;
            let output = run(binary, &args, cancel, None, &mut |line| {
                if let Some((done, of)) = parse_progress(line) {
                    let whole = if total > 0 { total } else { of.unwrap_or(0) };
                    let fraction =
                        (whole > 0).then(|| ((before + done) as f64 / whole as f64).min(1.));
                    progress(Progress {
                        stage: Stage::Downloading,
                        fraction,
                    });
                }
            })?;
            if !output.success {
                return Err(error_from(&output.stderr));
            }
            let got = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
            if got == 0 {
                return Err(Error::Video("yt-dlp finished without the video.".into()));
            }
            done_before += size.unwrap_or(got);
            files.push(file);
        }
        let partial = work.join(format!("{}.mp4", metadata.id));
        match files.as_slice() {
            [single] => {
                std::fs::rename(single, &partial).map_err(|e| Error::from_io(&partial, &e))?
            }
            [video, audio] => {
                progress(Progress {
                    stage: Stage::Combining,
                    fraction: None,
                });
                super::mux(video, audio, &partial, metadata.duration, cancel)?;
            }
            _ => unreachable!("one or two files"),
        }
        std::fs::rename(&partial, &target).map_err(|e| Error::from_io(&target, &e))?;
        Ok(target)
    }

    /// Arguments every run takes: no user configuration, one video, quiet
    /// warnings, and yt-dlp's cache in ours.
    fn common(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = ["--ignore-config", "--no-playlist", "--no-warnings"]
            .map(OsString::from)
            .to_vec();
        match &self.cache {
            Some(dir) => {
                args.push("--cache-dir".into());
                args.push(dir.clone().into_os_string());
            }
            None => args.push("--no-cache-dir".into()),
        }
        args
    }
}

/// Downloads the pinned yt-dlp into the runtime's folder and checks it.
fn install(runtime: &Runtime, progress: &dyn Fn(Progress), cancel: &Cancel) -> Result<PathBuf> {
    let binary = runtime.managed();
    let folder = binary.parent().unwrap_or(runtime.dir()).to_path_buf();
    std::fs::create_dir_all(&folder).map_err(|e| Error::from_io(&folder, &e))?;
    let partial = folder.join(format!(".yt-dlp_macos.{}.partial", crate::unique()));
    let report = |done: u64, of: Option<u64>| {
        progress(Progress {
            stage: Stage::Runtime,
            fraction: Some((done as f64 / of.unwrap_or(YT_DLP_SIZE).max(1) as f64).min(1.)),
        })
    };
    let result = download(YT_DLP_URL, &partial, &report, cancel).and_then(|()| {
        match runtime::verify(&partial, YT_DLP_SHA256, YT_DLP_SIZE) {
            Ok(true) => {}
            Ok(false) => {
                return Err(Error::Video(
                    "The yt-dlp that was downloaded isn’t the release Powermove expects, so it wasn’t used.".into(),
                ));
            }
            Err(e) => return Err(Error::from_io(&partial, &e)),
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| Error::from_io(&partial, &e))?;
        // Checked against its pin, it may run without Gatekeeper's prompt.
        if let Ok(path) = std::ffi::CString::new(partial.as_os_str().as_encoded_bytes()) {
            // SAFETY: two NUL-terminated strings.
            unsafe { libc::removexattr(path.as_ptr(), c"com.apple.quarantine".as_ptr(), libc::XATTR_NOFOLLOW) };
        }
        std::fs::rename(&partial, &binary).map_err(|e| Error::from_io(&binary, &e))
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&partial);
        return result.map(|()| binary);
    }
    runtime::mark_checked(&binary);
    // Earlier releases are no longer run.
    if let Ok(entries) = std::fs::read_dir(runtime.dir()) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let release = name.len() == 10 && name.bytes().all(|b| b.is_ascii_digit() || b == b'.');
            if release && name != super::YT_DLP_VERSION {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    Ok(binary)
}

/// Downloads `url` to `to`, reporting bytes as they arrive.
pub(crate) fn download(
    url: &str,
    to: &Path,
    progress: &dyn Fn(u64, Option<u64>),
    cancel: &Cancel,
) -> Result<()> {
    let address = NSURL::URLWithString(&NSString::from_str(url))
        .ok_or_else(|| Error::Network(format!("{url} isn’t a web address.")))?;
    let configuration = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    configuration.setTimeoutIntervalForRequest(60.);
    let session = NSURLSession::sessionWithConfiguration(&configuration);
    let target = to.to_path_buf();
    let (sender, done) = mpsc::channel::<Result<()>>();
    let block = RcBlock::new(
        move |location: *mut NSURL, response: *mut NSURLResponse, error: *mut NSError| {
            // SAFETY: NSURLSession passes a location, a response and an error,
            // each possibly null.
            let (location, response, error) =
                unsafe { (location.as_ref(), response.as_ref(), error.as_ref()) };
            let result = (|| {
                if let Some(error) = error {
                    return Err(Error::Network(error.localizedDescription().to_string()));
                }
                let status = response
                    .and_then(|r| r.downcast_ref::<NSHTTPURLResponse>())
                    .map(|r| r.statusCode());
                if let Some(status) = status
                    && !(200..300).contains(&status)
                {
                    return Err(Error::Network(format!("the server answered {status}.")));
                }
                let from = location
                    .and_then(|l| l.path())
                    .map(|p| PathBuf::from(p.to_string()))
                    .ok_or_else(|| Error::Network("nothing arrived.".into()))?;
                // The temporary file is deleted when this block returns.
                std::fs::rename(&from, &target)
                    .or_else(|_| std::fs::copy(&from, &target).map(|_| ()))
                    .map_err(|e| Error::from_io(&target, &e))
            })();
            let _ = sender.send(result);
        },
    );
    // SAFETY: a web address and a completion block NSURLSession copies.
    let task = unsafe { session.downloadTaskWithURL_completionHandler(&address, &block) };
    task.resume();
    loop {
        match done.recv_timeout(Duration::from_millis(100)) {
            Ok(result) => {
                session.finishTasksAndInvalidate();
                return result;
            }
            Err(RecvTimeoutError::Timeout) => {
                if cancel.is_cancelled() {
                    task.cancel();
                    session.invalidateAndCancel();
                    let _ = std::fs::remove_file(to);
                    return Err(Error::Cancelled);
                }
                let of = task.countOfBytesExpectedToReceive();
                progress(
                    task.countOfBytesReceived().max(0) as u64,
                    (of > 0).then_some(of as u64),
                );
            }
            Err(RecvTimeoutError::Disconnected) => {
                session.invalidateAndCancel();
                return Err(Error::Network("the download stopped.".into()));
            }
        }
    }
}

struct Output {
    stdout: String,
    stderr: String,
    success: bool,
}

/// Runs yt-dlp in a process group of its own (so stopping it stops every
/// process it started), handing each line it prints to `line`.
fn run(
    binary: &Path,
    args: &[OsString],
    cancel: &Cancel,
    timeout: Option<Duration>,
    line: &mut dyn FnMut(&str),
) -> Result<Output> {
    let mut child = Command::new(binary)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("PYTHONUNBUFFERED", "1")
        .process_group(0)
        .spawn()
        .map_err(|e| Error::Video(format!("yt-dlp couldn’t start: {e}.")))?;
    let (sender, lines) = mpsc::channel::<(bool, String)>();
    for (is_error, pipe) in [
        (
            false,
            child
                .stdout
                .take()
                .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
        ),
        (
            true,
            child
                .stderr
                .take()
                .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
        ),
    ] {
        let Some(pipe) = pipe else {
            continue;
        };
        let sender = sender.clone();
        std::thread::Builder::new()
            .name("storyboard-yt-dlp-output".into())
            .spawn(move || {
                for read in BufReader::new(pipe).lines() {
                    let Ok(read) = read else {
                        break;
                    };
                    if sender.send((is_error, read)).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| Error::Other(format!("A thread couldn’t start: {e}.")))?;
    }
    drop(sender);
    let started = Instant::now();
    let (mut stdout, mut stderr) = (String::new(), String::new());
    loop {
        match lines.recv_timeout(Duration::from_millis(100)) {
            Ok((is_error, text)) => {
                line(&text);
                let out = if is_error { &mut stderr } else { &mut stdout };
                out.push_str(&text);
                out.push('\n');
            }
            Err(RecvTimeoutError::Timeout) => {
                if cancel.is_cancelled() {
                    stop(&mut child);
                    return Err(Error::Cancelled);
                }
                if timeout.is_some_and(|t| started.elapsed() > t) {
                    stop(&mut child);
                    return Err(Error::Network("YouTube took too long to answer.".into()));
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let status = child
        .wait()
        .map_err(|e| Error::Other(format!("yt-dlp couldn’t be followed: {e}.")))?;
    // Anything it left running goes with it.
    // SAFETY: signalling the process group yt-dlp led.
    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
    Ok(Output {
        stdout,
        stderr,
        success: status.success(),
    })
}

/// Asks yt-dlp's process group to end, then ends it.
fn stop(child: &mut Child) {
    let group = -(child.id() as libc::pid_t);
    // SAFETY: signalling the process group yt-dlp leads.
    unsafe { libc::kill(group, libc::SIGTERM) };
    let deadline = Instant::now() + GRACE;
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // SAFETY: as above; its children may outlive it.
    unsafe { libc::kill(group, libc::SIGKILL) };
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for yt-dlp: prints progress, starts a child that would
    /// outlive it, and waits.
    fn script(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("yt-dlp");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn lines_arrive_as_printed_and_errors_say_why() {
        let dir = tempfile::tempdir().unwrap();
        let binary = script(
            dir.path(),
            "echo 'pm-progress 10 100 NA'\necho 'pm-progress 100 100 NA'\necho 'ERROR: [youtube] x: Private video' >&2\nexit 1",
        );
        let mut seen = vec![];
        let output = run(&binary, &[], &Cancel::new(), None, &mut |l| {
            seen.extend(parse_progress(l))
        })
        .unwrap();
        assert_eq!(seen, [(10, Some(100)), (100, Some(100))]);
        assert!(!output.success);
        assert_eq!(
            error_from(&output.stderr).to_string(),
            "This video is private."
        );
    }

    #[test]
    fn cancelling_stops_yt_dlp_and_everything_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("child.pid");
        let binary = script(
            dir.path(),
            &format!(
                "sleep 30 &\necho $! > '{}'\necho started\nwait",
                marker.display()
            ),
        );
        let cancel = Cancel::new();
        let stopper = cancel.clone();
        let started = Instant::now();
        let result = run(&binary, &[], &cancel, None, &mut |l| {
            if l == "started" {
                stopper.cancel();
            }
        });
        assert!(
            matches!(result, Err(Error::Cancelled)),
            "{:?}",
            result.err()
        );
        assert!(started.elapsed() < Duration::from_secs(10));
        let child: libc::pid_t = std::fs::read_to_string(&marker)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        // SAFETY: probing a process id with signal 0.
        let alive = unsafe { libc::kill(child, 0) } == 0;
        assert!(!alive, "the child yt-dlp started was stopped too");
    }

    #[test]
    fn downloads_of_one_video_keep_their_pieces_apart() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = Runtime::new(dir.path().join("runtimes"));
        let binary = runtime.managed();
        let installed = binary.parent().unwrap();
        std::fs::create_dir_all(installed).unwrap();
        let started = dir.path().join("started");
        let finish = dir.path().join("finish");
        // It writes the video where it is told, then waits until both
        // downloads have, so neither finishes while the other's pieces are
        // on disk.
        let body = format!(
            "while [ $# -gt 0 ]; do [ \"$1\" = -o ] && out=\"$2\"; shift; done\n\
             printf video > \"$out\"\necho >> '{}'\n\
             while [ ! -e '{}' ]; do sleep 0.01; done",
            started.display(),
            finish.display()
        );
        std::fs::rename(script(installed, &body), &binary).unwrap();
        runtime::mark_checked(&binary);
        let youtube = YouTube::new(runtime);
        let metadata = Metadata {
            id: "abcdefghijk".into(),
            title: "A video".into(),
            channel: None,
            duration: Some(1.),
            thumbnail: None,
            live: false,
            formats: vec![super::super::Format {
                id: "18".into(),
                ext: "mp4".into(),
                protocol: "https".into(),
                vcodec: "avc1.42001E".into(),
                acodec: "mp4a.40.2".into(),
                width: Some(640),
                height: Some(360),
                fps: Some(30.),
                bitrate: Some(500.),
                size: Some(5),
                drc: false,
                drm: false,
            }],
        };
        let folder = dir.path().join("videos");
        let downloads = std::thread::scope(|s| {
            let downloads: Vec<_> = (0..2)
                .map(|_| s.spawn(|| youtube.download(&metadata, &folder, &|_| {}, &Cancel::new())))
                .collect();
            let deadline = Instant::now() + Duration::from_secs(10);
            while std::fs::read_to_string(&started).map_or(0, |s| s.lines().count()) < 2 {
                assert!(Instant::now() < deadline, "both downloads start");
                std::thread::sleep(Duration::from_millis(5));
            }
            std::fs::write(&finish, b"").unwrap();
            downloads
                .into_iter()
                .map(|d| d.join().unwrap())
                .collect::<Vec<_>>()
        });
        let target = folder.join("abcdefghijk.mp4");
        for download in downloads {
            assert_eq!(download.unwrap().path, target);
        }
        assert_eq!(std::fs::read(&target).unwrap(), b"video");
        let left: Vec<_> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from("abcdefghijk.mp4")]);
    }
}
