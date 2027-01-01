//! Powermove Preview in the app (`pm_first_launch::preview` holds the rules):
//! the identity is fixed from the bundle first thing in `main`, then, in a
//! Preview build, the write guard goes up and the library is copied from the
//! main app when this is the first launch or the person asked for a copy
//! (Settings › Storage › Copy Library from Powermove…).
use anyhow::{Context, Result};
use pm_first_launch::preview::{self, Guard, Identity};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

/// A failed copy's reason, shown in Settings › Storage.
pub const COPY_ERROR: &str = "preview-copy-error.txt";

/// This process's identity, from its bundle. Development builds may be made
/// Preview without its bundle (`PM_NATIVE_PREVIEW=1`), for lanes and tests.
pub fn identify(info_plist: Option<&str>) -> Identity {
    let identity = if cfg!(debug_assertions)
        && std::env::var_os("PM_NATIVE_PREVIEW").as_deref() == Some(OsStr::new("1"))
    {
        preview::PREVIEW
    } else {
        preview::from_info_plist(info_plist)
    };
    preview::set(identity);
    // Preview is installed by hand: no Check for Updates.
    pm_shell::menu::set_app(identity.name, !identity.preview);
    identity
}

/// A Preview build: the guard, then the copy if one is due. Before anything
/// opens the profile. `profile`: the `--profile` override, if any. Powermove
/// Staging has the guard and nothing to copy.
pub fn start(profile: Option<&Path>, development: bool) -> Result<()> {
    let copies = preview::identity().preview;
    if !copies && !pm_environment::STAGING {
        return Ok(());
    }
    // Only the Mac has a wall to put around the other Powermove's library.
    anyhow::ensure!(cfg!(target_os = "macos"), "{} needs a Mac", preview::identity().name);
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty());
    let own = match (profile, &home) {
        (Some(profile), _) => profile.to_owned(),
        (None, Some(home)) => pm_first_launch::own_profile(&support(Path::new(home))),
        (None, None) => anyhow::bail!("HOME is required"),
    };
    let source = if copies { main_source(home.as_deref(), development) } else { None };
    let mut protected = vec![];
    for home in [real_home(), home.map(PathBuf::from)].into_iter().flatten() {
        let support = support(&home);
        protected.push(pm_first_launch::beta_profile(&support));
        protected.push(support.join(pm_first_launch::ELECTRON_FOLDER));
        if !copies {
            protected.push(support.join(preview::PREVIEW.profile_folder));
        }
    }
    protected.extend(source.clone());
    let resolved = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
    let mine = resolved(&own);
    anyhow::ensure!(
        !protected.iter().any(|p| {
            let p = resolved(p);
            mine.starts_with(&p) || p.starts_with(&mine)
        }),
        "{} can’t use Powermove’s own library folder ({})",
        preview::identity().name,
        own.display()
    );
    let exe = std::env::current_exe().ok();
    let helper = exe
        .as_ref()
        .and_then(|exe| Some(exe.parent()?.join("pm-store-helper")));
    // Claude Code and Codex sandbox their own shells, which can't nest in
    // this rule: they start outside it, from the profile's downloaded
    // runtimes or the bundle's Resources.
    let resources = exe
        .as_ref()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("Resources")));
    let clis = std::iter::once(own.join("runtimes"))
        .chain(resources)
        .collect::<Vec<_>>();
    let helper: Vec<_> = helper.into_iter().collect();
    let guard = if copies {
        Guard::for_preview(&protected, &own, &helper)
    } else {
        Guard::for_folders(&protected, &helper)
    };
    let guard = guard.with_agent_clis(&clis);
    #[cfg(target_os = "macos")]
    guard.apply()?;
    #[cfg(not(target_os = "macos"))]
    drop(guard);
    #[cfg(feature = "staging")]
    crate::staging::reset_if_asked(&own)?;
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("PM_PREVIEW_WRITE_PROBE") {
        std::process::exit(write_probe(Path::new(&path)));
    }
    if copies
        && preview::needs_copy(&own)
        && let Some(source) = source.filter(|s| s.is_dir())
    {
        let started = std::time::Instant::now();
        match preview::copy_from_main(&source, &own) {
            Ok(record) => eprintln!(
                "Powermove Preview copied {} files and {} projects from Powermove in {} ms.",
                record.files,
                record.projects.len(),
                started.elapsed().as_millis()
            ),
            Err(error) => {
                eprintln!("Powermove Preview couldn’t copy the library: {error:#}");
                preview::cancel_request(&own);
                let _ = std::fs::create_dir_all(&own);
                let _ = std::fs::write(own.join(COPY_ERROR), format!("{error:#}"));
            }
        }
    }
    Ok(())
}
fn support(home: &Path) -> PathBuf {
    pm_environment::folders_in(home).data
}
/// The main app's profile to copy from. A development launch may name one
/// (`PM_PREVIEW_MAIN_PROFILE`, a fixture); a harness launch
/// (`PM_NATIVE_NO_ORIGINAL=1`) never reads the real one.
fn main_source(home: Option<&OsStr>, development: bool) -> Option<PathBuf> {
    let named = std::env::var_os("PM_PREVIEW_MAIN_PROFILE").filter(|p| !p.is_empty());
    if development && let Some(named) = named {
        return Some(PathBuf::from(named));
    }
    if std::env::var_os("PM_NATIVE_NO_ORIGINAL").as_deref() == Some(OsStr::new("1")) {
        return None;
    }
    Some(pm_first_launch::beta_profile(&support(Path::new(home?))))
}
/// The account's home folder, whatever `HOME` says.
fn real_home() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: getpwuid returns static storage or null; copied out at once.
    unsafe {
        let entry = libc::getpwuid(libc::getuid());
        (!entry.is_null() && !(*entry).pw_dir.is_null()).then(|| {
            PathBuf::from(OsStr::from_bytes(
                std::ffi::CStr::from_ptr((*entry).pw_dir).to_bytes(),
            ))
        })
    }
}
/// Development builds: whether the guard lets this process write `path`
/// (0 written, 77 refused, 1 other failure).
#[cfg(debug_assertions)]
fn write_probe(path: &Path) -> i32 {
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        Ok(_) => 0,
        Err(e) if e.raw_os_error() == Some(libc::EPERM) => 77,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// Settings › Storage's row in Preview: where its library came from, and the
/// command that copies it again. Disk reads: off the main thread.
pub fn storage_row(profile: &Path) -> serde_json::Value {
    let record = preview::record(profile);
    let value = if preview::requested(profile) {
        "At next launch".to_owned()
    } else if record.is_some() {
        "Copied".to_owned()
    } else {
        "Not copied".to_owned()
    };
    let mut detail = "Replaces this Preview’s projects, settings and extensions with a fresh copy from Powermove. Powermove itself is never changed, and sign-ins aren’t copied.".to_owned();
    if let Ok(error) = std::fs::read_to_string(profile.join(COPY_ERROR)) {
        detail.push_str(&format!(" The last copy stopped: {}", error.trim()));
    }
    serde_json::json!({"id":"storage.preview.copy","section":"storage","group":"Library from Powermove",
        "label":"Library","control":"action","action":"storage.preview_copy",
        "actionLabel":"Copy Library from Powermove…","value":value,"detail":detail,
        "disabled":preview::requested(profile)})
}
/// The question before the restart. True: Restart and Copy.
fn confirm_alert() -> crate::alert::Alert<bool> {
    use crate::alert::{Alert, Button};
    Alert::new(
        "Copy your library from Powermove?",
        "Powermove Preview quits, replaces its projects, settings and extensions with a fresh copy from Powermove, and opens again. Changes you made in Preview are replaced. Powermove stays unchanged.",
        vec![
            Button::new("Restart and Copy", true).default(),
            Button::new("Cancel", false).cancel(),
        ],
    )
}
impl crate::session::Controller {
    /// Copy Library from Powermove…, from Settings › Storage.
    pub(crate) fn copy_library_from_main(
        &mut self,
        window: pm_shell::OsWindow,
        cx: &mut gpui::Context<Self>,
    ) {
        let answer = confirm_alert().sheet(&window);
        let profile = self.profile.clone();
        cx.spawn(async move |_, cx| {
            if answer.recv().await != Ok(Some(true)) {
                return;
            }
            if let Err(error) = preview::request(&profile).context("scheduling the copy") {
                cx.update(|cx| {
                    crate::error_log::shared(cx)
                        .borrow_mut()
                        .tell("Library", &format!("{error:#}"))
                });
                return;
            }
            crate::recent_work::relaunch_after_quit(profile, preview::cancel_request);
            cx.update(crate::lifecycle::begin_quit);
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_question_names_the_restart_and_keeps_powermove_unchanged() {
        let alert = confirm_alert();
        assert_eq!(alert.buttons[0].label, "Restart and Copy");
        assert!(alert.buttons[0].default);
        assert!(
            alert
                .informative
                .contains("Changes you made in Preview are replaced")
        );
        assert!(alert.informative.contains("Powermove stays unchanged"));
    }
    #[test]
    fn the_row_follows_the_request() {
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path();
        assert_eq!(storage_row(profile)["value"], "Not copied");
        preview::request(profile).unwrap();
        let row = storage_row(profile);
        assert_eq!(row["value"], "At next launch");
        assert_eq!(row["disabled"], true);
        assert_eq!(row["actionLabel"], "Copy Library from Powermove…");
        preview::cancel_request(profile);
        std::fs::write(profile.join(COPY_ERROR), "disk full").unwrap();
        assert!(
            storage_row(profile)["detail"]
                .as_str()
                .unwrap()
                .ends_with("The last copy stopped: disk full")
        );
    }
}
