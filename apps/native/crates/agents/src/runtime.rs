//! Native-only pinned npm runtime installer. Registry/network and executable
//! probes are injectable; OAuth homes are not inputs to this API.
use crate::edge::{Chunk, Net, NetRequest};
use crate::error;
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha512};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

pub const CODEX_VERSION: &str = "0.179.0";
pub const CLAUDE_VERSION: &str = "2.1.354";
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Codex,
    Claude,
}
impl Runtime {
    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
        }
    }
    /// Its name in the interface.
    pub fn title(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude Code",
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub enum Arch {
    Arm64,
    X64,
}
pub fn current_arch() -> Arch {
    #[cfg(target_arch = "x86_64")]
    {
        Arch::X64
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        Arch::Arm64
    }
}
/// npm's word for this system: each has builds of its own.
pub const SYSTEM: &str = if cfg!(target_os = "linux") { "linux" } else { "darwin" };
impl Arch {
    fn name(self) -> &'static str {
        match self {
            Self::Arm64 => "arm64",
            Self::X64 => "x64",
        }
    }
    /// The folder of Codex's archive that holds this system's build.
    pub fn triple(self) -> &'static str {
        match (self, cfg!(target_os = "linux")) {
            (Self::Arm64, false) => "aarch64-apple-darwin",
            (Self::X64, false) => "x86_64-apple-darwin",
            (Self::Arm64, true) => "aarch64-unknown-linux-musl",
            (Self::X64, true) => "x86_64-unknown-linux-musl",
        }
    }
}
#[derive(Clone, Debug)]
pub struct Pin {
    pub provider: Runtime,
    pub arch: Arch,
    pub version: String,
    pub integrity: String,
}
impl Pin {
    pub fn package(&self) -> String {
        match self.provider {
            Runtime::Claude => format!("@anthropic-ai/claude-code-{SYSTEM}-{}", self.arch.name()),
            Runtime::Codex => "@openai/codex".into(),
        }
    }
    pub fn package_version(&self) -> String {
        match self.provider {
            Runtime::Claude => self.version.clone(),
            Runtime::Codex => format!("{}-{SYSTEM}-{}", self.version, self.arch.name()),
        }
    }
    pub fn registry_url(&self) -> io::Result<String> {
        validate_version(&self.version)?;
        Ok(format!(
            "https://registry.npmjs.org/{}/{}",
            self.package().replace('/', "%2F"),
            self.package_version()
        ))
    }
}
pub trait Registry {
    fn metadata(&mut self, url: &str) -> io::Result<Value>;
    fn download(&mut self, url: &str) -> io::Result<Box<dyn Read>>;
    /// The archive's size in bytes, when the registry says (a download's
    /// progress is shown against it).
    fn length(&mut self, _url: &str) -> Option<u64> {
        None
    }
}
/// Where an install stands, for a progress bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Downloading {
        received: u64,
        total: Option<u64>,
    },
    /// Checking the archive against its pinned checksum.
    Verifying,
    /// Unpacking and checking the runtime's version.
    Installing,
}
/// An install stopped because its progress callback asked it to.
pub fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "The download was cancelled.")
}
/// What is wrong is the release itself (its checksum, its archive, its
/// signature, its own `--version`), not this Mac or the network.
#[derive(Debug)]
struct Unfit(String);
impl std::fmt::Display for Unfit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Unfit {}
pub(crate) fn unfit(message: impl Into<String>) -> io::Error {
    io::Error::other(Unfit(message.into()))
}
pub(crate) fn is_unfit(why: &io::Error) -> bool {
    why.get_ref().is_some_and(|inner| inner.is::<Unfit>())
}
pub trait Probe {
    fn version(&mut self, binary: &Path) -> io::Result<String>;
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    pub version: String,
    pub app_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity: Option<String>,
}
static SEQUENCE: AtomicU64 = AtomicU64::new(1);
pub(crate) fn unique() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )
}
/// Replaces the file whole or not at all, saved to disk before it returns,
/// in a folder that is no link.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| error("Missing parent"))?;
    real_dir(parent)?;
    let temporary = parent.join(format!(".write-{}", unique()));
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut file = o.open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&temporary, path)?;
    File::open(parent)?.sync_all()
}
pub(crate) fn real_dir(path: &Path) -> io::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty() && *p != path)
    {
        real_dir(parent)?;
    }
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => Ok(()),
        // System links such as macOS `/var` -> `/private/var` and `/tmp` are owned by
        // root; a link a user (or another process running as the user) planted is not.
        Ok(m) if m.file_type().is_symlink() && root_owned_dir_link(path, &m) => Ok(()),
        Ok(_) => Err(error("Refusing a linked or non-directory parent")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => match fs::create_dir(path) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
                }
                Ok(())
            }
            // Another installer (the other runtime's) made it first: it
            // passes the same check.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => match fs::symlink_metadata(path) {
                Ok(m) if m.is_dir() && !m.file_type().is_symlink() => Ok(()),
                _ => Err(error("Refusing a linked or non-directory parent")),
            },
            Err(e) => Err(e),
        },
        Err(e) => Err(e),
    }
}
#[cfg(unix)]
fn root_owned_dir_link(path: &Path, link: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    link.uid() == 0 && fs::metadata(path).is_ok_and(|target| target.is_dir() && target.uid() == 0)
}
#[cfg(not(unix))]
fn root_owned_dir_link(_: &Path, _: &fs::Metadata) -> bool {
    false
}
fn validate_version(v: &str) -> io::Result<()> {
    if v.is_empty()
        || v.len() > 80
        || !v
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
    {
        Err(error("Invalid pinned runtime version"))
    } else {
        Ok(())
    }
}
fn digest_file(file: &Path) -> io::Result<String> {
    let mut f = File::open(file)?;
    let mut hash = Sha512::new();
    let mut buf = [0; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!("sha512-{}", STANDARD.encode(hash.finalize())))
}
/// A pin includes the exact npm SRI from the reviewed dependency lock. Neither
/// a mutable dist-tag nor a registry-supplied replacement checksum grants trust.
/// `progress` returning false stops it with `cancelled()` and nothing installed.
/// A checksum mismatch is `InvalidData`; a network failure `NotConnected`.
pub fn install_with(
    root: &Path,
    app_version: &str,
    pin: &Pin,
    registry: &mut impl Registry,
    probe: &mut impl Probe,
    progress: &mut dyn FnMut(Phase) -> bool,
) -> io::Result<PathBuf> {
    if !pin.integrity.starts_with("sha512-")
        || STANDARD
            .decode(&pin.integrity[7..])
            .map_or(true, |v| v.len() != 64)
    {
        return Err(error("A sha512 npm pin is required"));
    }
    let meta = registry.metadata(&pin.registry_url()?)?;
    let url = meta["dist"]["tarball"]
        .as_str()
        .ok_or_else(|| error("Missing npm tarball"))?;
    if !url.starts_with("https://registry.npmjs.org/")
        || url.contains(['\\', '\r', '\n', '?', '#'])
        || meta["version"] != pin.package_version()
        || meta["dist"]["integrity"] != pin.integrity
    {
        return Err(unfit("Registry release does not match reviewed pin"));
    }
    real_dir(root)?;
    let root = fs::canonicalize(root)?;
    exclude_from_backup(&root);
    let versions = root.join(".versions");
    real_dir(&versions)?;
    // Never replace a previous version directory, even on same-version retries.
    let target = versions.join(format!(
        "{}-{}-{}",
        pin.provider.name(),
        pin.version,
        unique()
    ));
    fs::create_dir(&target)?;
    struct CleanupGuard<'a> {
        path: &'a Path,
        armed: bool,
    }
    impl Drop for CleanupGuard<'_> {
        fn drop(&mut self) {
            if self.armed {
                let _ = fs::remove_dir_all(self.path);
            }
        }
    }
    let mut cleanup = CleanupGuard {
        path: &target,
        armed: true,
    };
    let archive = target.join("package.tgz");
    let pinned = pinned_size(&pin.integrity);
    let total = pinned.or_else(|| registry.length(url)).filter(|&n| n > 0);
    if !progress(Phase::Downloading { received: 0, total }) {
        return Err(cancelled());
    }
    let mut source = registry.download(url)?;
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&archive)?;
    let limit = 512 * 1024 * 1024;
    let mut buf = vec![0; 256 * 1024];
    let mut n = 0u64;
    loop {
        let read = source.read(&mut buf)?;
        if read == 0 {
            break;
        }
        n += read as u64;
        if n > limit {
            break;
        }
        out.write_all(&buf[..read])?;
        if !progress(Phase::Downloading { received: n, total }) {
            return Err(cancelled());
        }
    }
    drop(source);
    out.sync_all()?;
    drop(out);
    if !progress(Phase::Verifying) {
        return Err(cancelled());
    }
    if n > limit || pinned.is_some_and(|size| size != n) || digest_file(&archive)? != pin.integrity {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            Unfit("The downloaded runtime didn’t match its published checksum.".into()),
        ));
    }
    if !progress(Phase::Installing) {
        return Err(cancelled());
    }
    // Its bytes are the approved ones by now: only the disk isn't its fault.
    extract(&archive, &target, pin).map_err(|why| match why.raw_os_error() {
        Some(_) => why,
        None => unfit(why.to_string()),
    })?;
    // Drop the verified tarball once extracted so we never keep ~100 MB archives on disk.
    fs::remove_file(&archive)?;
    let binary = target.join("bin").join(pin.provider.name());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
    }
    let observed = probe.version(&binary)?;
    if !observed.split_whitespace().any(|v| v == pin.version) {
        return Err(unfit("Installed runtime reports a different version"));
    }
    let installed = Installed {
        version: pin.version.clone(),
        app_version: app_version.into(),
        integrity: Some(pin.integrity.clone()),
    };
    atomic_write(&target.join("installed.json"), &serde_json::to_vec(&installed)?)?;
    sync_tree(&target)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let staged = root.join(format!(".{}-{}", pin.provider.name(), unique()));
        symlink(&target, &staged)?;
        fs::rename(staged, root.join(pin.provider.name()))?;
        File::open(&root)?.sync_all()?;
    }
    cleanup.armed = false;
    // Legacy metadata remains compatible; discovery validates metadata embedded
    // in the atomically swapped tree, surviving death before this sidecar write.
    atomic_write(
        &root.join(format!("{}.json", pin.provider.name())),
        &serde_json::to_vec(&installed)?,
    )?;
    Ok(binary)
}
/// The active managed runtime, whichever app version or pin installed it. An
/// update that changes the pin (or the app's version) still finds the one a
/// person signed in with, so they are never shown as signed out for it.
pub fn installed(root: &Path, provider: Runtime) -> io::Result<Option<PathBuf>> {
    Ok(resolve_installed(root, provider)?.map(|(_, bin)| bin))
}
/// Pin-keyed lookup: survives app updates while the reviewed runtime pin stays identical.
pub fn candidate_for_pin(root: &Path, pin: &Pin) -> io::Result<Option<PathBuf>> {
    let Some((installed, bin)) = resolve_installed(root, pin.provider)? else {
        return Ok(None);
    };
    if installed.version != pin.version
        || installed.integrity.as_deref() != Some(pin.integrity.as_str())
    {
        return Ok(None);
    }
    Ok(Some(bin))
}
/// The active managed runtime as the pin that installed it.
pub(crate) fn installed_pin(root: &Path, provider: Runtime, arch: Arch) -> Option<Pin> {
    let (installed, _) = resolve_installed(root, provider).ok()??;
    Some(Pin { provider, arch, version: installed.version, integrity: installed.integrity? })
}
fn resolve_installed(root: &Path, provider: Runtime) -> io::Result<Option<(Installed, PathBuf)>> {
    let link = root.join(provider.name());
    let target = match fs::canonicalize(&link) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !target.starts_with(fs::canonicalize(root.join(".versions"))?) {
        return Err(error("Runtime link leaves managed versions"));
    }
    let installed: Installed = serde_json::from_slice(&fs::read(target.join("installed.json"))?)?;
    let bin = target.join("bin").join(provider.name());
    let m = fs::symlink_metadata(&bin)?;
    if !m.is_file() || m.file_type().is_symlink() {
        return Err(error("Runtime is not a regular native binary"));
    }
    Ok(Some((installed, bin)))
}
/// Remove superseded `.versions/<provider>-*` directories that are no longer active.
pub fn prune_inactive(root: &Path, provider: Runtime) -> io::Result<usize> {
    let versions = match fs::canonicalize(root.join(".versions")) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let active = fs::canonicalize(root.join(provider.name())).ok();
    let prefix = format!("{}-", provider.name());
    let mut removed = 0;
    for entry in fs::read_dir(&versions)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with(&prefix) {
            continue;
        }
        let path = entry.path();
        if active.as_ref().is_some_and(|a| fs::canonicalize(&path).ok().as_ref() == Some(a)) {
            continue;
        }
        if entry.file_type()?.is_dir() && fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}
