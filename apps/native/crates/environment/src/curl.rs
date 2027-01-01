use std::{fmt, io, path::Path, process::Command};

/// Some minimal Linux desktops omit curl. Keep this error distinct from
/// other missing files when a download goes through an installer.
#[derive(Debug)]
pub struct MissingCurl;

impl fmt::Display for MissingCurl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Powermove needs curl to download this. Install it with your system's software manager, then try again.")
    }
}

impl std::error::Error for MissingCurl {}

/// Look again on every attempt so installing curl takes effect at Retry.
pub fn curl() -> io::Result<Command> {
    curl_at(Path::new("/usr/bin/curl"))
}

fn curl_at(path: &Path) -> io::Result<Command> {
    #[cfg(target_os = "linux")]
    if !path.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, MissingCurl));
    }
    Ok(Command::new(path))
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn installing_curl_between_attempts_works_without_a_restart() {
    let dir = std::env::temp_dir().join(format!("pm-curl-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("curl");
    let error = curl_at(&path).unwrap_err();
    assert!(error.get_ref().unwrap().is::<MissingCurl>());
    std::os::unix::fs::symlink("/bin/true", &path).unwrap();
    assert!(curl_at(&path).unwrap().status().unwrap().success());
    std::fs::remove_dir_all(dir).unwrap();
}
