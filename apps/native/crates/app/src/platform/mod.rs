use std::path::PathBuf;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub(crate) use mac::*;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;

/// Opens an agent's sign-in page in the person's browser.
pub fn open_sign_in(url: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    return pm_agents::account::open_in_browser(url);
    #[cfg(not(target_os = "macos"))]
    open_url(url).then_some(()).ok_or_else(|| "The browser could not be opened.".to_owned())
}

static TERMINATE: std::sync::OnceLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> =
    std::sync::OnceLock::new();
static TERMINATE_HEARD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Call first in `main`, before any thread exists: every thread inherits
/// SIGTERM blocked, and one waits for it, so SIGTERM runs the quit path
/// ([`terminations`]) instead of killing the process mid-write.
pub fn route_sigterm() {
    ignore_user_signals();
    let tx = TERMINATE
        .get_or_init(|| async_channel::bounded(1))
        .0
        .clone();
    // SAFETY: plain signal-set calls on a local set, before other threads.
    let set = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    };
    let _ = std::thread::Builder::new()
        .name("pm-sigterm".into())
        .spawn(move || {
            loop {
                let mut signal = 0;
                // SAFETY: waits on the blocked set built above.
                if unsafe { libc::sigwait(&set, &mut signal) } != 0 {
                    continue;
                }
                if !TERMINATE_HEARD.load(std::sync::atomic::Ordering::Acquire) {
                    // No window yet, so nothing is open to close; ends
                    // without exit handlers, as the signal's limit does.
                    crate::quit_limit::stop_jobs_and_exit(0);
                }
                // Bounded here, not on the main thread: a quit already under
                // way and stuck there would otherwise never hear it.
                crate::quit_limit::signalled();
                let _ = tx.try_send(());
            }
        });
}
/// SIGUSR1 and SIGUSR2 terminate a process by default, and other tools send
/// them to apps they take for Electron (to open its inspector): the editor
/// would vanish without saving. A no-op handler, not `SIG_IGN`, so a child
/// process gets the default back at `exec`.
pub(crate) fn ignore_user_signals() {
    extern "C" fn ignore(_: libc::c_int) {}
    for signal in [libc::SIGUSR1, libc::SIGUSR2] {
        // SAFETY: installs an async-signal-safe handler that does nothing.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = ignore as extern "C" fn(libc::c_int) as libc::sighandler_t;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

/// SIGTERMs from [`route_sigterm`], for the quit coordinator.
pub fn terminations() -> async_channel::Receiver<()> {
    TERMINATE_HEARD.store(true, std::sync::atomic::Ordering::Release);
    TERMINATE
        .get_or_init(|| async_channel::bounded(1))
        .1
        .clone()
}

/// An open sheet that takes `.cube` files.
pub fn lut_file(window: &pm_shell::OsWindowRef) -> async_channel::Receiver<Option<PathBuf>> {
    typed_file(window, "Choose a .cube or .3dl LUT", &["cube", "3dl"])
}

/// Import CDL…'s open panel: an ASC CDL file.
pub fn cdl_file(window: &pm_shell::OsWindowRef) -> async_channel::Receiver<Option<PathBuf>> {
    typed_file(
        window,
        "Choose an ASC CDL (.cc, .cdl or .ccc)",
        &["cc", "cdl", "ccc"],
    )
}

pub fn paths(
    window: &pm_shell::OsWindowRef,
    save: bool,
) -> async_channel::Receiver<Option<PathBuf>> {
    paths_named(window, save, "Project.pmv")
}
pub fn paths_named(
    window: &pm_shell::OsWindowRef,
    save: bool,
    name: &str,
) -> async_channel::Receiver<Option<PathBuf>> {
    paths_named_in(window, save, name, None)
}

/// Only a release build that no lane launched opens URLs.
pub(crate) fn opens_urls(debug: bool, lane: bool) -> bool {
    !debug && !lane
}

/// Import Media: several items at once, filtered to `extensions` when it has any.
pub fn import_paths(
    window: &pm_shell::OsWindowRef,
    folders: bool,
    multiple: bool,
    extensions: &[&str],
) -> async_channel::Receiver<Vec<PathBuf>> {
    choose_paths(window, folders, multiple, extensions, "Import")
}

/// What Paste finds for the importer on the pasteboard.
#[derive(Debug, PartialEq)]
pub enum PastedMedia {
    /// Files copied in Finder, or handed over as files by another app.
    Files(Vec<PathBuf>),
    /// A copied picture (a screenshot, an image from a browser) in the
    /// pasteboard's own encoding: PNG, else TIFF.
    Image { data: Vec<u8>, png: bool },
}

/// Files for the Agent panel's Add Attachments.
pub fn attach_paths(window: &pm_shell::OsWindowRef) -> async_channel::Receiver<Vec<PathBuf>> {
    choose_paths(window, false, true, &[], "Attach")
}

/// A folder result is Finder-only. Recheck the folder and its direct
/// children on the file worker in case a link replaced either since listing.
pub fn reply_document(
    path: &std::path::Path,
    folder: bool,
    parent: Option<&std::path::Path>,
) -> Result<PathBuf, &'static str> {
    const MOVED: &str = "That file or folder couldn’t be found. It may have moved.";
    let directory = |p: &std::path::Path| {
        if !p.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Err(MOVED);
        }
        p.canonicalize().map_err(|_| MOVED)
    };
    if folder {
        return directory(path);
    }
    let file = media_document(path)?;
    if let Some(parent) = parent
        && (file.parent() != Some(directory(parent)?.as_path())
            || !path.symlink_metadata().is_ok_and(|m| m.is_file()))
    {
        return Err(MOVED);
    }
    Ok(file)
}

