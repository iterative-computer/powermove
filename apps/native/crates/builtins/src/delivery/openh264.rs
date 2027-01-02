//! Linux only. Cisco's binary is downloaded directly into this profile
//! when a processor encode needs it. Proxies open it in FFmpeg.
use pm_export::Error;
use pm_transcribe::store::File;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    ffi::CString,
    fs,
    io::{Read, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::Mutex,
    sync::atomic::{AtomicBool, Ordering},
};

struct Binary<'a> {
    url: &'a str,
    size: u64,
    sha256: &'a str,
    unpacked: u64,
    digest: &'a str,
}

// The headers used by FFmpeg and the binary must be the same version.
#[cfg(target_arch = "x86_64")]
const CISCO: Binary<'static> = Binary {
    url: "https://ciscobinary.openh264.org/libopenh264-2.6.0-linux64.8.so.bz2",
    size: 634_264,
    sha256: "27ab53323c110b76214c1c72222f459d17febbcd1e252136cadc292b0308d75b",
    unpacked: 1_731_128,
    digest: "2f0cde7c6a6abcf5cae76942894ea42897fa677bce4ed6c91a24dd1b041d5f04",
};
#[cfg(target_arch = "aarch64")]
const CISCO: Binary<'static> = Binary {
    url: "https://ciscobinary.openh264.org/libopenh264-2.6.0-linux-arm64.8.so.bz2",
    size: 619_371,
    sha256: "a78aea7970150f46bcd3bb7994c9e6dd90bd7a9ea785920f5a73f6964e3fcda7",
    unpacked: 1_492_120,
    digest: "12e7b33623667cdab0e575170c147b1b36eadb77d0d2aa7ceb5afd3e58902140",
};
const DIR: &str = "codecs/openh264";
const NAME: &str = "libopenh264-2.6.0.so.8";

pub fn enabled(profile: &Path) -> bool {
    !profile
        .join(DIR)
        .join("disabled")
        .try_exists()
        .unwrap_or(true)
}

pub fn set_enabled(profile: &Path, allow: bool) -> std::io::Result<()> {
    let dir = profile.join(DIR);
    let file = dir.join("disabled");
    if !allow {
        fs::create_dir_all(dir)?;
        fs::write(file, b"")?;
    } else if file.try_exists()? {
        fs::remove_file(file)?;
    }
    Ok(())
}

fn valid(path: &Path, binary: &Binary) -> bool {
    path.metadata().is_ok_and(|m| m.len() == binary.unpacked)
        && fs::read(path).is_ok_and(|bytes| format!("{:x}", Sha256::digest(bytes)) == binary.digest)
}

fn failed() -> Error {
    Error::OpenH264("Powermove couldn’t install the H.264 encoder in this profile.".into())
}

fn download(
    dir: &Path,
    binary: &Binary,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64),
) -> Result<(), Error> {
    let library = dir.join(NAME);
    let temp = tempfile::tempdir_in(dir).map_err(|_| failed())?;
    let packed = temp.path().join("codec.bz2");
    let file = File {
        name: "OpenH264".into(),
        url: binary.url.into(),
        size: binary.size,
        sha256: binary.sha256.into(),
    };
    progress(0);
    file.download(&packed, cancel, |n| progress((100 * n / file.size).min(99)))
        .map_err(|_| {
            if cancel.load(Ordering::Relaxed) {
                Error::Cancelled
            } else {
                Error::OpenH264(
                    "Connect to the internet to download the H.264 encoder and try again.".into(),
                )
            }
        })?;
    let unpacked = temp.path().join(NAME);
    let input = fs::File::open(packed).map_err(|_| failed())?;
    let mut reader = bzip2::read::BzDecoder::new(input).take(binary.unpacked + 1);
    let mut output = fs::File::create(&unpacked).map_err(|_| failed())?;
    std::io::copy(&mut reader, &mut output).map_err(|_| failed())?;
    output.flush().map_err(|_| failed())?;
    drop(output);
    if !valid(&unpacked, binary) {
        return Err(failed());
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    fs::rename(unpacked, library).map_err(|_| failed())?;
    progress(100);
    Ok(())
}

// An offline project may have many clips and more than one window.
// Only an explicit proxy or export may retry a failed download this run.
static FAILED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// Called on the file worker before requeuing a preview we had to skip.
/// An export in a separate process may have installed the library since.
pub fn preview_available(profile: &Path) -> bool {
    enabled(profile)
        && (!FAILED.lock().unwrap().contains(profile)
            || valid(&profile.join(DIR).join(NAME), &CISCO))
}

fn library(
    profile: &Path,
    binary: &Binary,
    automatic: bool,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64),
) -> Result<PathBuf, Error> {
    let allowed = || {
        if cancel.load(Ordering::Relaxed) {
            Err(Error::Cancelled)
        } else if !enabled(profile) {
            Err(Error::OpenH264(
                "Turn on OpenH264 in Export to use the processor for H.264.".into(),
            ))
        } else {
            Ok(())
        }
    };
    allowed()?;
    let dir = profile.join(DIR);
    let library = dir.join(NAME);
    if !valid(&library, binary) {
        fs::create_dir_all(&dir).map_err(|_| failed())?;
        // Linux flock on the directory covers both preview workers and
        // separate export processes. Keep cancellation live while waiting.
        let lock = fs::File::open(&dir).map_err(|_| failed())?;
        loop {
            allowed()?;
            match lock.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(fs::TryLockError::Error(_)) => return Err(failed()),
            }
        }
        allowed()?;
        if !valid(&library, binary) {
            if automatic && FAILED.lock().unwrap().contains(profile) {
                return Err(failed());
            }
            if let Err(error) = download(&dir, binary, cancel, progress) {
                if !matches!(error, Error::Cancelled) {
                    FAILED.lock().unwrap().insert(profile.to_owned());
                }
                return Err(error);
            }
        }
    }
    FAILED.lock().unwrap().remove(profile);
    allowed()?;
    library.canonicalize().map_err(|_| failed())
}

