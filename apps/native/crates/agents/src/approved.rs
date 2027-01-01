//! The runtime versions Powermove has approved since this build shipped.
//!
//! Claude Code and Codex are always exact npm packages, by version and SHA-512
//! (`runtime::Pin`), never npm's own idea of "latest". The pins a build ships
//! with are its floor. This lets a newer one take its place without an app
//! release: `.github/workflows/runtime-updates.yml` tests each candidate and
//! signs a small approval, the app reads it about once a day, and the usual
//! quiet upgrade (`account::Accounts::upgrade`) installs what it names.
//!
//! What an approval can do is narrow. Each runtime has a key of its own, and
//! an approval must verify against that key in this build. It can't go back to
//! an earlier approval, it never moves below the build's own pin, and what it
//! names must also carry its maker's code signature (`SignedProbe`) before it
//! is run. On Linux the makers sign their checksums instead: those are checked
//! before the approval is signed. An empty key turns a runtime's updates off.
use crate::{
    runtime::{self, Arch, NativeProbe, Pin, Probe, Runtime, unfit},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    cmp::Ordering,
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

/// Each runtime's approval is on a branch of its own that only the workflow
/// writes: `<BASE><path(runtime)>`.
pub(crate) const BASE: &str = "https://raw.githubusercontent.com/iterative-computer/powermove/";
pub(crate) fn path(runtime: Runtime) -> &'static str {
    match runtime {
        Runtime::Claude => "claude-runtime/approved.json",
        Runtime::Codex => "codex-runtime/approved.json",
    }
}
/// Signed ahead of the payload, so a key's signature on anything else is
/// never an approval. `packaging/runtime_updates.py` writes the same.
fn domain(runtime: Runtime) -> &'static [u8] {
    match runtime {
        Runtime::Claude => b"powermove-claude-runtime-v1\n",
        Runtime::Codex => b"powermove-codex-runtime-v1\n",
    }
}
/// The public key approvals are signed for (base64, 32 bytes).
fn key(runtime: Runtime) -> &'static str {
    match runtime {
        Runtime::Claude => include_str!("../fixtures/claude-approval-key.txt"),
        Runtime::Codex => include_str!("../fixtures/codex-approval-key.txt"),
    }
}
/// Who signs the runtime's code: name, its executable's identifier, team.
fn maker(runtime: Runtime) -> (&'static str, &'static str, &'static str) {
    match runtime {
        Runtime::Claude => ("Anthropic", "com.anthropic.claude-code", "Q6L2SF6YDW"),
        Runtime::Codex => ("OpenAI", "codex", "2DC432GLL2"),
    }
}
pub(crate) const MAX_BYTES: u64 = 16 * 1024;
const EVERY: Duration = Duration::from_secs(20 * 60 * 60);
/// A version that didn't install here is left alone this long.
const REFUSED_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// The file as published: the payload's exact text and its signature.
#[derive(Serialize, Deserialize)]
struct Envelope {
    payload: String,
    signature: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    /// Goes up with every approval, so an older one is never taken again. A
    /// newer approval may name an older version (taking a bad one back).
    pub sequence: u64,
    /// None: every build goes back to its own pin.
    pub release: Option<Release>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    /// The Macs' archives, each by its SHA-512.
    pub arm64: String,
    pub x64: String,
    /// Linux's. Approvals from before it was named have none.
    #[serde(rename = "linux-x64")]
    pub linux_x64: Option<Archive>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Archive {
    pub integrity: String,
    pub size: Option<u64>,
}
impl Release {
    /// The archive for this system.
    fn archive(self, arch: Arch) -> Option<Archive> {
        match arch {
            Arch::X64 if cfg!(target_os = "linux") => self.linux_x64,
            Arch::Arm64 if cfg!(target_os = "linux") => None,
            Arch::Arm64 => Some(Archive { integrity: self.arm64, size: None }),
            Arch::X64 => Some(Archive { integrity: self.x64, size: None }),
        }
    }
}
/// `2.1.354` in order; anything else (a prerelease) is no release version.
fn number(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.split('.').map(|p| {
        (!p.is_empty() && p.len() < 10 && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.parse().ok())
            .flatten()
    });
    let number = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(number)
}
/// What an app may ask about approvals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Updates {
    /// Nothing: a development, lane or profile launch.
    #[default]
    Never,
    /// Download Updates Automatically is off. Nothing newer comes, but an
    /// approved version already in use can still be taken back.
    Withdrawals,
    On,
}
/// `Updates`, shared with the app's setting.
#[derive(Debug, Default)]
pub struct Switch(std::sync::atomic::AtomicU8);
impl Switch {
    pub fn new(updates: Updates) -> Self {
        Self((updates as u8).into())
    }
    pub fn set(&self, updates: Updates) {
        self.0.store(updates as u8, std::sync::atomic::Ordering::Release);
    }
    pub fn get(&self) -> Updates {
        match self.0.load(std::sync::atomic::Ordering::Acquire) {
            2 => Updates::On,
            1 => Updates::Withdrawals,
            _ => Updates::Never,
        }
    }
}
/// Where a runtime's approvals are kept and whose are believed.
#[derive(Clone, Debug)]
pub struct Approvals {
    runtime: Runtime,
    root: PathBuf,
    key: Option<VerifyingKey>,
}
impl Approvals {
    /// A development build reads its key from `PM_CLAUDE_APPROVAL_KEY` or
    /// `PM_CODEX_APPROVAL_KEY` instead when that is set, for a local proof.
    /// Release builds never do.
    pub fn new(runtime: Runtime, root: &Path, vars: &BTreeMap<String, String>) -> Self {
        let key = vars
            .get(&format!("PM_{}_APPROVAL_KEY", runtime.name().to_uppercase()))
            .filter(|_| cfg!(debug_assertions))
            .map_or(key(runtime), String::as_str);
        let key = STANDARD
            .decode(key.trim())
            .ok()
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .and_then(|bytes| VerifyingKey::from_bytes(&bytes).ok());
        Self { runtime, root: root.to_path_buf(), key }
    }
    fn file(&self, what: &str) -> PathBuf {
        self.root.join(format!("{}-{what}", self.runtime.name()))
    }
    fn read(&self, bytes: &[u8]) -> io::Result<Approval> {
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "Not a runtime approval");
        let key = self.key.as_ref().ok_or_else(bad)?;
        let envelope: Envelope = serde_json::from_slice(bytes).map_err(|_| bad())?;
        let signature = STANDARD.decode(&envelope.signature).map_err(|_| bad())?;
        let signature = Signature::from_slice(&signature).map_err(|_| bad())?;
        key.verify_strict(&[domain(self.runtime), envelope.payload.as_bytes()].concat(), &signature)
            .map_err(|_| bad())?;
        let payload: Value = serde_json::from_str(&envelope.payload).map_err(|_| bad())?;
        let release: Option<Release> = payload
            .get(self.runtime.name())
            .and_then(|r| serde_json::from_value(r.clone()).ok())
            .ok_or_else(bad)?;
        if release.as_ref().is_some_and(|r| number(&r.version).is_none()) {
            return Err(bad());
        }
        Ok(Approval { sequence: payload["sequence"].as_u64().ok_or_else(bad)?, release })
    }
    /// The approval last taken, checked again on every read.
    fn current(&self) -> Option<Approval> {
        self.key.as_ref()?;
        self.read(&fs::read(self.file("approved.json")).ok()?).ok()
    }
    /// The approved version in use: newer than the build's own pin.
    fn raised(&self) -> Option<Release> {
        let own = runtime::bundled_pin(self.runtime, runtime::current_arch()).version;
        self.current()?.release.filter(|r| number(&r.version) > number(&own))
    }
    /// Whether an app that may ask this much has anything to ask.
    pub fn asks(&self, updates: Updates) -> bool {
        match updates {
            Updates::Never => false,
            Updates::Withdrawals => self.raised().is_some(),
            Updates::On => true,
        }
    }
    /// Asks for the newest approval, at most about once a day. A request that
    /// never got an answer is asked again next time.
    pub fn check(&self, updates: Updates, fetch: impl FnOnce() -> io::Result<Vec<u8>>) {
        if self.key.is_none() || !self.asks(updates) || within(&self.file("approved-checked"), EVERY) {
            return;
        }
        let fetched = fetch();
        if fetched.as_ref().is_err_and(never_answered) {
            return;
        }
        let _ = runtime::atomic_write(&self.file("approved-checked"), b"");
        let Ok(bytes) = fetched else { return };
        let Ok(new) = self.read(&bytes) else { return };
        // With updates off only a step back is taken, never a step up.
        let back = || match (&new.release, self.raised()) {
            (Some(new), Some(old)) => number(&new.version) < number(&old.version),
            (None, _) => true,
            (Some(_), None) => false,
        };
        if self.current().is_none_or(|old| new.sequence > old.sequence) && (updates == Updates::On || back()) {
            let _ = runtime::atomic_write(&self.file("approved.json"), &bytes);
        }
    }
    /// The version this install should run: the approved one when it is
    /// newer than the build's own pin. With updates off, one that isn't here
    /// yet is left alone, unless it takes a newer one back.
    pub fn pin(&self, arch: Arch, updates: Updates) -> Pin {
        let bundled = runtime::bundled_pin(self.runtime, arch);
        let Some(release) = self.current().and_then(|a| a.release) else {
            return bundled;
        };
        let newer = |version: &str| number(version) > number(&bundled.version);
        if !newer(&release.version) {
            return bundled;
        }
        let here = runtime::installed_pin(&self.root, self.runtime, arch).filter(|pin| newer(&pin.version));
        let step = here.as_ref().map_or(Ordering::Greater, |pin| number(&release.version).cmp(&number(&pin.version)));
        if self.refused(&release.version) || (updates != Updates::On && step == Ordering::Greater) {
            // The one already here, if it was approved too and not taken
            // back since, over going back.
            return here.filter(|_| step != Ordering::Less).unwrap_or(bundled);
        }
        let version = release.version.clone();
        match release.archive(arch) {
            Some(Archive { integrity, size }) => Pin { version, integrity, size, ..bundled },
            None => bundled,
        }
    }
    /// Whether the version here is newer than the one to run: it was taken back.
    pub fn taken_back(&self, pin: &Pin) -> bool {
        runtime::installed_pin(&self.root, self.runtime, pin.arch)
            .is_some_and(|here| number(&here.version) > number(&pin.version))
    }
    /// An approved version that is wrong in itself (`runtime::unfit`: its
    /// checksum, its signature, its own `--version`): not downloaded again
    /// for a while. A full disk or no network says nothing about it.
    pub fn refuse(&self, version: &str) {
        let _ = runtime::atomic_write(&self.file("approved-refused"), version.as_bytes());
    }
    fn refused(&self, version: &str) -> bool {
        let file = self.file("approved-refused");
        within(&file, REFUSED_FOR) && fs::read(&file).is_ok_and(|v| v == version.as_bytes())
    }
}
/// The network's failure, not the answer's.
pub(crate) fn never_answered(why: &io::Error) -> bool {
    use io::ErrorKind::*;
    matches!(why.kind(), NotConnected | TimedOut | ConnectionAborted | Interrupted)
}
/// Whether `file` was written in the last `time` (never by a clock that has
/// since gone back).
fn within(file: &Path, time: Duration) -> bool {
    fs::metadata(file)
        .and_then(|m| m.modified())
        .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < time))
}