/// Strips a trailing `:line` or `:line:col` suffix from a path string.
fn strip_line_col_suffix(raw: &str) -> Option<&str> {
    let (prefix, last) = raw.rsplit_once(':')?;
    if last.is_empty() || !last.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some((earlier, prev)) = prefix.rsplit_once(':') {
        if !prev.is_empty() && prev.bytes().all(|b| b.is_ascii_digit()) && !earlier.is_empty() {
            return Some(earlier);
        }
    }
    (!prefix.is_empty()).then_some(prefix)
}

/// Resolves a `file://` URL, absolute path, or `~/…` path (with optional
/// `#L10-L20` fragment or `:line[:col]` suffix) to a filesystem path.
pub(crate) fn resolve_local_link_path(
    raw: &str,
    home: Option<&std::path::Path>,
) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    let candidate = if let Ok(parsed) = url::Url::parse(trimmed) {
        if parsed.scheme() != "file" {
            return None;
        }
        parsed.to_file_path().ok()?
    } else {
        let without_fragment = trimmed.split('#').next().unwrap_or(trimmed);
        if let Some(rest) = without_fragment.strip_prefix("~/") {
            home?.join(rest)
        } else if without_fragment.starts_with('/') && !without_fragment.starts_with("//") {
            PathBuf::from(without_fragment)
        } else {
            return None;
        }
    };
    if candidate.exists() {
        return Some(candidate);
    }
    if let Some(as_str) = candidate.to_str() {
        if let Some(stripped) = strip_line_col_suffix(as_str) {
            let trimmed_path = PathBuf::from(stripped);
            if trimmed_path.exists() {
                return Some(trimmed_path);
            }
        }
    }
    Some(candidate)
}

/// What a click on a link to a local file or folder does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocalLink {
    /// Opens in Powermove.
    Project,
    /// Opens in the default text editor, whatever app its own type has.
    Text,
    /// Opens in the default app for its type, which shows the file and runs
    /// nothing in it.
    Document,
    /// Opens as a folder in Finder.
    Folder,
    /// Is selected in Finder and never opened.
    Reveal,
}
/// What a link opens, by the end of the file's name. Media opens by its
/// content ([`media_document`]). Everything else is only shown in Finder:
/// apps, scripts, installers, and documents that can carry macros.
const LINKS: &[(LocalLink, &str)] = &[
    (LocalLink::Project, "pmv"),
    (
        LocalLink::Text,
        "txt text log md markdown json jsonl yaml yml toml xml srt vtt html htm css scss \
         js mjs cjs jsx ts mts cts tsx svelte vue rs swift c h cc cpp hpp m mm java kt go sql \
         glsl vert frag wgsl metal hlsl",
    ),
    (
        LocalLink::Document,
        "pdf rtf csv tsv docx xlsx pptx pages numbers key zip cube 3dl ttf otf ttc",
    ),
];
/// The start of the file holds no zero byte, which text never does.
fn is_text(path: &std::path::Path) -> bool {
    use std::io::Read;
    let mut start = vec![];
    std::fs::File::open(path)
        .and_then(|file| file.take(4096).read_to_end(&mut start))
        .is_ok_and(|_| !start.contains(&0))
}

