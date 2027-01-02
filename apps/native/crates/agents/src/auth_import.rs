//! Auth import: with the person's say-so, Powermove's Claude Code and Codex
//! use the login the person's own Claude Code or Codex already has on this
//! Mac, so they don't sign in twice.
//!
//! The login is shared, never copied. Both providers rotate refresh tokens,
//! so a copy and its original each hold a token only one of them may spend:
//! whichever refreshes second is refused (`refresh_token_reused`) and signed
//! out. A shared login has one store, one commit lock and one current token,
//! and each runtime adopts the token the other just saved rather than
//! spending its own.
//!
//! - Codex (its default file store): Powermove's Codex home keeps its own
//!   config, MCP servers and sessions; only its `auth.json` is a link to the
//!   person's. Codex 0.169 resolves the link on every save (an atomic replace
//!   of the target) and takes its commit lock beside the target, so both
//!   homes commit through one lock. A Keychain (`keyring`, `auto`) store is
//!   never offered: its item is keyed by the CLI's own home, so Powermove
//!   could only copy it.
//! - Claude Code: Powermove's config dir stays its own, and
//!   `CLAUDE_SECURESTORAGE_CONFIG_DIR` (empty: the default `~/.claude`)
//!   points only its credential store at the person's: the same Keychain
//!   item (`Claude Code-credentials`), plaintext fallback and refresh lock.
//!   Claude Code reads and writes that item with `/usr/bin/security`, which
//!   the item's access list already trusts, so sharing it shows no prompt.
//!
//! Until the person asks, no credential is read: only whether a login exists
//! (a file's metadata, a Keychain item's attributes). Stopping only unlinks:
//! signing out would revoke the shared tokens and sign the CLI out too.
//!
//! The Mac only: elsewhere no login but Powermove's own is looked for.
use pm_environment::here;
use crate::{Provider, launch::Environment};
use std::{
    fs,
    io::Read as _,
    os::unix::fs::{DirBuilderExt as _, MetadataExt as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// Codex's login file, in its home.
const AUTH: &str = "auth.json";
/// In Powermove's Claude Code home: its credentials are the person's.
const CLAUDE_SHARED: &str = ".powermove-shared-login";
/// In each runtime home: the person's login as it was when sharing it ended,
/// so the same ended login isn't offered again.
const ENDED: &str = ".powermove-shared-login-ended";
/// Claude Code's credentials item in the default config dir.
const CLAUDE_SERVICE: &str = "Claude Code-credentials";

pub const CLAUDE_ENDED: &str =
    here!("Your Claude Code login on this Mac ended, so Powermove stopped using it.");
pub const CODEX_ENDED: &str = here!("Your Codex login on this Mac ended, so Powermove stopped using it.");

/// The home whose `.claude` and `.codex` hold the person's own logins:
/// theirs, or a development build's stand-in (`PM_AGENT_IMPORT_HOME`).
fn person_home(env: &Environment) -> Option<(PathBuf, bool)> {
    if cfg!(debug_assertions)
        && let Some(home) = env.vars.get("PM_AGENT_IMPORT_HOME").filter(|h| h.starts_with('/'))
    {
        return Some((PathBuf::from(home), false));
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let home = env.vars.get("HOME").filter(|h| h.starts_with('/')).map(PathBuf::from)?;
    // Claude Code's default store (the unsuffixed Keychain item) is the
    // account's own home's, never a stand-in HOME's.
    let default = account_home().is_some_and(|own| own == home);
    Some((home, default))
}
fn account_home() -> Option<PathBuf> {
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    let mut buf = vec![0 as libc::c_char; 4096];
    // SAFETY: getpwuid_r fills `pw` with pointers into `buf`, read before it drops.
    let found = unsafe { libc::getpwuid_r(libc::getuid(), &mut pw, buf.as_mut_ptr(), buf.len(), &mut out) };
    if found != 0 || out.is_null() || pw.pw_dir.is_null() {
        return None;
    }
    let dir = unsafe { std::ffi::CStr::from_ptr(pw.pw_dir) };
    Some(PathBuf::from(dir.to_str().ok()?))
}

/// Where the person's Claude Code keeps its login.
struct ClaudeStore {
    /// `CLAUDE_SECURESTORAGE_CONFIG_DIR`: empty for the default store.
    storage: String,
    /// The store's folder (its plaintext fallback and refresh lock).
    dir: PathBuf,
    service: String,
    account: String,
}
fn claude_store(env: &Environment) -> Option<ClaudeStore> {
    let (home, default) = person_home(env)?;
    let dir = home.join(".claude");
    let (storage, service) = if default {
        (String::new(), CLAUDE_SERVICE.to_owned())
    } else {
        (dir.display().to_string(), crate::account::claude_keychain_service(&dir))
    };
    // Claude Code's Keychain account: `USER`, when it is a plain name.
    let account = env
        .vars
        .get("USER")
        .filter(|u| !u.is_empty() && u.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)))
        .cloned()
        .unwrap_or_else(|| "claude-code-user".into());
    Some(ClaudeStore { storage, dir, service, account })
}
/// The person's Codex home, when its login is in Codex's file store.
fn codex_source(env: &Environment) -> Option<PathBuf> {
    let home = person_home(env)?.0.join(".codex");
    let config = match fs::read_to_string(home.join("config.toml")) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return None,
    };
    // Only the one setting that says where the login lives is read.
    let document = config.parse::<toml_edit::DocumentMut>().ok()?;
    match document.get("cli_auth_credentials_store") {
        None => {}
        Some(item) if item.as_str() == Some("file") => {}
        Some(_) => return None,
    }
    Some(home)
}

