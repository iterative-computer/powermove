//! Base folders before adding a product or profile name.
use std::path::{Path, PathBuf};

pub struct Folders {
    pub data: PathBuf,
    pub cache: PathBuf,
    pub videos: PathBuf,
}

pub fn folders() -> Folders {
    folders_in(&std::env::home_dir().unwrap_or_default())
}

#[cfg(not(target_os = "linux"))]
pub fn folders_in(home: &Path) -> Folders {
    Folders {
        data: home.join("Library/Application Support"),
        cache: home.join("Library/Caches"),
        videos: home.join("Movies"),
    }
}

#[cfg(target_os = "linux")]
pub fn folders_in(home: &Path) -> Folders {
    xdg(home, |key| std::env::var_os(key).map(PathBuf::from))
}

#[cfg(target_os = "linux")]
fn xdg(home: &Path, get: impl Fn(&str) -> Option<PathBuf>) -> Folders {
    let base = |key, fallback| {
        get(key)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(fallback))
    };
    // user-dirs.dirs is data. Only expand the leading $HOME, never run it.
    let videos = get("XDG_VIDEOS_DIR")
        .filter(|p| p.is_absolute())
        .or_else(|| {
            let config = base("XDG_CONFIG_HOME", ".config").join("user-dirs.dirs");
            std::fs::read_to_string(config)
                .ok()?
                .lines()
                .find_map(|line| {
                    let raw = line
                        .trim()
                        .strip_prefix("XDG_VIDEOS_DIR=\"")?
                        .strip_suffix('"')?;
                    let path = match raw.strip_prefix("$HOME/") {
                        Some(tail) => home.join(tail),
                        None => PathBuf::from(raw),
                    };
                    path.is_absolute().then_some(path)
                })
        });
    Folders {
        data: base("XDG_DATA_HOME", ".local/share"),
        cache: base("XDG_CACHE_HOME", ".cache"),
        videos: videos.unwrap_or_else(|| home.join("Videos")),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn xdg_defaults_and_localized_video_folder() {
        let home = std::env::temp_dir().join(format!("pm-folders-{}", std::process::id()));
        std::fs::create_dir(&home).unwrap();
        let f = xdg(&home, |_| Some("relative".into()));
        assert_eq!(f.data, home.join(".local/share"));
        assert_eq!(f.cache, home.join(".cache"));
        assert_eq!(f.videos, home.join("Videos"));
        std::fs::write(
            home.join("user-dirs.dirs"),
            "XDG_VIDEOS_DIR=\"$HOME/Mes vidéos\"\n",
        )
        .unwrap();
        let f = xdg(&home, |k| (k != "XDG_VIDEOS_DIR").then(|| home.clone()));
        assert_eq!(f.data, home);
        assert_eq!(f.cache, home);
        assert_eq!(f.videos, home.join("Mes vidéos"));
        assert!(!home.join("Library").exists());
        std::fs::remove_dir_all(home).unwrap();
    }
}
