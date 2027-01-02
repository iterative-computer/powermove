//! Linux only. Cisco's binary is downloaded directly into this profile
//! when a processor encode needs it. Proxies open it in FFmpeg.
use pm_export::Error;
use pm_transcribe::store::File;
use sha2::{Digest, Sha256};
use std::{
    ffi::CString,
    fs,
    io::{Read, Write},
    os::unix::ffi::OsStrExt,
    path::Path,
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

fn install(
    dir: &Path,
    binary: &Binary,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64),
) -> Result<(), Error> {
    let library = dir.join(NAME);
    if valid(&library, binary) {
        return Ok(());
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    fs::create_dir_all(dir).map_err(|_| failed())?;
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

fn library(
    profile: &Path,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64),
) -> Result<std::path::PathBuf, Error> {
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
    install(&dir, &CISCO, cancel, progress)?;
    allowed()?;
    dir.join(NAME).canonicalize().map_err(|_| failed())
}

/// A proxy runs in FFmpeg. Give just that process the verified library.
pub fn for_proxy(
    profile: &Path,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64),
) -> Result<fs::File, Error> {
    fs::File::open(library(profile, cancel, progress)?).map_err(|_| failed())
}

pub fn prepare(profile: &Path, cancel: &AtomicBool, progress: &dyn Fn(u64)) -> Result<(), Error> {
    let library = library(profile, cancel, progress)?;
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

    #[test]
    fn download_checks_both_files_and_reuses_only_a_valid_copy() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("fixture.bz2");
        let plain = b"test codec";
        let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
        encoder.write_all(plain).unwrap();
        let bytes = encoder.finish().unwrap();
        fs::write(&source, &bytes).unwrap();
        let url = format!("file://{}", source.display());
        let mut fixture = Binary {
            url: &url,
            size: bytes.len() as u64,
            sha256: "wrong",
            unpacked: plain.len() as u64,
            digest: "wrong",
        };
        let dir = temp.path().join("profile");
        let cancel = AtomicBool::new(false);
        let progress = Cell::new(0);
        let get = |binary: &Binary| install(&dir, binary, &cancel, &|n| progress.set(n));
        assert!(get(&fixture).is_err());
        assert!(!dir.join(NAME).exists());
        let packed = format!("{:x}", Sha256::digest(&bytes));
        fixture.sha256 = &packed;
        assert!(get(&fixture).is_err());
        assert!(!dir.join(NAME).exists());
        let unpacked = format!("{:x}", Sha256::digest(plain));
        fixture.digest = &unpacked;
        get(&fixture).unwrap();
        assert_eq!(progress.get(), 100);
        fs::remove_file(source).unwrap();
        progress.set(0);
        get(&fixture).unwrap();
        assert_eq!(progress.get(), 0);
        fs::write(dir.join(NAME), b"same bytes").unwrap();
        let offline = get(&fixture).unwrap_err();
        assert!(offline.to_string().contains("internet"));
    }
}