fn runtime_home(env: &Environment, provider: Provider) -> Option<PathBuf> {
    let name = match provider {
        Provider::Claude => "claude-runtime",
        Provider::Chatgpt => "codex-runtime",
        Provider::Aero | Provider::Compatible => return None,
    };
    Some(env.profile.join(name))
}
fn private_dir(path: &Path) -> Result<(), String> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|e| e.to_string())
}

/// Powermove's runtime uses the person's own login.
pub fn shared(env: &Environment, provider: Provider) -> bool {
    let Some(home) = runtime_home(env, provider) else {
        return false;
    };
    match provider {
        Provider::Claude => home.join(CLAUDE_SHARED).is_file(),
        // Powermove's own login is a file; only sharing makes it a link.
        _ => fs::symlink_metadata(home.join(AUTH)).is_ok_and(|m| m.file_type().is_symlink()),
    }
}

/// The credential store Powermove's Claude Code uses while it shares the
/// person's login (`CLAUDE_SECURESTORAGE_CONFIG_DIR`), else none.
pub fn claude_storage(env: &Environment) -> Option<String> {
    shared(env, Provider::Claude)
        .then(|| claude_store(env))
        .flatten()
        .map(|store| store.storage)
}

/// The person's login as it stands, from metadata alone: Codex's
/// `auth.json` (file store only), or Claude Code's Keychain item (its
/// attributes) and plaintext fallback. None when there's no login to share.
pub fn source_print(env: &Environment, provider: Provider) -> Option<String> {
    match provider {
        Provider::Chatgpt => {
            let file = codex_source(env)?.join(AUTH);
            let meta = fs::symlink_metadata(&file).ok().filter(|m| m.is_file() && m.len() > 0)?;
            Some(format!("{}:{}:{}:{}", meta.ino(), meta.size(), meta.mtime(), meta.mtime_nsec()))
        }
        Provider::Claude => {
            let store = claude_store(env)?;
            let item = keychain_modified(&store.service, &store.account);
            let file = fs::metadata(store.dir.join(".credentials.json"))
                .ok()
                .filter(|m| m.is_file() && m.len() > 0)
                .map(|m| format!("{}:{}:{}", m.size(), m.mtime(), m.mtime_nsec()));
            (item.is_some() || file.is_some()).then(|| {
                format!("{}|{}", item.unwrap_or_default(), file.unwrap_or_default())
            })
        }
        Provider::Aero | Provider::Compatible => None,
    }
}

