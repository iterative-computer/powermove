use super::{
    super::{MEDIA_REFUSED, LocalLink, local_link, opens_urls, resolve_local_link_path},
    desktop,
};
use std::path::{Path, PathBuf};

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
    let resolved = super::super::media_file(path)?;
    let mime = std::process::Command::new("file")
        .args(["-b", "--mime-type", "--"])
        .arg(&resolved)
        .output()
        .map_err(|_| MEDIA_REFUSED)?;
    if mime.status.success()
        && ["image/", "video/", "audio/"]
            .iter()
            .any(|prefix| mime.stdout.starts_with(prefix.as_bytes()))
    {
        Ok(resolved)
    } else {
        Err(MEDIA_REFUSED)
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
