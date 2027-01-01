//! One desktop receiver per profile. A lock serializes binding and recovery of
//! the socket after a crash. Only the kernel's project locks decide ownership.
use std::{
    cell::RefCell,
    fs::{self, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    io,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        net::UnixDatagram,
    },
    path::{Path, PathBuf},
    time::Duration,
};

struct Launch {
    first: String,
    listener: Option<(UnixDatagram, fs::File)>,
}

thread_local! {
    static START: RefCell<Option<Launch>> = const { RefCell::new(None) };
}

pub(super) fn start(profile: &Path, argument: Option<PathBuf>) -> bool {
    let first = argument.as_deref().and_then(as_url).unwrap_or_default();
    let listener = match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(runtime) => match bind(Path::new(&runtime), profile, &first) {
            Ok(None) => return true,
            Ok(bound) => bound,
            Err(_) => None,
        },
        None => None,
    };
    // Bind before starting the engine. Leave starting a worker until after
    // main has finished setting up the environment.
    START.set(Some(Launch { first, listener }));
    false
}

pub(super) fn inbox() -> Option<async_channel::Receiver<String>> {
    let Launch { first, listener } = START.take()?;
    let (tx, rx) = async_channel::bounded(64);
    if !first.is_empty() {
        let _ = tx.try_send(first);
    }
    if let Some((socket, guard)) = listener {
        std::thread::spawn(move || {
            let _guard = guard;
            let mut buf = [0; 65536];
            while let Ok(n) = socket.recv(&mut buf) {
                let Ok(raw) = std::str::from_utf8(&buf[..n]) else {
                    continue;
                };
                if n == buf.len()
                    || (!raw.is_empty() && as_url(Path::new(raw)).as_deref() != Some(raw))
                {
                    continue;
                }
                if tx.send_blocking(raw.to_owned()).is_err() {
                    break;
                }
            }
        });
    }
    Some(rx)
}

fn as_url(path: &Path) -> Option<String> {
    if let Some(raw) = path.to_str() {
        if pm_environment::link(raw).is_some() {
            return Some(raw.to_owned());
        }
        if let Ok(url) = url::Url::parse(raw) {
            return url.to_file_path().ok().and_then(|p| file_url(&p));
        }
    }
    file_url(&std::path::absolute(path).ok()?)
}

fn file_url(path: &Path) -> Option<String> {
    if !path.extension()?.eq_ignore_ascii_case("pmv") {
        return None;
    }
    url::Url::from_file_path(path).ok().map(Into::into)
}

fn bind(
    runtime: &Path,
    profile: &Path,
    launch: &str,
) -> io::Result<Option<(UnixDatagram, fs::File)>> {
    let meta = runtime.symlink_metadata()?;
    // SAFETY: geteuid takes no arguments and cannot fail.
    if !runtime.is_absolute()
        || !meta.is_dir()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o077 != 0
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut hash = DefaultHasher::new();
    profile
        .canonicalize()
        .or_else(|_| std::path::absolute(profile))?
        .hash(&mut hash);
    let path = runtime.join(format!(
        "{}-{:016x}.sock",
        pm_environment::BUNDLE_ID,
        hash.finish()
    ));
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path.with_extension("lock"))?;
    for _ in 0..40 {
        match lock.try_lock() {
            Ok(()) => {
                if let Err(e) = fs::remove_file(&path)
                    && e.kind() != io::ErrorKind::NotFound
                {
                    return Err(e);
                }
                return Ok(Some((UnixDatagram::bind(path)?, lock)));
            }
            Err(fs::TryLockError::WouldBlock) => {
                let sender = UnixDatagram::unbound()?;
                sender.set_write_timeout(Some(Duration::from_secs(1)))?;
                match sender.send_to(launch.as_bytes(), &path) {
                    Ok(_) => return Ok(None),
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                        ) =>
                    {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    Err(e) => return Err(e),
                }
            }
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn launches_reach_only_the_same_profile_and_recover_after_exit() {
        const CHILD: &str = "PM_TEST_LAUNCH_PROFILE";
        if let Some(profile) = std::env::var_os(CHILD) {
            assert!(start(Path::new(&profile), Some("a #.pmv".into())));
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        let profile = dir.join("one");
        let (server, guard) = bind(dir, &profile, "").unwrap().unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let url = as_url(Path::new("a #.pmv")).unwrap();
        assert!(url.ends_with("a%20%23.pmv"));
        // The second process can hand off a file before the first has even
        // opened its window or started reading the socket.
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("launches_reach_only_the_same_profile_and_recover_after_exit")
            .env("XDG_RUNTIME_DIR", dir)
            .env(CHILD, &profile)
            .output()
            .unwrap();
        assert!(child.status.success(), "{child:?}");
        let mut buf = [0; 512];
        let len = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..len], url.as_bytes());
        assert!(bind(dir, &dir.join("two"), "").unwrap().is_some());
        drop((server, guard));
        assert!(bind(dir, &profile, "").unwrap().is_some());
        assert!(as_url(Path::new("https://example.org/a.pmv")).is_none());
        assert!(as_url(Path::new("file:///tmp/other.txt")).is_none());
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(bind(dir, &profile, "").is_err());
    }
}