/// A runtime's version, asked only when its maker signed the executable and
/// every helper beside it (Codex runs its own).
pub struct SignedProbe(pub Runtime);
impl SignedProbe {
    fn signed(file: &Path, requirement: &str) -> io::Result<bool> {
        let status = std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "-R", requirement, "--"])
            .arg(file)
            .env_clear()
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        Ok(status.success())
    }
}
impl Probe for SignedProbe {
    /// `binary` is `<tree>/bin/<name>`.
    fn version(&mut self, binary: &Path) -> io::Result<String> {
        // A Linux program carries no signature of its own.
        if cfg!(target_os = "linux") {
            return NativeProbe.version(binary);
        }
        let (name, identifier, team) = maker(self.0);
        let theirs = format!("=anchor apple generic and certificate leaf[subject.OU] = \"{team}\"");
        let unsigned = |file: &Path| unfit(format!("{} isn't signed by {name}", file.display()));
        if !Self::signed(binary, &format!("{theirs} and identifier \"{identifier}\""))? {
            return Err(unsigned(binary));
        }
        let tree = binary.parent().and_then(Path::parent).ok_or_else(|| crate::error("Missing runtime folder"))?;
        for file in executables(tree)? {
            if file != binary && !Self::signed(&file, &theirs)? {
                return Err(unsigned(&file));
            }
        }
        NativeProbe.version(binary)
    }
}
/// Every file in `folder` that may be run.
fn executables(folder: &Path) -> io::Result<Vec<PathBuf>> {
    use std::os::unix::fs::PermissionsExt as _;
    let mut found = vec![];
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        let kind = fs::symlink_metadata(&path)?;
        if kind.is_dir() {
            found.extend(executables(&path)?);
        } else if kind.permissions().mode() & 0o111 != 0 {
            found.push(path);
        }
    }
    Ok(found)
}
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ed25519_dalek::{Signer as _, SigningKey};
    use serde_json::json;

    fn sign(seed: u8, domain: &[u8], payload: &Value) -> (String, Vec<u8>) {
        let key = SigningKey::from_bytes(&[seed; 32]);
        let payload = payload.to_string();
        let signature = key.sign(&[domain, payload.as_bytes()].concat());
        let file = json!({"payload":payload,"signature":STANDARD.encode(signature.to_bytes())});
        (STANDARD.encode(key.verifying_key().to_bytes()), file.to_string().into_bytes())
    }
    /// `payload` approved: the key to believe and the published file.
    pub(crate) fn signed(runtime: Runtime, payload: &Value) -> (String, Vec<u8>) {
        sign(7, domain(runtime), payload)
    }
    /// A machine Powermove has a build for.
    const HERE: Arch = if cfg!(target_os = "linux") { Arch::X64 } else { Arch::Arm64 };
    const BOTH: [Runtime; 2] = [Runtime::Claude, Runtime::Codex];
    struct Root(PathBuf, Approvals);
    impl Root {
        fn new(runtime: Runtime) -> Self {
            let root = std::env::temp_dir().canonicalize().unwrap().join(format!("pm-approved-{}", runtime::unique()));
            fs::create_dir_all(&root).unwrap();
            let vars = BTreeMap::from([(key_var(runtime), signed(runtime, &json!({})).0)]);
            let approvals = Approvals::new(runtime, &root, &vars);
            Self(root, approvals)
        }
        fn take(&self, file: Vec<u8>) -> String {
            let _ = fs::remove_file(self.1.file("approved-checked"));
            self.1.check(Updates::On, || Ok(file));
            self.version()
        }
        /// Puts `version` here as the active one.
        fn install(&self, version: &str) {
            let name = self.1.runtime.name();
            let tree = self.0.join(format!(".versions/{name}-{version}-x"));
            fs::create_dir_all(tree.join("bin")).unwrap();
            fs::write(tree.join("bin").join(name), "").unwrap();
            let installed = json!({"version":version,"appVersion":"1","integrity":"sha512-z"});
            fs::write(tree.join("installed.json"), installed.to_string()).unwrap();
            let _ = fs::remove_file(self.0.join(name));
            std::os::unix::fs::symlink(&tree, self.0.join(name)).unwrap();
        }
        fn version(&self) -> String {
            self.1.pin(HERE, Updates::On).version
        }
    }
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn key_var(runtime: Runtime) -> String {
        format!("PM_{}_APPROVAL_KEY", runtime.name().to_uppercase())
    }
    fn release(runtime: Runtime, sequence: u64, version: &str) -> Value {
        json!({"sequence":sequence,(runtime.name()):{"version":version,"arm64":"sha512-a","x64":"sha512-b",
            "linux-x64":{"integrity":"sha512-c","size":9}}})
    }
    fn approve(runtime: Runtime, sequence: u64, version: &str) -> Vec<u8> {
        signed(runtime, &release(runtime, sequence, version)).1
    }
    fn own(runtime: Runtime) -> String {
        runtime::bundled_pin(runtime, HERE).version
    }

    #[test]
    fn an_approval_moves_the_pin_up_and_a_later_one_can_take_it_back() {
        for runtime in BOTH {
            let root = Root::new(runtime);
            assert_eq!(root.version(), own(runtime));
            assert_eq!(root.take(approve(runtime, 1, "999.0.1")), "999.0.1");
            let pin = |arch| root.1.pin(arch, Updates::On);
            if cfg!(target_os = "linux") {
                assert_eq!((pin(Arch::X64).integrity, pin(Arch::X64).size), ("sha512-c".into(), Some(9)));
                // Powermove has no such build, so nothing is approved for it.
                assert_eq!(pin(Arch::Arm64).version, own(runtime));
            } else {
                assert_eq!(pin(Arch::Arm64).integrity, "sha512-a");
                assert_eq!(pin(Arch::X64).integrity, "sha512-b");
            }
            assert_eq!(root.take(approve(runtime, 2, "999.0.0")), "999.0.0");
            // An earlier approval again, or one of the same turn, changes nothing.
            assert_eq!(root.take(approve(runtime, 1, "999.0.1")), "999.0.0");
            assert_eq!(root.take(approve(runtime, 2, "999.0.1")), "999.0.0");
            // Never below what this build shipped with.
            assert_eq!(root.take(approve(runtime, 3, "0.1.0")), own(runtime));
            assert_eq!(root.take(approve(runtime, 4, "999.0.2")), "999.0.2");
            assert_eq!(root.take(signed(runtime, &json!({"sequence":5,(runtime.name()):null})).1), own(runtime));
        }
    }
    /// Those signed before Linux was named are still the Macs'.
    #[test]
    fn an_approval_without_linux_leaves_it_the_builds_own() {
        for runtime in BOTH {
            let root = Root::new(runtime);
            let macs = json!({"sequence":1,(runtime.name()):{"version":"999.0.1","arm64":"sha512-a","x64":"sha512-b"}});
            let expected = if cfg!(target_os = "linux") { own(runtime) } else { "999.0.1".into() };
            assert_eq!(root.take(signed(runtime, &macs).1), expected);
        }
    }
    #[test]
    fn only_this_keys_approval_of_a_release_version_is_taken() {
        for runtime in BOTH {
            let root = Root::new(runtime);
            let payload = release(runtime, 9, "999.0.0");
            let good = signed(runtime, &payload).1;
            let changed = String::from_utf8(good.clone()).unwrap().replace("999.0.0", "999.0.1").into_bytes();
            for bad in [
                sign(8, domain(runtime), &payload).1,
                sign(7, b"", &payload).1,
                changed,
                approve(runtime, 9, "999.0.0-beta.1"),
                approve(runtime, 9, "../999"),
                b"not json".to_vec(),
            ] {
                assert_eq!(root.take(bad), own(runtime));
            }
            // A file changed on disk since it was taken is no approval either.
            assert_eq!(root.take(good.clone()), "999.0.0");
            fs::write(root.1.file("approved.json"), sign(8, domain(runtime), &payload).1).unwrap();
            assert_eq!(root.version(), own(runtime));
            // Without a key nothing is asked or believed.
            let off = Approvals { key: None, ..root.1.clone() };
            let _ = fs::remove_file(root.1.file("approved-checked"));
            off.check(Updates::On, || panic!("asked"));
            fs::write(root.1.file("approved.json"), good).unwrap();
            assert_eq!(off.pin(HERE, Updates::On).version, own(runtime));
        }
    }
    #[test]
    fn it_asks_once_a_day_and_again_after_no_answer() {
        for runtime in BOTH {
            let root = Root::new(runtime);
            let refused = || Err(io::Error::from(io::ErrorKind::NotConnected));
            root.1.check(Updates::On, refused);
            root.1.check(Updates::On, || Ok(approve(runtime, 1, "999.0.0")));
            assert_eq!(root.version(), "999.0.0");
            root.1.check(Updates::On, || panic!("asked twice in a day"));
        }
    }
    #[test]
    fn with_updates_off_a_version_in_use_can_only_be_taken_back() {
        for runtime in BOTH {
            let root = Root::new(runtime);
            let off = |file: Vec<u8>| {
                let _ = fs::remove_file(root.1.file("approved-checked"));
                root.1.check(Updates::Withdrawals, || Ok(file));
                root.version()
            };
            // On the build's own version there is nothing to take back, or to ask.
            root.1.check(Updates::Withdrawals, || panic!("asked"));
            assert_eq!(root.take(approve(runtime, 1, "999.0.1")), "999.0.1");
            let _ = fs::remove_file(root.1.file("approved-checked"));
            root.1.check(Updates::Never, || panic!("asked"));
            assert_eq!(off(approve(runtime, 2, "999.0.2")), "999.0.1", "nothing newer comes");
            assert_eq!(off(approve(runtime, 1, "999.0.0")), "999.0.1", "nor an earlier approval");
            assert_eq!(off(approve(runtime, 3, "999.0.0")), "999.0.0", "an older version does");
            assert_eq!(off(signed(runtime, &json!({"sequence":4,(runtime.name()):null})).1), own(runtime), "and a withdrawal");
            // Turned on again, the next approval comes.
            assert_eq!(root.take(approve(runtime, 5, "999.0.3")), "999.0.3");
        }
    }
    #[test]
    fn a_version_that_didnt_install_is_set_aside_for_the_one_here() {
        for runtime in BOTH {
            let root = Root::new(runtime);
            root.take(approve(runtime, 1, "999.0.1"));
            root.1.refuse("999.0.1");
            assert_eq!(root.version(), own(runtime));
            // An approved one installed earlier stays, over going back.
            root.install("999.0.0");
            assert_eq!((root.version(), root.1.pin(HERE, Updates::On).integrity), ("999.0.0".into(), "sha512-z".into()));
            // The next approval is tried.
            assert_eq!(root.take(approve(runtime, 2, "999.0.2")), "999.0.2");
            // One that was itself taken back doesn't stay, whatever becomes
            // of the version it was taken back to.
            root.install("999.0.2");
            assert_eq!(root.take(approve(runtime, 3, "999.0.1")), own(runtime), "999.0.1 is set aside");
        }
    }
    #[test]
    fn with_updates_off_only_a_version_that_is_here_or_a_step_back_is_run() {
        for runtime in BOTH {
            let root = Root::new(runtime);
            let off = || root.1.pin(HERE, Updates::Withdrawals).version;
            root.take(approve(runtime, 1, "999.0.1"));
            assert_eq!(off(), own(runtime), "approved, but never downloaded");
            root.install("999.0.0");
            assert_eq!(off(), "999.0.0", "the approved one here stays");
            root.install("999.0.1");
            assert_eq!(off(), "999.0.1");
            assert!(!root.1.taken_back(&root.1.pin(HERE, Updates::Withdrawals)));
            root.take(approve(runtime, 2, "999.0.0"));
            assert_eq!(off(), "999.0.0", "a step back is taken");
            assert!(root.1.taken_back(&root.1.pin(HERE, Updates::Withdrawals)));
            root.take(signed(runtime, &json!({"sequence":3,(runtime.name()):null})).1);
            assert_eq!(off(), own(runtime));
        }
    }
    /// What `packaging/runtime_updates.py` signs (a throwaway key's), read here.
    #[test]
    fn the_workflows_own_file_is_read() {
        for (runtime, sample) in [
            (Runtime::Claude, include_str!("../fixtures/claude-approval-sample.json")),
            (Runtime::Codex, include_str!("../fixtures/codex-approval-sample.json")),
        ] {
            let sample: Value = serde_json::from_str(sample).unwrap();
            let text = |name: &str| sample[name].as_str().unwrap().to_owned();
            let vars = BTreeMap::from([(key_var(runtime), text("signer"))]);
            let approval = Approvals::new(runtime, Path::new("/"), &vars).read(text("file").as_bytes()).unwrap();
            assert_eq!((approval.sequence, approval.release.unwrap().version), (1, "999.0.0".into()));
        }
    }
    /// Each build key is empty (off) or a real one, never a typo, and none
    /// is shared: one runtime's approval is never the other's.
    #[test]
    fn the_shipped_keys_are_empty_or_valid_and_apart() {
        for runtime in BOTH {
            let shipped = Approvals::new(runtime, Path::new("/"), &BTreeMap::new());
            assert!(key(runtime).trim().is_empty() || shipped.key.is_some());
        }
        assert_ne!(key(Runtime::Claude).trim(), key(Runtime::Codex).trim());
        let codex = Root::new(Runtime::Codex);
        // The same signer, for Claude Code, and for Claude Code's version named Codex.
        for payload in [release(Runtime::Claude, 1, "999.0.0"), release(Runtime::Codex, 1, "999.0.0")] {
            assert_eq!(codex.take(signed(Runtime::Claude, &payload).1), own(Runtime::Codex));
        }
        // An approval that doesn't say is no withdrawal.
        assert_eq!(codex.take(approve(Runtime::Codex, 2, "999.0.0")), "999.0.0");
        assert_eq!(codex.take(signed(Runtime::Codex, &json!({"sequence":3})).1), "999.0.0");
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn a_binary_its_maker_didnt_sign_is_never_run() {
        for runtime in BOTH {
            let root = Root::new(runtime);
            let ran = root.0.join("ran");
            fs::create_dir(root.0.join("bin")).unwrap();
            let script = root.0.join("bin").join(runtime.name());
            fs::write(&script, format!("#!/bin/sh\ntouch {}\necho 999.0.0\n", ran.display())).unwrap();
            fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
            assert!(SignedProbe(runtime).version(&script).is_err());
            // Apple's own signature is not its maker's.
            assert!(SignedProbe(runtime).version(Path::new("/bin/ls")).is_err());
            assert!(!ran.exists());
        }
    }
}