/// When a generic Keychain item last changed, from its attributes alone
/// (no secret, so nothing prompts); None when it isn't there or the
/// Keychain doesn't answer.
fn keychain_modified(service: &str, account: &str) -> Option<String> {
    let mut child = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-a", account, "-s", service])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let text = reader.join().ok()?;
    (code == Some(0)).then(|| {
        text.lines()
            .find(|line| line.trim_start().starts_with("\"mdat\""))
            .map_or_else(|| "present".to_owned(), |line| line.trim().to_owned())
    })
}

/// Whether to offer the person's own login: Powermove's runtime doesn't
/// use it yet, there is one, and it isn't the one that already ended here.
pub fn offer(env: &Environment, provider: Provider) -> bool {
    let Some(home) = runtime_home(env, provider) else {
        return false;
    };
    if shared(env, provider) {
        return false;
    }
    let Some(print) = source_print(env, provider) else {
        return false;
    };
    fs::read_to_string(home.join(ENDED)).ok().as_deref() != Some(print.as_str())
}

/// Starts sharing the person's login (they asked). Codex: Powermove's
/// `auth.json` becomes a link to theirs, any unusable one of its own set
/// aside. Claude Code: its credential store becomes theirs.
pub fn share(env: &Environment, provider: Provider) -> Result<(), String> {
    let home = runtime_home(env, provider).ok_or("This provider has no login to share.")?;
    private_dir(&home)?;
    let _ = fs::remove_file(home.join(ENDED));
    match provider {
        Provider::Claude => {
            claude_store(env).ok_or(here!("Claude Code’s login wasn’t found on this Mac."))?;
            fs::write(home.join(CLAUDE_SHARED), b"").map_err(|e| e.to_string())
        }
        _ => {
            let source = codex_source(env).ok_or(here!("Codex’s login wasn’t found on this Mac."))?;
            let link = home.join(AUTH);
            match fs::symlink_metadata(&link) {
                Ok(m) if m.file_type().is_symlink() => fs::remove_file(&link).map_err(|e| e.to_string())?,
                // Powermove's own, which no longer signs in: kept aside.
                Ok(_) => fs::rename(&link, home.join("auth.json.powermove-before-shared"))
                    .map_err(|e| e.to_string())?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
            std::os::unix::fs::symlink(source.join(AUTH), &link).map_err(|e| e.to_string())
        }
    }
}

/// Stops sharing: Powermove's runtime goes back to its own (signed-out)
/// store. The person's login is left exactly as it is.
pub fn stop(env: &Environment, provider: Provider) {
    let Some(home) = runtime_home(env, provider) else {
        return;
    };
    match provider {
        Provider::Claude => {
            let _ = fs::remove_file(home.join(CLAUDE_SHARED));
        }
        _ => {
            let link = home.join(AUTH);
            if fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink()) {
                let _ = fs::remove_file(link);
            }
        }
    }
}

