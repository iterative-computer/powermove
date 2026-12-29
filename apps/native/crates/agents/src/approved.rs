//! The Claude Code version Powermove has approved since this build shipped.
//!
//! Claude Code is always an exact npm package, by version and SHA-512
//! (`runtime::Pin`), never npm's own idea of "latest". The pin a build ships
//! with is its floor. This lets a newer one take its place without an app
//! release: `.github/workflows/claude-runtime.yml` tests each candidate and
//! signs a small approval, the app reads it about once a day, and the usual
//! quiet upgrade (`account::Accounts::upgrade`) installs what it names.
//!
//! What an approval can do is narrow. It must verify against the key in this
//! build, it can't go back to an earlier approval, it never moves below the
//! build's own pin, and what it names must also carry Anthropic's own code
//! signature (`AnthropicProbe`) before it is run. An empty key turns all of
//! this off.
use crate::{
    runtime::{self, Arch, NativeProbe, Pin, Probe, Runtime, unfit},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

/// The approval, on a branch of its own that only the workflow writes.
pub const URL: &str =
    "https://raw.githubusercontent.com/iterative-computer/powermove/claude-runtime/approved.json";
/// Signed ahead of the payload, so the key's signature on anything else is
/// never an approval. `packaging/claude_runtime.py` writes the same.
const DOMAIN: &[u8] = b"powermove-claude-runtime-v1\n";
/// The public key approvals are signed for (base64, 32 bytes).
const KEY: &str = include_str!("../fixtures/claude-approval-key.txt");
const FILE: &str = "claude-approved.json";
const CHECKED: &str = "claude-approved-checked";
const REFUSED: &str = "claude-approved-refused";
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
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Approval {
    /// Goes up with every approval, so an older one is never taken again. A
    /// newer approval may name an older version (taking a bad one back).
    pub sequence: u64,
    /// None: every build goes back to its own pin.
    pub claude: Option<Release>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub arm64: String,
    pub x64: String,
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
/// Where approvals are kept and whose are believed.
#[derive(Clone, Debug)]
pub struct Approvals {
    root: PathBuf,
    key: Option<VerifyingKey>,
}
impl Approvals {
    /// A development build reads its key from `PM_CLAUDE_APPROVAL_KEY`
    /// instead when that is set, for a local proof. Release builds never do.
    pub fn new(root: &Path, vars: &BTreeMap<String, String>) -> Self {
        let key = vars
            .get("PM_CLAUDE_APPROVAL_KEY")
            .filter(|_| cfg!(debug_assertions))
            .map_or(KEY, String::as_str);
        let key = STANDARD
            .decode(key.trim())
            .ok()
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .and_then(|bytes| VerifyingKey::from_bytes(&bytes).ok());
        Self { root: root.to_path_buf(), key }
    }
    fn read(&self, bytes: &[u8]) -> io::Result<Approval> {
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "Not a Claude Code approval");
        let key = self.key.as_ref().ok_or_else(bad)?;
        let envelope: Envelope = serde_json::from_slice(bytes).map_err(|_| bad())?;
        let signature = STANDARD.decode(&envelope.signature).map_err(|_| bad())?;
        let signature = Signature::from_slice(&signature).map_err(|_| bad())?;
        key.verify_strict(&[DOMAIN, envelope.payload.as_bytes()].concat(), &signature)
            .map_err(|_| bad())?;
        let approval: Approval = serde_json::from_str(&envelope.payload).map_err(|_| bad())?;
        if approval.claude.as_ref().is_some_and(|r| number(&r.version).is_none()) {
            return Err(bad());
        }
        Ok(approval)
    }
    /// The approval last taken, checked again on every read.
    fn current(&self) -> Option<Approval> {
        self.key.as_ref()?;
        self.read(&fs::read(self.root.join(FILE)).ok()?).ok()
    }
    /// The approved version in use: newer than the build's own pin.
    fn raised(&self) -> Option<Release> {
        let own = runtime::bundled_pin(Runtime::Claude, runtime::current_arch()).version;
        self.current()?.claude.filter(|r| number(&r.version) > number(&own))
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
        if self.key.is_none() || !self.asks(updates) || within(&self.root.join(CHECKED), EVERY) {
            return;
        }
        let fetched = fetch();
        if fetched.as_ref().is_err_and(never_answered) {
            return;
        }
        let _ = runtime::atomic_write(&self.root.join(CHECKED), b"");
        let Ok(bytes) = fetched else { return };
        let Ok(new) = self.read(&bytes) else { return };
        // With updates off only a step back is taken, never a step up.
        let back = || match (&new.claude, self.raised()) {
            (Some(new), Some(old)) => number(&new.version) < number(&old.version),
            (None, _) => true,
            (Some(_), None) => false,
        };
        if self.current().is_none_or(|old| new.sequence > old.sequence) && (updates == Updates::On || back()) {
            let _ = runtime::atomic_write(&self.root.join(FILE), &bytes);
        }
    }
    /// The Claude Code this install should run: the approved one when it is
    /// newer than the build's own pin. With updates off, one that isn't here
    /// yet is left alone, unless it takes a newer one back.
    pub fn pin(&self, arch: Arch, updates: Updates) -> Pin {
        let bundled = runtime::bundled_pin(Runtime::Claude, arch);
        let Some(release) = self.current().and_then(|a| a.claude) else {
            return bundled;
        };
        let newer = |version: &str| number(version) > number(&bundled.version);
        if !newer(&release.version) {
            return bundled;
        }
        let here = runtime::installed_pin(&self.root, Runtime::Claude, arch).filter(|pin| newer(&pin.version));
        let step = here.as_ref().map_or(Ordering::Greater, |pin| number(&release.version).cmp(&number(&pin.version)));
        if self.refused(&release.version) || (updates != Updates::On && step == Ordering::Greater) {
            // The one already here, if it was approved too and not taken
            // back since, over going back.
            return here.filter(|_| step != Ordering::Less).unwrap_or(bundled);
        }
        Pin {
            integrity: match arch {
                Arch::Arm64 => release.arm64,
                Arch::X64 => release.x64,
            },
            version: release.version,
            ..bundled
        }
    }
    /// Whether the version here is newer than the one to run: it was taken back.
    pub fn taken_back(&self, pin: &Pin) -> bool {
        runtime::installed_pin(&self.root, Runtime::Claude, pin.arch)
            .is_some_and(|here| number(&here.version) > number(&pin.version))
    }
    /// An approved version that is wrong in itself (`runtime::unfit`: its
    /// checksum, its signature, its own `--version`): not downloaded again
    /// for a while. A full disk or no network says nothing about it.
    pub fn refuse(&self, version: &str) {
        let _ = runtime::atomic_write(&self.root.join(REFUSED), version.as_bytes());
    }
    fn refused(&self, version: &str) -> bool {
        let file = self.root.join(REFUSED);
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

/// Claude Code's version, asked only of a binary Anthropic signed.
pub struct AnthropicProbe;
impl Probe for AnthropicProbe {
    fn version(&mut self, binary: &Path) -> io::Result<String> {
        let signed = std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "-R"])
            .arg(
                "=anchor apple generic and identifier \"com.anthropic.claude-code\" \
                 and certificate leaf[subject.OU] = \"Q6L2SF6YDW\"",
            )
            .arg("--")
            .arg(binary)
            .env_clear()
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if !signed.success() {
            return Err(unfit("Claude Code isn't signed by Anthropic"));
        }
        NativeProbe.version(binary)
    }
}
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ed25519_dalek::{Signer as _, SigningKey};
    use serde_json::{Value, json};

    fn sign(seed: u8, domain: &[u8], payload: &Value) -> (String, Vec<u8>) {
        let key = SigningKey::from_bytes(&[seed; 32]);
        let payload = payload.to_string();
        let signature = key.sign(&[domain, payload.as_bytes()].concat());
        let file = json!({"payload":payload,"signature":STANDARD.encode(signature.to_bytes())});
        (STANDARD.encode(key.verifying_key().to_bytes()), file.to_string().into_bytes())
    }
    /// `payload` approved: the key to believe and the published file.
    pub(crate) fn signed(payload: &Value) -> (String, Vec<u8>) {
        sign(7, DOMAIN, payload)
    }
    struct Root(PathBuf, Approvals);
    impl Root {
        fn new() -> Self {
            let root = std::env::temp_dir().canonicalize().unwrap().join(format!("pm-approved-{}", runtime::unique()));
            fs::create_dir_all(&root).unwrap();
            let vars = BTreeMap::from([("PM_CLAUDE_APPROVAL_KEY".to_owned(), signed(&json!({})).0)]);
            let approvals = Approvals::new(&root, &vars);
            Self(root, approvals)
        }
        fn take(&self, file: Vec<u8>) -> String {
            let _ = fs::remove_file(self.0.join(CHECKED));
            self.1.check(Updates::On, || Ok(file));
            self.version()
        }
        /// Puts `version` here as the active one.
        fn install(&self, version: &str) {
            let tree = self.0.join(format!(".versions/claude-{version}-x"));
            fs::create_dir_all(tree.join("bin")).unwrap();
            fs::write(tree.join("bin/claude"), "").unwrap();
            let installed = json!({"version":version,"appVersion":"1","integrity":"sha512-z"});
            fs::write(tree.join("installed.json"), installed.to_string()).unwrap();
            let _ = fs::remove_file(self.0.join("claude"));
            std::os::unix::fs::symlink(&tree, self.0.join("claude")).unwrap();
        }
        fn version(&self) -> String {
            self.1.pin(Arch::Arm64, Updates::On).version
        }
    }
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn approve(sequence: u64, version: &str) -> Vec<u8> {
        signed(&json!({"sequence":sequence,"claude":{"version":version,"arm64":"sha512-a","x64":"sha512-b"}})).1
    }
    const OWN: &str = runtime::CLAUDE_VERSION;

    #[test]
    fn an_approval_moves_the_pin_up_and_a_later_one_can_take_it_back() {
        let root = Root::new();
        assert_eq!(root.version(), OWN);
        assert_eq!(root.take(approve(1, "999.0.1")), "999.0.1");
        assert_eq!(root.1.pin(Arch::Arm64, Updates::On).integrity, "sha512-a");
        assert_eq!(root.1.pin(Arch::X64, Updates::On).integrity, "sha512-b");
        assert_eq!(root.take(approve(2, "999.0.0")), "999.0.0");
        // An earlier approval again, or one of the same turn, changes nothing.
        assert_eq!(root.take(approve(1, "999.0.1")), "999.0.0");
        assert_eq!(root.take(approve(2, "999.0.1")), "999.0.0");
        // Never below what this build shipped with.
        assert_eq!(root.take(approve(3, "2.1.0")), OWN);
        assert_eq!(root.take(approve(4, "999.0.2")), "999.0.2");
        assert_eq!(root.take(signed(&json!({"sequence":5,"claude":null})).1), OWN);
    }
    #[test]
    fn only_this_keys_approval_of_a_release_version_is_taken() {
        let root = Root::new();
        let payload = json!({"sequence":9,"claude":{"version":"999.0.0","arm64":"sha512-a","x64":"sha512-b"}});
        let good = signed(&payload).1;
        let changed = String::from_utf8(good.clone()).unwrap().replace("999.0.0", "999.0.1").into_bytes();
        for bad in [
            sign(8, DOMAIN, &payload).1,
            sign(7, b"", &payload).1,
            changed,
            approve(9, "999.0.0-beta.1"),
            approve(9, "../999"),
            b"not json".to_vec(),
        ] {
            assert_eq!(root.take(bad), OWN);
        }
        // A file changed on disk since it was taken is no approval either.
        assert_eq!(root.take(good.clone()), "999.0.0");
        fs::write(root.0.join(FILE), sign(8, DOMAIN, &payload).1).unwrap();
        assert_eq!(root.version(), OWN);
        // Without a key nothing is asked or believed.
        let off = Approvals { key: None, ..root.1.clone() };
        let _ = fs::remove_file(root.0.join(CHECKED));
        off.check(Updates::On, || panic!("asked"));
        fs::write(root.0.join(FILE), good).unwrap();
        assert_eq!(off.pin(Arch::Arm64, Updates::On).version, OWN);
    }
    #[test]
    fn it_asks_once_a_day_and_again_after_no_answer() {
        let root = Root::new();
        let refused = || Err(io::Error::from(io::ErrorKind::NotConnected));
        root.1.check(Updates::On, refused);
        root.1.check(Updates::On, || Ok(approve(1, "999.0.0")));
        assert_eq!(root.version(), "999.0.0");
        root.1.check(Updates::On, || panic!("asked twice in a day"));
    }
    #[test]
    fn with_updates_off_a_version_in_use_can_only_be_taken_back() {
        let root = Root::new();
        let off = |file: Vec<u8>| {
            let _ = fs::remove_file(root.0.join(CHECKED));
            root.1.check(Updates::Withdrawals, || Ok(file));
            root.version()
        };
        // On the build's own version there is nothing to take back, or to ask.
        root.1.check(Updates::Withdrawals, || panic!("asked"));
        assert_eq!(root.take(approve(1, "999.0.1")), "999.0.1");
        let _ = fs::remove_file(root.0.join(CHECKED));
        root.1.check(Updates::Never, || panic!("asked"));
        assert_eq!(off(approve(2, "999.0.2")), "999.0.1", "nothing newer comes");
        assert_eq!(off(approve(1, "999.0.0")), "999.0.1", "nor an earlier approval");
        assert_eq!(off(approve(3, "999.0.0")), "999.0.0", "an older version does");
        assert_eq!(off(signed(&json!({"sequence":4,"claude":null})).1), OWN, "and a withdrawal");
        // Turned on again, the next approval comes.
        assert_eq!(root.take(approve(5, "999.0.3")), "999.0.3");
    }
    #[test]
    fn a_version_that_didnt_install_is_set_aside_for_the_one_here() {
        let root = Root::new();
        root.take(approve(1, "999.0.1"));
        root.1.refuse("999.0.1");
        assert_eq!(root.version(), OWN);
        // An approved one installed earlier stays, over going back.
        root.install("999.0.0");
        assert_eq!((root.version(), root.1.pin(Arch::Arm64, Updates::On).integrity), ("999.0.0".into(), "sha512-z".into()));
        // The next approval is tried.
        assert_eq!(root.take(approve(2, "999.0.2")), "999.0.2");
        // One that was itself taken back doesn't stay, whatever becomes of
        // the version it was taken back to.
        root.install("999.0.2");
        assert_eq!(root.take(approve(3, "999.0.1")), OWN, "999.0.1 is set aside");
    }
    #[test]
    fn with_updates_off_only_a_version_that_is_here_or_a_step_back_is_run() {
        let root = Root::new();
        let off = || root.1.pin(Arch::Arm64, Updates::Withdrawals).version;
        root.take(approve(1, "999.0.1"));
        assert_eq!(off(), OWN, "approved, but never downloaded");
        root.install("999.0.0");
        assert_eq!(off(), "999.0.0", "the approved one here stays");
        root.install("999.0.1");
        assert_eq!(off(), "999.0.1");
        assert!(!root.1.taken_back(&root.1.pin(Arch::Arm64, Updates::Withdrawals)));
        root.take(approve(2, "999.0.0"));
        assert_eq!(off(), "999.0.0", "a step back is taken");
        assert!(root.1.taken_back(&root.1.pin(Arch::Arm64, Updates::Withdrawals)));
        root.take(signed(&json!({"sequence":3,"claude":null})).1);
        assert_eq!(off(), OWN);
    }
    /// What `packaging/claude_runtime.py` signs (a throwaway key's), read here.
    #[test]
    fn the_workflows_own_file_is_read() {
        let sample: Value = serde_json::from_str(include_str!("../fixtures/claude-approval-sample.json")).unwrap();
        let text = |name: &str| sample[name].as_str().unwrap().to_owned();
        let vars = BTreeMap::from([("PM_CLAUDE_APPROVAL_KEY".to_owned(), text("signer"))]);
        let approval = Approvals::new(Path::new("/"), &vars).read(text("file").as_bytes()).unwrap();
        assert_eq!((approval.sequence, approval.claude.unwrap().version), (1, "999.0.0".into()));
    }
    /// The build's own key is empty (off) or a real one, never a typo.
    #[test]
    fn the_shipped_key_is_empty_or_valid() {
        assert!(KEY.trim().is_empty() || Approvals::new(Path::new("/"), &BTreeMap::new()).key.is_some());
    }
    #[test]
    fn a_binary_anthropic_didnt_sign_is_never_run() {
        let root = Root::new();
        let ran = root.0.join("ran");
        let script = root.0.join("claude");
        fs::write(&script, format!("#!/bin/sh\ntouch {}\necho 999.0.0\n", ran.display())).unwrap();
        fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert!(AnthropicProbe.version(&script).is_err());
        // Apple's own signature is not Anthropic's.
        assert!(AnthropicProbe.version(Path::new("/bin/ls")).is_err());
        assert!(!ran.exists());
    }
}