#[cfg(target_os = "macos")]
fn exclude_from_backup(path: &Path) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    // Standard macOS `NSURLIsExcludedFromBackupKey` binary plist ("com.apple.backupd").
    const EXCLUDE_PLIST: [u8; 61] = [
        98, 112, 108, 105, 115, 116, 48, 48, 95, 16, 17, 99, 111, 109, 46, 97, 112, 112, 108,
        101, 46, 98, 97, 99, 107, 117, 112, 100, 8, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0,
        1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 28,
    ];
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return;
    };
    let attr = c"com.apple.metadata:com_apple_backup_excludeItem";
    unsafe {
        let _ = libc::setxattr(
            c_path.as_ptr(),
            attr.as_ptr(),
            EXCLUDE_PLIST.as_ptr().cast(),
            EXCLUDE_PLIST.len(),
            0,
            0,
        );
    }
}
#[cfg(not(target_os = "macos"))]
fn exclude_from_backup(_: &Path) {}
/// Extract the reviewed native vendor tree, including required helpers and
/// resources. Links, special files and path traversal are never followed.
fn extract(archive: &Path, target: &Path, pin: &Pin) -> io::Result<()> {
    let mut reader = GzDecoder::new(File::open(archive)?);
    let mut header = [0; 512];
    let mut seen = std::collections::BTreeSet::new();
    let mut total = 0u64;
    loop {
        reader.read_exact(&mut header)?;
        if header.iter().all(|b| *b == 0) {
            break;
        }
        let field = |range: std::ops::Range<usize>| {
            String::from_utf8_lossy(&header[range])
                .trim_end_matches('\0')
                .to_string()
        };
        let name = field(0..100);
        let prefix = field(345..500);
        let name = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if name.starts_with('/') || name.split('/').any(|s| s == "..") || name.contains('\\') {
            return Err(error("Unsafe runtime tar path"));
        }
        let size = u64::from_str_radix(field(124..136).trim_matches([' ', '\0']), 8)
            .map_err(|_| error("Invalid tar size"))?;
        let expected = u64::from_str_radix(field(148..156).trim_matches([' ', '\0']), 8)
            .map_err(|_| error("Invalid tar checksum"))?;
        let sum = header
            .iter()
            .enumerate()
            .map(|(i, b)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    *b as u64
                }
            })
            .sum::<u64>();
        if expected != sum {
            return Err(error("Invalid tar checksum"));
        }
        total = total
            .checked_add(size)
            .ok_or_else(|| error("Tar size overflow"))?;
        if total > 1024 * 1024 * 1024 {
            return Err(error("Runtime archive too large"));
        }
        let selected = match pin.provider {
            Runtime::Claude => (name == "package/claude").then(|| "bin/claude".to_owned()),
            Runtime::Codex => name
                .strip_prefix(&format!("package/vendor/{}/", pin.arch.triple()))
                .filter(|s| {
                    !s.is_empty()
                        && *s != "codex-resources/voice"
                        && !s.starts_with("codex-resources/voice/")
                })
                .map(str::to_owned),
        };
        if let Some(relative) = selected {
            let relative = relative.trim_end_matches('/').to_owned();
            if relative.is_empty()
                || relative
                    .split('/')
                    .any(|s| s.is_empty() || s == "." || s == "..")
                || !seen.insert(relative.clone())
            {
                return Err(error("Invalid or duplicate runtime path"));
            }
            let output = target.join(&relative);
            if header[156] == b'5' {
                if size != 0 {
                    return Err(error("Runtime directory carries data"));
                }
                real_dir(&output)?;
            } else {
                if !matches!(header[156], 0 | b'0') {
                    return Err(error("Nonregular runtime entry"));
                }
                real_dir(
                    output
                        .parent()
                        .ok_or_else(|| error("Missing runtime parent"))?,
                )?;
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&output)?;
                if io::copy(&mut Read::by_ref(&mut reader).take(size), &mut file)? != size {
                    return Err(error("Truncated runtime tar"));
                }
                file.sync_all()?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = u32::from_str_radix(field(100..108).trim_matches([' ', '\0']), 8)
                        .map_err(|_| error("Invalid tar mode"))?;
                    fs::set_permissions(
                        &output,
                        fs::Permissions::from_mode(if mode & 0o111 != 0 { 0o755 } else { 0o600 }),
                    )?;
                }
            }
        } else if io::copy(&mut Read::by_ref(&mut reader).take(size), &mut io::sink())? != size {
            return Err(error("Truncated runtime tar"));
        }
        let padding = (512 - size % 512) % 512;
        io::copy(
            &mut Read::by_ref(&mut reader).take(padding),
            &mut io::sink(),
        )?;
    }
    if !seen.contains(&format!("bin/{}", pin.provider.name())) {
        return Err(error("Runtime tarball lacks native executable"));
    }
    Ok(())
}