/// The shared login stopped working: stop sharing it, and don't offer that
/// same login again (a new sign-in in the CLI is offered).
pub fn ended(env: &Environment, provider: Provider) {
    stop(env, provider);
    if let (Some(home), Some(print)) = (runtime_home(env, provider), source_print(env, provider)) {
        let _ = fs::write(home.join(ENDED), print);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct Lane(PathBuf);
    impl Lane {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("pm-import-{name}-{}", crate::runtime::unique()));
            fs::create_dir_all(root.join("person/.codex")).unwrap();
            fs::create_dir_all(root.join("profile")).unwrap();
            Self(root)
        }
        fn env(&self) -> Environment {
            Environment {
                profile: self.0.join("profile"),
                vars: BTreeMap::from([
                    ("PM_AGENT_IMPORT_HOME".into(), self.0.join("person").display().to_string()),
                    ("USER".into(), "import-test".into()),
                ]),
                ..Default::default()
            }
        }
        fn codex(&self) -> PathBuf {
            self.0.join("person/.codex")
        }
    }
    impl Drop for Lane {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn codex_is_offered_only_for_a_file_store_login_and_shared_as_a_link() {
        let lane = Lane::new("codex");
        let env = lane.env();
        assert!(!offer(&env, Provider::Chatgpt), "no login yet");
        fs::write(lane.codex().join(AUTH), r#"{"tokens":{}}"#).unwrap();
        assert!(offer(&env, Provider::Chatgpt));
        for store in ["keyring", "auto"] {
            fs::write(lane.codex().join("config.toml"), format!("cli_auth_credentials_store = \"{store}\"\n")).unwrap();
            assert!(!offer(&env, Provider::Chatgpt), "{store}");
            assert!(share(&env, Provider::Chatgpt).is_err(), "{store}");
        }
        fs::write(lane.codex().join("config.toml"), "cli_auth_credentials_store = \"file\"\n[mcp_servers.mine]\ncommand = \"x\"\n").unwrap();
        assert!(offer(&env, Provider::Chatgpt));
        share(&env, Provider::Chatgpt).unwrap();
        let link = env.profile.join("codex-runtime").join(AUTH);
        assert_eq!(fs::read_link(&link).unwrap(), lane.codex().join(AUTH));
        assert!(shared(&env, Provider::Chatgpt));
        assert!(!offer(&env, Provider::Chatgpt));
        // Only the login: the person's config and MCP servers stay theirs.
        assert!(!env.profile.join("codex-runtime/config.toml").exists());
        stop(&env, Provider::Chatgpt);
        assert!(!link.exists() && fs::symlink_metadata(&link).is_err());
        assert!(lane.codex().join(AUTH).is_file(), "stopping never touches the person's login");
    }

    #[test]
    fn an_ended_login_isnt_offered_again_until_the_cli_signs_in_again() {
        let lane = Lane::new("ended");
        let env = lane.env();
        fs::write(lane.codex().join(AUTH), r#"{"tokens":{"refresh_token":"a"}}"#).unwrap();
        share(&env, Provider::Chatgpt).unwrap();
        ended(&env, Provider::Chatgpt);
        assert!(!shared(&env, Provider::Chatgpt));
        assert!(!offer(&env, Provider::Chatgpt));
        // The CLI signs in again: its login file is replaced.
        let next = lane.codex().join("auth.json.next");
        fs::write(&next, r#"{"tokens":{"refresh_token":"b2"}}"#).unwrap();
        fs::rename(next, lane.codex().join(AUTH)).unwrap();
        assert!(offer(&env, Provider::Chatgpt));
    }

    #[test]
    fn powermoves_own_unusable_codex_login_is_set_aside_not_deleted() {
        let lane = Lane::new("aside");
        let env = lane.env();
        fs::write(lane.codex().join(AUTH), "{}").unwrap();
        let home = env.profile.join("codex-runtime");
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join(AUTH), "own").unwrap();
        share(&env, Provider::Chatgpt).unwrap();
        assert_eq!(fs::read_to_string(home.join("auth.json.powermove-before-shared")).unwrap(), "own");
        assert!(shared(&env, Provider::Chatgpt));
    }

    #[test]
    fn claude_shares_only_its_credential_store() {
        let lane = Lane::new("claude");
        let env = lane.env();
        let dir = lane.0.join("person/.claude");
        // A stand-in HOME is never the account's default store: its own
        // suffixed item, so a test never reaches the person's real one.
        let store = claude_store(&env).unwrap();
        assert_eq!(store.storage, dir.display().to_string());
        assert_eq!(store.service, crate::account::claude_keychain_service(&dir));
        assert_ne!(store.service, CLAUDE_SERVICE);
        assert_eq!(store.account, "import-test");
        assert!(!offer(&env, Provider::Claude), "no login yet");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".credentials.json"), r#"{"claudeAiOauth":{}}"#).unwrap();
        assert!(offer(&env, Provider::Claude));
        assert_eq!(claude_storage(&env), None);
        share(&env, Provider::Claude).unwrap();
        assert_eq!(claude_storage(&env), Some(dir.display().to_string()));
        assert!(!offer(&env, Provider::Claude));
        stop(&env, Provider::Claude);
        assert_eq!(claude_storage(&env), None);
        assert!(dir.join(".credentials.json").is_file());
    }
}
