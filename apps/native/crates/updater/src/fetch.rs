//! Downloads through the system's curl, as everything else here does: over
//! HTTPS only, no more than what was announced, and where it stopped before.
use crate::{Error, Result, free};
use std::{
    fs, io,
    os::unix::process::CommandExt as _,
    path::Path,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// Kept free on the disk, whatever is downloaded or unpacked.
pub(crate) const MARGIN: u64 = 512 << 20;
/// curl's exit status for a server that can't go on where a download stopped.
const NO_RANGE: i32 = 33;

fn curl(url: &str, limit: u64) -> Result<Command> {
    // A proof on this computer alone may go without encryption: the app asks
    // such a feed only where it isn't a person's own (`feed_allowed`).
    let parsed = url::Url::parse(url).map_err(|_| Error::Unverified("the address"))?;
    let here = match parsed.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    let proto = match parsed.scheme() {
        "https" => "=https",
        "http" if here => "=http",
        _ => return Err(Error::Unverified("the address")),
    };
    let mut command = pm_environment::curl()?;
    command
        .args(["--disable", "--fail", "--silent", "--show-error", "--location", "--max-redirs", "5"])
        .args(["--proto", proto, "--proto-redir", proto, "--connect-timeout", "15"])
        // A connection that gives nothing for half a minute is gone.
        .args(["--speed-limit", "1", "--speed-time", "30"])
        .args(["--max-filesize", &limit.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // SAFETY: one plain call between fork and exec. A download ends with the
    // app, however that ends.
    unsafe {
        command.pre_exec(|| match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        });
    }
    Ok(command)
}
/// Waits for curl, or stops it once `cancel` is set.
fn wait(mut child: Child, cancel: &AtomicBool, mut each: impl FnMut()) -> Result<()> {
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Cancelled);
        }
        each();
        std::thread::sleep(Duration::from_millis(100));
    };
    if status.success() {
        return Ok(());
    }
    let mut said = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = io::Read::read_to_string(&mut stderr, &mut said);
    }
    // Writing failed: the disk, whatever was free as it began.
    if status.code() == Some(23) {
        return Err(Error::Full);
    }
    // The server answered, and not with the file.
    if status.code() == Some(22) {
        return Err(Error::Io(io::Error::other(said.trim().to_owned())));
    }
    Err(Error::Network(format!("{} ({:?})", said.trim(), status.code())))
}

/// The small file at `url`.
pub fn small(url: &str, limit: u64, folder: &Path, cancel: &AtomicBool) -> Result<Vec<u8>> {
    fs::create_dir_all(folder)?;
    let file = folder.join("appcast.xml");
    let fetched = curl(url, limit)?.arg("--max-time").arg("60").arg("--output").arg(&file).arg("--").arg(url).spawn()?;
    let bytes = wait(fetched, cancel, || {}).and_then(|()| match fs::metadata(&file)?.len() {
        size if size > limit => Err(Error::Unverified("the feed is too long")),
        _ => Ok(fs::read(&file)?),
    });
    let _ = fs::remove_file(&file);
    bytes
}

/// Puts the `size` bytes at `url` into `file`, going on from what is there.
/// Without room nothing is kept; a lost connection keeps what it got.
pub fn archive(url: &str, size: u64, file: &Path, cancel: &AtomicBool, mut progress: impl FnMut(u64)) -> Result<()> {
    let length = || fs::metadata(file).map_or(0, |meta| meta.len());
    if length() > size {
        fs::remove_file(file)?;
    }
    let fetched = (|| {
        if length() == size {
            return Ok(());
        }
        let folder = file.parent().ok_or(Error::Full)?;
        if free(folder)? < size - length() + MARGIN {
            return Err(Error::Full);
        }
        let ask = || {
            let child = curl(url, size)?
                .args(["--continue-at", "-", "--output"])
                .arg(file)
                .arg("--")
                .arg(url)
                .spawn()?;
            Ok::<_, Error>(child)
        };
        let child = ask()?;
        match wait(child, cancel, || progress(length())) {
            Err(Error::Network(why)) if why.contains(&format!("(Some({NO_RANGE}))")) => {
                fs::remove_file(file)?;
                wait(ask()?, cancel, || progress(length()))
            }
            other => other,
        }
    })();
    match fetched {
        Ok(()) if length() != size => {
            fs::remove_file(file)?;
            Err(Error::Unverified("the archive's length"))
        }
        Err(Error::Full) => {
            let _ = fs::remove_file(file);
            Err(Error::Full)
        }
        other => other,
    }
}