/// Checksums come from reviewed, versioned public npm packages, never from
/// runtime credentials or a mutable dist-tag.
pub fn bundled_pin(provider: Runtime, arch: Arch) -> Pin {
    let pins: Value = serde_json::from_str(include_str!("../fixtures/runtime-pins.json"))
        .expect("reviewed runtime pins");
    let package = match provider {
        Runtime::Claude => format!("@anthropic-ai/claude-code-{SYSTEM}-{}", arch.name()),
        Runtime::Codex => format!("@openai/codex-{SYSTEM}-{}", arch.name()),
    };
    let integrity = pins["pins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["package"] == package)
        .unwrap()["integrity"]
        .as_str()
        .unwrap()
        .to_owned();
    Pin {
        provider,
        arch,
        version: if provider == Runtime::Codex {
            CODEX_VERSION
        } else {
            CLAUDE_VERSION
        }
        .into(),
        integrity,
    }
}

/// The size of the archive pinned by `integrity`, where the pin says.
fn pinned_size(integrity: &str) -> Option<u64> {
    let pins: Value = serde_json::from_str(include_str!("../fixtures/runtime-pins.json")).ok()?;
    pins["pins"].as_array()?.iter().find(|p| p["integrity"] == integrity)?["size"].as_u64()
}

/// Public npm HTTPS adapter: the system's curl on the Mac, the app's own
/// network client on Linux, where a desktop may have no curl. Invoked on an
/// agent worker, never on the UI thread. No auth commands, cookies or
/// credential files.
#[derive(Default)]
pub struct NpmRegistry {
    /// A development build's loopback stand-in for npm (same paths).
    mirror: Option<String>,
    /// The app's network client, where that is what asks.
    net: Option<Arc<dyn Net>>,
    /// Set, every request in flight ends at once (Cancel), however stalled.
    stop: Arc<AtomicBool>,
}
impl NpmRegistry {
    /// Requests that end as `cancelled()` the moment `stop` is set.
    pub fn stopped_by(self, stop: Arc<AtomicBool>) -> Self {
        Self { stop, ..self }
    }
    /// npm itself; a development build given `PM_AGENT_FAKE_REGISTRY`
    /// (`http://127.0.0.1:<port>`) asks that local server instead, so a lane
    /// shows a real download without the network. Release builds never do.
    pub fn of(environment: &crate::launch::Environment) -> Self {
        let mirror = environment
            .vars
            .get("PM_AGENT_FAKE_REGISTRY")
            .filter(|base| cfg!(debug_assertions) && base.starts_with("http://127.0.0.1:"))
            .map(|base| base.trim_end_matches('/').to_owned());
        let net = match &mirror {
            _ if cfg!(target_os = "macos") => None,
            Some(_) => Some(Arc::new(crate::edge::Loopback) as Arc<dyn Net>),
            None => environment.net.clone(),
        };
        Self { mirror, net, ..Self::default() }
    }
    /// Starts a request: `extra` is what curl is told besides.
    fn get(&self, url: &str, max_bytes: u64, extra: &[&str]) -> io::Result<Download> {
        let path = match url.strip_prefix("https://registry.npmjs.org/") {
            Some(path) if !url.contains(['\r', '\n', '\\']) => path,
            None if [Runtime::Claude, Runtime::Codex]
                .iter()
                .any(|r| url.strip_prefix(crate::approved::BASE) == Some(crate::approved::path(*r))) =>
            {
                &url[crate::approved::BASE.len()..]
            }
            _ => return Err(error("Only public npm HTTPS URLs are supported")),
        };
        let (url, proto) = match &self.mirror {
            Some(base) => (format!("{base}/{path}"), "=http"),
            None => (url.to_owned(), "=https"),
        };
        if let Some(net) = &self.net {
            return self.through(net.clone(), url, max_bytes);
        }
        let mut child = std::process::Command::new("/usr/bin/curl")
            .arg("--disable")
            .args(extra)
            .args([
                "--fail",
                "--silent",
                "--show-error",
                "--proto",
                proto,
                "--connect-timeout",
                "15",
                "--max-filesize",
                &max_bytes.to_string(),
                "--",
                &url,
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| error("Missing curl stdout"))?;
        // Read on its own thread: a request stalled on DNS or a dead
        // connection never holds the worker past a Cancel.
        let (send, chunks) = std::sync::mpsc::sync_channel(4);
        let reader = std::thread::Builder::new()
            .name("pm-runtime-download".into())
            .spawn(move || {
                let mut buf = vec![0; 256 * 1024];
                while let Ok(n @ 1..) = stdout.read(&mut buf) {
                    if send.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            });
        if let Err(error) = reader {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok(Download {
            from: Source::Curl(child),
            chunks,
            chunk: vec![],
            at: 0,
            finished: false,
            stop: self.stop.clone(),
        })
    }
    /// The request through the app's network client, on a thread of its own.
    /// Ends when nothing has arrived for 30 seconds.
    fn through(&self, net: Arc<dyn Net>, url: String, max_bytes: u64) -> io::Result<Download> {
        let (send, chunks) = std::sync::mpsc::sync_channel(4);
        let quit = Arc::new(AtomicBool::new(false));
        let halt = quit.clone();
        let worker = std::thread::Builder::new()
            .name("pm-runtime-download".into())
            .spawn(move || {
                let net = crate::edge::Idle { inner: net, after: Duration::from_secs(30) };
                let request = NetRequest { method: "GET", url: &url, headers: &[], body: &[] };
                let (mut left, mut why) = (max_bytes, None);
                let result = net.stream(&request, &halt, &mut |chunk| {
                    let refused = match chunk {
                        Chunk::Status(200) => None,
                        Chunk::Status(_) => Some((io::ErrorKind::Other, "npm refused the request")),
                        Chunk::Data(bytes) if bytes.len() as u64 > left => {
                            Some((io::ErrorKind::InvalidData, "npm sent more than expected"))
                        }
                        Chunk::Data(bytes) => {
                            left -= bytes.len() as u64;
                            return send.send(bytes.to_vec()).map_err(|_| "Nobody reads this any more.".into());
                        }
                    };
                    match refused {
                        Some((_, text)) => {
                            why = refused;
                            Err(text.into())
                        }
                        None => Ok(()),
                    }
                });
                result.map_err(|error| {
                    let (kind, text) = why.unwrap_or((io::ErrorKind::NotConnected, error.as_str()));
                    io::Error::new(kind, format!("npm runtime download failed: {text}"))
                })
            })?;
        Ok(Download {
            from: Source::Net { quit, worker: Some(worker) },
            chunks,
            chunk: vec![],
            at: 0,
            finished: false,
            stop: self.stop.clone(),
        })
    }
}
impl NpmRegistry {
    /// The runtime's newest signed approval, unread. Small, and a sign-in
    /// may be waiting on it: ten seconds at most.
    pub fn approval(&self, runtime: Runtime) -> io::Result<Vec<u8>> {
        let max = crate::approved::MAX_BYTES;
        let mut bytes = vec![];
        let url = format!("{}{}", crate::approved::BASE, crate::approved::path(runtime));
        self.get(&url, max, &["--max-time", "10"])?
            .take(max)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}
/// What a download's bytes come from.
enum Source {
    Curl(std::process::Child),
    Net { quit: Arc<AtomicBool>, worker: Option<std::thread::JoinHandle<io::Result<()>>> },
}
impl Source {
    /// Stops it short.
    fn stop(&mut self) {
        match self {
            Self::Curl(child) => {
                let _ = child.kill();
                let _ = child.wait();
            }
            // The thread sees it within a moment and ends by itself.
            Self::Net { quit, .. } => quit.store(true, Ordering::Release),
        }
    }
    /// How it ended, once its last bytes are read.
    fn end(&mut self) -> io::Result<()> {
        match self {
            Self::Curl(child) => match child.wait()? {
                status if status.success() => Ok(()),
                status => Err(curl_failure(status.code())),
            },
            Self::Net { worker, .. } => worker
                .take()
                .map_or(Ok(()), |w| w.join().unwrap_or_else(|_| Err(error("The download broke off")))),
        }
    }
}
struct Download {
    from: Source,
    chunks: std::sync::mpsc::Receiver<Vec<u8>>,
    chunk: Vec<u8>,
    at: usize,
    finished: bool,
    stop: Arc<AtomicBool>,
}
impl Read for Download {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use std::sync::mpsc::RecvTimeoutError;
        while self.at == self.chunk.len() {
            if self.finished {
                return Ok(0);
            }
            if self.stop.load(Ordering::Acquire) {
                self.finished = true;
                self.from.stop();
                // Not `Interrupted`, which `read_to_end` would retry.
                return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "The download was cancelled."));
            }
            match self.chunks.recv_timeout(Duration::from_millis(50)) {
                Ok(chunk) => (self.chunk, self.at) = (chunk, 0),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.finished = true;
                    self.from.end()?;
                }
            }
        }
        let n = buf.len().min(self.chunk.len() - self.at);
        buf[..n].copy_from_slice(&self.chunk[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}
impl Drop for Download {
    fn drop(&mut self) {
        if !self.finished {
            self.from.stop();
        }
    }
}
/// What stopped a request, from curl's own exit code (its message, which
/// names the URL, is never shown).
fn curl_failure(code: Option<i32>) -> io::Error {
    let (kind, why) = match code {
        Some(6) => (io::ErrorKind::NotConnected, "npm's address couldn't be looked up (DNS)"),
        Some(5 | 7) => (io::ErrorKind::NotConnected, "npm couldn't be reached"),
        Some(28) => (io::ErrorKind::TimedOut, "npm didn't answer in time"),
        Some(35 | 52 | 55 | 56) => (io::ErrorKind::NotConnected, "the connection to npm broke off"),
        Some(22) => (io::ErrorKind::Other, "npm refused the request"),
        Some(63) => (io::ErrorKind::InvalidData, "npm sent more than expected"),
        _ => (io::ErrorKind::Other, "curl failed"),
    };
    io::Error::new(kind, format!("npm runtime download failed: {why} (curl {})", code.unwrap_or(-1)))
}
impl Registry for NpmRegistry {
    fn metadata(&mut self, url: &str) -> io::Result<Value> {
        // A small request: done within a minute.
        let mut download = self.get(url, 1024 * 1024, &["--max-time", "60"])?;
        let mut bytes = vec![];
        Read::by_ref(&mut download)
            .take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > 1024 * 1024 {
            return Err(error("Oversized npm metadata"));
        }
        Ok(serde_json::from_slice(&bytes)?)
    }
    /// The archive's size. npm's CDN answers a HEAD without a length, so
    /// this asks for its first byte and reads the total from Content-Range
    /// (a server that ignores the range sends the whole length, and curl
    /// stops at the headers: the size limit is one byte).
    fn length(&mut self, url: &str) -> Option<u64> {
        // The app's network client reports no headers: a pin names the size.
        if self.net.is_some() {
            return None;
        }
        let download = self
            .get(
                url,
                1,
                &[
                    "--range",
                    "0-0",
                    "--dump-header",
                    "-",
                    "--output",
                    "/dev/null",
                    "--max-time",
                    "15",
                ],
            )
            .ok()?;
        let mut headers = vec![];
        // A failed size is no failed download: the bar runs without a total.
        let _ = download.take(64 * 1024).read_to_end(&mut headers);
        archive_size(&String::from_utf8_lossy(&headers))
    }
    fn download(&mut self, url: &str) -> io::Result<Box<dyn Read>> {
        // The archive (~180 MB) takes as long as the connection needs; a
        // stall (under 1 KB/s for 30 s) ends it.
        Ok(Box::new(self.get(
            url,
            512 * 1024 * 1024,
            &["--speed-limit", "1024", "--speed-time", "30"],
        )?))
    }
}
/// An archive's size from the headers of a one-byte range request: the
/// total in the last Content-Range, else (the range ignored) the last
/// Content-Length. curl prints one header block per redirect.
pub fn archive_size(headers: &str) -> Option<u64> {
    let last = |name: &str| {
        headers.lines().rev().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    };
    match last("content-range") {
        Some(range) => range.rsplit_once('/')?.1.parse().ok(),
        None => last("content-length")?.parse().ok(),
    }
}
#[derive(Default)]
pub struct NativeProbe;
impl Probe for NativeProbe {
    fn version(&mut self, binary: &Path) -> io::Result<String> {
        let mut child = crate::child::own_group(
            std::process::Command::new(binary)
                .arg("--version")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("LANG", "C")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null()),
        )
        .spawn()?;
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut bytes = vec![];
            let result = stdout.take(4097).read_to_end(&mut bytes).map(|_| bytes);
            let _ = tx.send(result);
        });
        let end = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if let Some(status) = child.try_wait()? {
                let bytes = rx
                    .recv_timeout(std::time::Duration::from_secs(1))
                    .map_err(|_| error("Runtime version pipe did not close"))??;
                if !status.success() || bytes.len() > 4096 {
                    return Err(unfit("Runtime version probe failed"));
                }
                return String::from_utf8(bytes)
                    .map_err(|_| error("Runtime version was not UTF-8"));
            }
            if std::time::Instant::now() >= end {
                crate::child::end(&mut child, Duration::ZERO);
                return Err(error("Runtime version probe timed out"));
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}
fn sync_tree(root: &Path) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_tree(&entry.path())?;
        }
    }
    File::open(root)?.sync_all()
}