pub fn history_labels(undo: Option<&str>, redo: Option<&str>) {
    pm_shell::history_titles(undo, redo);
}

/// PNG sequences choose a parent directory; publication owns a fresh child
/// folder, so existing frames are never overwritten.
/// Development builds only: `--save-dir <dir>` (`PM_NATIVE_REVIEW_SAVE_DIR`)
/// answers the export destination with `<dir>/<suggested name>` and shows no
/// panel. The save panel runs out of process, so background review checks
/// can't drive it; this lets them prove the sheet, render and file end to end.
fn review_destination(name: &str) -> Option<PathBuf> {
    let dir = std::env::var_os("PM_NATIVE_REVIEW_SAVE_DIR").filter(|_| cfg!(debug_assertions))?;
    let name = PathBuf::from(name).file_name()?.to_owned();
    Some(PathBuf::from(dir).join(name))
}
/// Development review launches choose export destinations without a panel.
pub fn reviewing_saves() -> bool {
    review_destination("x").is_some()
}
thread_local! {
    /// Where this session last exported to.
    static LAST_EXPORT_FOLDER: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}
pub fn last_export_folder() -> Option<PathBuf> {
    LAST_EXPORT_FOLDER.with(|last| last.borrow().clone())
}
/// Remembers where an export went, for the next one's panel.
pub fn exported_to(destination: &std::path::Path) {
    if let Some(folder) = destination.parent() {
        LAST_EXPORT_FOLDER.with(|l| *l.borrow_mut() = Some(folder.to_path_buf()));
    }
}

#[cfg(test)]
mod signal_tests {
    #[test]
    fn a_stray_sigusr1_or_sigusr2_does_not_end_the_app() {
        super::ignore_user_signals();
        // SAFETY: raising a signal whose handler was just installed.
        unsafe {
            assert_eq!(libc::raise(libc::SIGUSR1), 0);
            assert_eq!(libc::raise(libc::SIGUSR2), 0);
        }
        // Still here. A child gets the default back at exec.
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", "kill -USR1 $$; sleep 1"])
            .status()
            .unwrap();
        assert!(!status.success(), "the default action ends the child");
    }
}

#[cfg(target_os = "macos")]
pub(crate) type QuitGuard = objc2::rc::Retained<QuitDelegate>;

#[cfg(target_os = "linux")]
mod date;
#[cfg(target_os = "linux")]
pub(crate) use date::{Date, date};

const MEDIA_REFUSED: &str = "That file isn’t an image, video or sound, so it wasn’t opened.";
fn media_file(path: &std::path::Path) -> Result<PathBuf, &'static str> {
    use std::os::unix::fs::PermissionsExt;
    const MOVED: &str = "That file couldn’t be found. It may have moved.";
    let resolved = std::fs::canonicalize(path).map_err(|_| MOVED)?;
    let metadata = std::fs::symlink_metadata(&resolved).map_err(|_| MOVED)?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o111 != 0 {
        return Err(MEDIA_REFUSED);
    }
    Ok(resolved)
}

pub(crate) fn local_link(resolved: &std::path::Path) -> LocalLink {
    use std::os::unix::fs::PermissionsExt;
    let Ok(metadata) = std::fs::symlink_metadata(resolved) else {
        return LocalLink::Reveal;
    };
    if metadata.is_dir() {
        #[cfg(target_os = "macos")]
        return mac::directory_link(resolved);
        #[cfg(target_os = "linux")]
        return LocalLink::Folder;
    }
    if !metadata.is_file() || metadata.permissions().mode() & 0o111 != 0 {
        return LocalLink::Reveal;
    }
    let end = resolved
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let listed = LINKS
        .iter()
        .find(|(_, ends)| ends.split_whitespace().any(|e| e == end))
        .map(|(link, _)| *link);
    match listed {
        Some(LocalLink::Text) if !is_text(resolved) => {}
        Some(link) => return link,
        None => {}
    }
    if media_document(resolved).is_ok() {
        LocalLink::Document
    } else {
        LocalLink::Reveal
    }
}
