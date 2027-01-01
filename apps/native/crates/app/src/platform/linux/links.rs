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
/// By the name of the file itself, as on the Mac and as the desktop picks the
/// app that opens it: a link's own name doesn't count.
pub fn media_document(path: &Path) -> Result<PathBuf, &'static str> {
    let resolved = super::super::media_file(path)?;
    match pm_builtins::media_import::classify(&resolved) {
        Some(("image" | "video" | "audio", _)) => Ok(resolved),
        _ => Err(MEDIA_REFUSED),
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    #[test]
    fn a_link_opens_media_only_by_what_it_points_at() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for (name, mode) in [("still.PNG", 0o644), ("clip.mov", 0o644), ("notes.txt", 0o644), ("marked.png", 0o755)] {
            std::fs::write(root.join(name), "").unwrap();
            std::fs::set_permissions(root.join(name), std::fs::Permissions::from_mode(mode)).unwrap();
        }
        symlink(root.join("still.PNG"), root.join("link")).unwrap();
        symlink(root.join("notes.txt"), root.join("words.png")).unwrap();
        assert_eq!(media_document(&root.join("clip.mov")), Ok(root.join("clip.mov")));
        assert_eq!(media_document(&root.join("link")), Ok(root.join("still.PNG")));
        for refused in ["notes.txt", "marked.png", "words.png"] {
            assert_eq!(media_document(&root.join(refused)), Err(MEDIA_REFUSED), "{refused}");
        }
    }
}
