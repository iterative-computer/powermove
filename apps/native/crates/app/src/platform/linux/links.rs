use super::{
    super::{LINKS, LocalLink, is_text, opens_urls, resolve_local_link_path},
    desktop,
};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

pub fn reveal(path: &Path) {
    let path = path.to_owned();
    desktop(move |p| p.reveal_path(&path));
}
pub fn open_url(url: &str) -> bool {
    if !pm_agents::account::allow_browser_from_env()
        && !opens_urls(
            cfg!(debug_assertions),
            pm_compat_runner::store_install::lane_launch(),
        )
    {
        return true;
    }
    let Ok(url) = url::Url::parse(url) else {
        return false;
    };
    desktop(move |p| p.open_url(url.as_str()))
}
pub fn open_document(path: &Path) -> bool {
    let path = path.to_owned();
    desktop(move |p| p.open_with_system(&path))
}
pub fn media_document(path: &Path) -> Result<PathBuf, &'static str> {
    const MOVED: &str = "That file couldn’t be found. It may have moved.";
    const REFUSED: &str = "That file isn’t an image, video or sound, so it wasn’t opened.";
    let resolved = path.canonicalize().map_err(|_| MOVED)?;
    let metadata = resolved.symlink_metadata().map_err(|_| MOVED)?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o111 != 0 {
        return Err(REFUSED);
    }
    let mime = std::process::Command::new("file")
        .args(["-b", "--mime-type", "--"])
        .arg(&resolved)
        .output()
        .map_err(|_| REFUSED)?;
    if mime.status.success()
        && ["image/", "video/", "audio/"]
            .iter()
            .any(|prefix| mime.stdout.starts_with(prefix.as_bytes()))
    {
        Ok(resolved)
    } else {
        Err(REFUSED)
    }
}
pub(crate) fn local_link(resolved: &std::path::Path) -> LocalLink {
    let Ok(metadata) = std::fs::symlink_metadata(resolved) else {
        return LocalLink::Reveal;
    };
    if metadata.is_dir() {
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
pub fn open_local_link(raw: &str) -> Result<Option<PathBuf>, &'static str> {
    if pm_compat_runner::store_install::lane_launch() {
        return Ok(None);
    }
    const MOVED: &str = "That file couldn’t be found. It may have moved.";
    let path = resolve_local_link_path(raw, std::env::home_dir().as_deref())
        .ok_or(MOVED)?
        .canonicalize()
        .map_err(|_| MOVED)?;
    match local_link(&path) {
        LocalLink::Project => return Ok(Some(path)),
        LocalLink::Folder | LocalLink::Document => {
            open_document(&path);
        }
        LocalLink::Text | LocalLink::Reveal => reveal(&path),
    }
    Ok(None)
}