/// A proxy runs in FFmpeg. Give just that process the verified library.
pub fn for_proxy(
    profile: &Path,
    automatic: bool,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64),
) -> Result<fs::File, Error> {
    fs::File::open(library(profile, &CISCO, automatic, cancel, progress)?).map_err(|_| failed())
}

pub fn prepare(profile: &Path, cancel: &AtomicBool, progress: &dyn Fn(u64)) -> Result<(), Error> {
    let library = library(profile, &CISCO, false, cancel, progress)?;
    let path = CString::new(library.as_os_str().as_bytes()).map_err(|_| failed())?;
    // Keep this handle for the life of the job. FFmpeg looks up the loaded
    // SONAME only, so no library path or system installation is needed.
    if unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) }.is_null() {
        return Err(Error::OpenH264(
            "Powermove couldn’t open the H.264 encoder.".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn the_processor_can_be_disabled_without_a_download() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        assert!(enabled(profile));
        set_enabled(profile, false).unwrap();
        let cancel = AtomicBool::new(false);
        let no_network = |_| panic!("unexpected download");
        assert!(!preview_available(profile));
        assert!(for_proxy(profile, true, &cancel, &no_network).is_err());
        let err = prepare(profile, &cancel, &no_network).unwrap_err();
        assert!(err.to_string().contains("Turn on OpenH264"));
        set_enabled(profile, true).unwrap();
        assert!(enabled(profile));
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(
            prepare(profile, &cancel, &no_network),
            Err(Error::Cancelled)
        ));
    }

    fn with_fixture(test: impl FnOnce(&Path, &Path, Binary)) {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("fixture.bz2");
        let plain = b"test codec";
        let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
        encoder.write_all(plain).unwrap();
        let bytes = encoder.finish().unwrap();
        fs::write(&source, &bytes).unwrap();
        let url = format!("file://{}", source.display());
        test(
            temp.path(),
            &source,
            Binary {
                url: &url,
                size: bytes.len() as u64,
                sha256: &format!("{:x}", Sha256::digest(&bytes)),
                unpacked: plain.len() as u64,
                digest: &format!("{:x}", Sha256::digest(plain)),
            },
        );
    }

    #[test]
    fn download_checks_both_files_and_reuses_only_a_valid_copy() {
        with_fixture(|dir, source, fixture| {
            let cancel = AtomicBool::new(false);
            let progress = Cell::new(0);
            let get = |binary: &Binary| library(dir, binary, false, &cancel, &|n| progress.set(n));
            assert!(
                get(&Binary {
                    sha256: "wrong",
                    ..fixture
                })
                .is_err()
            );
            assert!(!dir.join(DIR).join(NAME).exists());
            assert!(
                get(&Binary {
                    digest: "wrong",
                    ..fixture
                })
                .is_err()
            );
            assert!(!dir.join(DIR).join(NAME).exists());
            get(&fixture).unwrap();
            assert_eq!(progress.get(), 100);
            fs::remove_file(source).unwrap();
            progress.set(0);
            get(&fixture).unwrap();
            assert_eq!(progress.get(), 0);
            fs::write(dir.join(DIR).join(NAME), b"same bytes").unwrap();
            assert!(get(&fixture).unwrap_err().to_string().contains("internet"));
        });
    }

    #[test]
    fn concurrent_previews_download_once() {
        with_fixture(|dir, _, fixture| {
            let cancel = AtomicBool::new(false);
            let downloads = std::sync::atomic::AtomicUsize::new(0);
            let start = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                for _ in 0..2 {
                    scope.spawn(|| {
                        let started = Cell::new(false);
                        start.wait();
                        library(dir, &fixture, true, &cancel, &|_| {
                            if !started.replace(true) {
                                downloads.fetch_add(1, Ordering::Relaxed);
                            }
                        })
                        .unwrap();
                    });
                }
            });
            assert_eq!(downloads.load(Ordering::Relaxed), 1);
        });
    }

    #[test]
    fn offline_previews_wait_for_a_manual_install() {
        with_fixture(|dir, source, fixture| {
            let cancel = AtomicBool::new(false);
            let bytes = fs::read(source).unwrap();
            fs::remove_file(source).unwrap();
            let offline = library(dir, &fixture, true, &cancel, &|_| {}).unwrap_err();
            assert!(offline.to_string().contains("internet"));
            assert!(!preview_available(dir));
            fs::write(source, bytes).unwrap();
            for _ in 0..4 {
                assert!(library(dir, &fixture, true, &cancel, &|_| panic!("retry")).is_err());
            }
            library(dir, &fixture, false, &cancel, &|_| {}).unwrap();
            assert!(preview_available(dir));
            library(dir, &fixture, true, &cancel, &|_| {
                panic!("already installed")
            })
            .unwrap();
        });
    }
}
