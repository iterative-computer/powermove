//! Where a job's files are while it runs: in memory when they are few, or on
//! the disk, encrypted with a key that only the kernel has. The place is only
//! mounted for this process and what it starts, so it goes with them.

use std::fs::{self, File};
use std::io::{Error, Read, Result, Write};
use std::os::unix::fs::{DirBuilderExt, chown};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::sys;

const PLACE: &str = "/run/powermove";
/// On the machine's disk, for as long as it takes to open it.
const DISK: &str = "/var/tmp/powermove";
const NAME: &str = "powermove";
/// More files than a job may have.
const FILES: &str = "300000";

pub struct Scratch(PathBuf);

/// The machine's memory in bytes.
pub fn memory() -> Result<u64> {
    let all = fs::read_to_string("/proc/meminfo")?;
    let line = all.lines().find_map(|line| line.strip_prefix("MemTotal:"));
    let kib = line.and_then(|line| line.trim().strip_suffix(" kB")).and_then(|n| n.parse::<u64>().ok());
    kib.map(|n| n * 1024).ok_or_else(|| Error::other("no MemTotal"))
}

/// The most that is kept in memory, of a machine with `memory` bytes.
pub fn in_memory(memory: u64) -> u64 {
    memory / 4
}

impl Scratch {
    /// Room for `bytes`: `/in`, which `fetcher` fills, and `/out` for `drawer`
    /// alone.
    pub fn new(bytes: u64, fetcher: u32, drawer: u32) -> Result<Scratch> {
        let place = Path::new(PLACE);
        fs::DirBuilder::new().recursive(true).mode(0o755).create(place)?;
        const PLAIN: u64 = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;
        if bytes <= in_memory(memory()?) {
            let options = format!("size={bytes},nr_inodes={FILES},mode=755");
            sys::mount(Path::new("scratch"), place, "tmpfs", PLAIN, &options)?;
        } else {
            let disk = encrypted(bytes)?;
            let mounted = sys::mount(&disk, place, "ext4", PLAIN, "");
            // Gone, with its key, as soon as it is no longer mounted.
            run("cryptsetup", &["close", "--deferred", NAME], &[])?;
            mounted?;
        }
        for (name, owner, mode) in [("in", fetcher, 0o755), ("out", drawer, 0o700)] {
            let folder = place.join(name);
            fs::DirBuilder::new().mode(mode).create(&folder)?;
            chown(&folder, Some(owner), Some(owner))?;
        }
        Ok(Scratch(place.into()))
    }

    pub fn input(&self) -> PathBuf {
        self.0.join("in")
    }

    pub fn output(&self) -> PathBuf {
        self.0.join("out")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = sys::unmount(&self.0);
    }
}

/// A disk of `bytes` in a file without a name, with a key nobody keeps.
fn encrypted(bytes: u64) -> Result<PathBuf> {
    let mut key = [0; 64];
    File::open("/dev/urandom")?.read_exact(&mut key)?;
    let file = File::options().write(true).create_new(true).open(DISK)?;
    // What its own lists of files take besides, in whole blocks.
    let bytes = bytes.saturating_add(128 << 20).next_multiple_of(1 << 20);
    let opened = (|| {
        // All of it now, so that it can't run out halfway.
        // SAFETY: a handle of ours and numbers.
        sys::ok(unsafe { libc::fallocate(std::os::fd::AsRawFd::as_raw_fd(&file), 0, 0, i64::try_from(bytes).map_err(Error::other)?) })?;
        run(
            "cryptsetup",
            &[
                "open", "--type", "plain", "--cipher", "aes-xts-plain64", "--key-size", "512", "--key-file", "-",
                "--sector-size", "4096", DISK, NAME,
            ],
            &key,
        )
    })();
    std::hint::black_box(&mut key).fill(0);
    fs::remove_file(DISK)?;
    opened?;
    let disk = Path::new("/dev/mapper").join(NAME);
    let made = run(
        "mkfs.ext4",
        &["-q", "-m", "0", "-N", FILES, "-O", "^has_journal", "-E", "nodiscard", disk.to_str().unwrap_or_default()],
        &[],
    );
    if made.is_err() {
        let _ = run("cryptsetup", &["close", NAME], &[]);
    }
    made.map(|()| disk)
}

/// Runs a program of the machine, which reads `input`.
fn run(program: &str, arguments: &[&str], input: &[u8]) -> Result<()> {
    let mut child = Command::new(program)
        .args(arguments)
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    child.stdin.take().map_or(Ok(()), |mut stdin| stdin.write_all(input))?;
    if child.wait()?.success() { Ok(()) } else { Err(Error::other(format!("{program} failed"))) }
}
