//! The Powermove Cloud account (S083–S086): sign in with Google through the
//! browser (PKCE, the `powermove://auth` return link) or with an emailed
//! code, choose a publisher handle, Remember Installs, sign out and delete the
//! account. Protocol state lives in `pm-services` (`agent_auth`); this is the
//! host: the registry over the system HTTP stack (bearer only to the registry
//! origin, never across a foreign redirect), the session in the macOS
//! Keychain or the Linux desktop's keyring, sheets for the steps, and Settings › Account rows through
//! the built-in facts. Every request runs on one service worker, so an
//! exchange, its save and the refresh never interleave.
use crate::cloud_human::{self, HumanGate};
use gpui::{App, AsyncApp, Global};
use pm_agents::inference::{Billing, BillingAnswer};
use pm_compat_runner::{
    live::{Heard, Line, Waits},
    store_install,
};
use pm_services::{
    ServiceError, ServiceErrorCode,
    surfaces::{
        agent_auth::{
            Account, BrowserAuth, CloudHost, CloudReply, CloudTask, CloudWork, Exchange, Secret,
            SessionPayload, valid_handle,
        },
        copy::{self, AuthError},
    },
    worker::ServiceWorker,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Where the session token lives. Implementations never log what they hold.
pub trait Vault: Send {
    /// Before a sign-in begins: why it couldn't be kept.
    fn ready(&self) -> Result<(), String> {
        Ok(())
    }
    fn read(&self) -> Result<Option<Vec<u8>>, String>;
    fn write(&mut self, bytes: &[u8]) -> Result<(), String>;
    fn delete(&mut self) -> Result<(), String>;
}
/// Generic-password items by service and account (the macOS Keychain, the
/// Linux desktop's keyring; a memory map in tests).
pub trait Items: Send {
    fn ready(&self) -> Result<(), String> {
        Ok(())
    }
    fn read(&self, service: &str, account: &str) -> Result<Option<Vec<u8>>, String>;
    fn write(&mut self, service: &str, account: &str, bytes: &[u8]) -> Result<(), String>;
    fn delete(&mut self, service: &str, account: &str) -> Result<(), String>;
}
/// A generic password named after this app's bundle id, so a beta, a
/// release and each development bundle keep their own session. A release
/// build's session also reads the items the first launch migrated from the
/// shipped app (every location it registered in the profile, one per
/// migrated version); delete removes all of them, so a signed-out Mac stays
/// signed out.
pub struct Keychain {
    service: String,
    account: String,
    /// The profile whose registered migrated sessions are read and deleted.
    migrated: Option<PathBuf>,
    items: Box<dyn Items>,
}
impl Keychain {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn for_app(profile: &Path) -> Self {
        // The Sandbox and other ad-hoc signed builds (`profile-session`): every
        // rebuild is a new app to a Keychain item's access list, so macOS asks
        // for the login password on launch. They keep the session in the
        // profile instead; shipped Developer ID builds keep the Keychain.
        if cfg!(all(target_os = "macos", feature = "profile-session")) {
            let id =
                crate::platform::bundle_id().unwrap_or_else(|| "com.powermove.native.dev".into());
            return Self::with_items(
                format!("{id} Powermove Cloud"),
                "session".into(),
                None,
                Box::new(ProfileItems::new(profile)),
            );
        }
        let mut keychain = Self::named("Powermove Cloud", "session");
        // Settings › Extensions › Sign-Ins from the Original App. Release builds
        // only: a development build never reads or touches a real account.
        // Never in Powermove Preview or Staging: those items belong to the main app.
        if !cfg!(debug_assertions) && !pm_environment::STAGING && !pm_first_launch::preview::identity().preview {
            keychain.migrated = Some(profile.to_owned());
        }
        keychain
    }
    /// `<bundle id> <name>` / `account`.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn named(name: &str, account: &str) -> Self {
        let id = crate::platform::bundle_id().unwrap_or_else(|| "com.powermove.native.dev".into());
        Self::with_items(
            format!("{id} {name}"),
            account.into(),
            None,
            Box::new(keychain::System),
        )
    }
    pub fn with_items(
        service: String,
        account: String,
        migrated: Option<PathBuf>,
        items: Box<dyn Items>,
    ) -> Self {
        Self {
            service,
            account,
            migrated,
            items,
        }
    }
}
impl Keychain {
    /// Where the first launch put the shipped app's Cloud session, newest
    /// registration first.
    fn migrated(&self) -> Result<Vec<(String, String)>, String> {
        let Some(profile) = &self.migrated else {
            return Ok(Vec::new());
        };
        let locators = pm_kernel::profile::registered_secrets(profile, "cloud/session")
            .map_err(|e| e.to_string())?;
        Ok(locators
            .into_iter()
            .rev()
            .map(|l| (l.service, l.account))
            .collect())
    }
}
impl Vault for Keychain {
    fn ready(&self) -> Result<(), String> {
        self.items.ready()
    }
    fn read(&self) -> Result<Option<Vec<u8>>, String> {
        if let Some(bytes) = self.items.read(&self.service, &self.account)? {
            return Ok(Some(bytes));
        }
        for (service, account) in self.migrated()? {
            if let Some(bytes) = self.items.read(&service, &account)? {
                return Ok(Some(bytes));
            }
        }
        Ok(None)
    }
    fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.items.write(&self.service, &self.account, bytes)
    }
    /// Every item `read` could return; each is tried, the first failure reported.
    fn delete(&mut self) -> Result<(), String> {
        let mut outcome = self.items.delete(&self.service, &self.account);
        match self.migrated() {
            Ok(locations) => {
                for (service, account) in locations {
                    let deleted = self.items.delete(&service, &account);
                    outcome = outcome.and(deleted);
                }
            }
            Err(error) => outcome = outcome.and(Err(error)),
        }
        outcome
    }
}

/// Generic-password items as files in the profile (`cloud/secrets/`): one
/// owner-only (0600) file per service and account in an owner-only folder,
/// written whole and renamed into place. For builds whose signature changes
/// on every build (`profile-session`), where the Keychain would prompt.
pub struct ProfileItems {
    dir: PathBuf,
}
impl ProfileItems {
    pub fn new(profile: &Path) -> Self {
        Self {
            dir: profile.join("cloud/secrets"),
        }
    }
    fn file(&self, service: &str, account: &str) -> PathBuf {
        let key = blake3::hash(format!("{service}\n{account}").as_bytes());
        self.dir.join(key.to_hex().as_str())
    }
}
impl Items for ProfileItems {
    fn read(&self, service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
        match std::fs::read(self.file(service, account)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("Couldn’t read the saved session ({})", e.kind())),
        }
    }
    fn write(&mut self, service: &str, account: &str, bytes: &[u8]) -> Result<(), String> {
        use std::io::Write as _;
        use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
        let failed = |e: std::io::Error| format!("Couldn’t save the session ({})", e.kind());
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
            .map_err(failed)?;
        std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))
            .map_err(failed)?;
        let file = self.file(service, account);
        let temp = file.with_extension(format!("{}.tmp", std::process::id()));
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temp)
            .and_then(|mut f| {
                f.write_all(bytes)?;
                f.sync_all()
            })
            .and_then(|()| std::fs::rename(&temp, &file));
        if let Err(e) = written {
            let _ = std::fs::remove_file(&temp);
            return Err(failed(e));
        }
        Ok(())
    }
    fn delete(&mut self, service: &str, account: &str) -> Result<(), String> {
        match std::fs::remove_file(self.file(service, account)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("Couldn’t remove the saved session ({})", e.kind()))
            }
            _ => Ok(()),
        }
    }
}

/// Every Keychain or keyring call goes through here first. A development build
/// launched against the local fakes answers from their fake store, and a
/// missing or invalid fake-store setting closes the Keychain instead of
/// falling through to the real one (`pm_agents::edge::keychain_mode`).
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn fake() -> Option<Box<dyn pm_agents::edge::Secrets>> {
    use pm_agents::edge::{KeychainMode, RefusedKeychain, keychain_mode};
    let vars = std::env::vars().filter(|(k, _)| k.starts_with("PM_")).collect();
    match keychain_mode(&vars) {
        KeychainMode::Real => None,
        KeychainMode::Fake(store) => Some(Box::new(store)),
        KeychainMode::Refused(why) => Some(Box::new(RefusedKeychain(why))),
    }
}
#[cfg(target_os = "macos")]
pub(crate) mod keychain {
    use super::fake;
    use std::{ffi::c_void, ptr};
    type Item = *mut c_void;
    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecKeychainFindGenericPassword(
            keychain: Item,
            service_len: u32,
            service: *const u8,
            account_len: u32,
            account: *const u8,
            len: *mut u32,
            data: *mut *mut c_void,
            item: *mut Item,
        ) -> i32;
        fn SecKeychainItemFreeContent(attrs: *mut c_void, data: *mut c_void) -> i32;
        fn SecKeychainAddGenericPassword(
            keychain: Item,
            service_len: u32,
            service: *const u8,
            account_len: u32,
            account: *const u8,
            len: u32,
            data: *const c_void,
            item: *mut Item,
        ) -> i32;
        fn SecKeychainItemDelete(item: Item) -> i32;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(item: *const c_void);
    }
    const NOT_FOUND: i32 = -25300;
    /// The password, and the item when `keep` asks for it (released by the caller).
    fn find(service: &str, account: &str, keep: bool) -> Result<Option<(Vec<u8>, Item)>, String> {
        let (mut len, mut data, mut item) = (0u32, ptr::null_mut(), ptr::null_mut());
        // SAFETY: explicit lengths; the data is owned by Security until freed.
        let status = unsafe {
            SecKeychainFindGenericPassword(
                ptr::null_mut(),
                service.len() as u32,
                service.as_ptr(),
                account.len() as u32,
                account.as_ptr(),
                &mut len,
                &mut data,
                if keep { &mut item } else { ptr::null_mut() },
            )
        };
        if status == NOT_FOUND {
            return Ok(None);
        }
        if status != 0 {
            return Err(format!("Keychain read failed ({status})"));
        }
        let bytes = if len == 0 || data.is_null() {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len as usize) }.to_vec()
        };
        unsafe { SecKeychainItemFreeContent(ptr::null_mut(), data) };
        Ok(Some((bytes, item)))
    }
    pub fn read(service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
        use pm_agents::edge::Secrets as _;
        if let Some(fake) = fake() {
            return fake.read(service, account);
        }
        Ok(find(service, account, false)?.map(|(bytes, _)| bytes))
    }
    pub fn delete(service: &str, account: &str) -> Result<(), String> {
        use pm_agents::edge::Secrets as _;
        if let Some(fake) = fake() {
            return fake.delete(service, account);
        }
        if let Some((_, item)) = find(service, account, true)? {
            let status = unsafe { SecKeychainItemDelete(item) };
            unsafe { CFRelease(item) };
            if status != 0 {
                return Err(format!("Keychain delete failed ({status})"));
            }
        }
        Ok(())
    }
    pub fn write(service: &str, account: &str, bytes: &[u8]) -> Result<(), String> {
        use pm_agents::edge::Secrets as _;
        if let Some(fake) = fake() {
            return fake.write(service, account, bytes);
        }
        delete(service, account)?;
        let status = unsafe {
            SecKeychainAddGenericPassword(
                ptr::null_mut(),
                service.len() as u32,
                service.as_ptr(),
                account.len() as u32,
                account.as_ptr(),
                bytes.len() as u32,
                bytes.as_ptr().cast(),
                ptr::null_mut(),
            )
        };
        if status != 0 {
            return Err(format!("Keychain write failed ({status})"));
        }
        Ok(())
    }
    pub struct System;
    impl super::Items for System {
        fn read(&self, service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
            read(service, account)
        }
        fn write(&mut self, service: &str, account: &str, bytes: &[u8]) -> Result<(), String> {
            write(service, account, bytes)
        }
        fn delete(&mut self, service: &str, account: &str) -> Result<(), String> {
            delete(service, account)
        }
    }
}
/// The desktop's keyring. Its errors are the sentence the person reads.
#[cfg(target_os = "linux")]
pub(crate) mod keychain {
    use super::fake;
    use pm_agents::edge::Secrets as _;
    use pm_cloud_client::keyring::{self, Ask};
    pub fn read(service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
        match fake() {
            Some(fake) => fake.read(service, account),
            None => keyring::read(service, account, Ask::IfThere).map_err(|why| why.to_string()),
        }
    }
    pub fn write(service: &str, account: &str, bytes: &[u8]) -> Result<(), String> {
        match fake() {
            Some(fake) => fake.write(service, account, bytes),
            None => keyring::write(service, account, bytes).map_err(|why| why.to_string()),
        }
    }
    pub fn delete(service: &str, account: &str) -> Result<(), String> {
        match fake() {
            Some(fake) => fake.delete(service, account),
            None => keyring::delete(service, account).map_err(|why| why.to_string()),
        }
    }
    pub struct System;
    impl super::Items for System {
        fn ready(&self) -> Result<(), String> {
            match fake() {
                Some(_) => Ok(()),
                None => keyring::ready().map_err(said),
            }
        }
        fn read(&self, service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
            read(service, account).map_err(said)
        }
        fn write(&mut self, service: &str, account: &str, bytes: &[u8]) -> Result<(), String> {
            write(service, account, bytes).map_err(said)
        }
        fn delete(&mut self, service: &str, account: &str) -> Result<(), String> {
            delete(service, account).map_err(said)
        }
    }
    /// The account's own errors are codes: this one is a sentence.
    fn said(why: impl std::fmt::Display) -> String {
        format!("{}{why}", super::KEYRING)
    }
}
/// No store for secrets on this system yet: nothing is found, and nothing is
/// written in the open instead.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) mod keychain {
    const NONE: &str = "Powermove can’t keep secrets on this system yet";
    pub fn read(_: &str, _: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
    pub fn write(_: &str, _: &str, _: &[u8]) -> Result<(), String> {
        Err(NONE.into())
    }
    pub fn delete(_: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
}
/// What a failure begins with that is the keyring's own sentence.
const KEYRING: &str = "keyring:";
/// `{origin, token, expiresAt}`, as the shipped app sealed it.
fn stored_token(vault: &dyn Vault, origin: &str) -> Option<Secret> {
    let bytes = vault.read().ok()??;
    session_token(&bytes, origin)
}
fn session_token(bytes: &[u8], origin: &str) -> Option<Secret> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let same = value["origin"].as_str().map(|o| o.trim_end_matches('/'))
        == Some(origin.trim_end_matches('/'));
    let live = value["expiresAt"]
        .as_str()
        .and_then(unix_seconds)
        .is_some_and(|expires| expires > now_ms() / 1000);
    (same && live)
        .then(|| value["token"].as_str().map(|t| Secret::new(t.to_owned())))
        .flatten()
}
/// Seconds since 1970 of `YYYY-MM-DDTHH:MM:SS…` (UTC).
fn unix_seconds(iso: &str) -> Option<u64> {
    let (date, time) = iso.split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<u32>().ok());
    let day = pm_services::surfaces::store::civil_days((d.next()?? as i32, d.next()??, d.next()??));
    let mut t = time.get(..8)?.split(':').map(|p| p.parse::<u64>().ok());
    let seconds = t.next()?? * 3600 + t.next()?? * 60 + t.next()??;
    u64::try_from(day).ok().map(|d| d * 86_400 + seconds)
}
use pm_kernel::locks::now_ms;

/// Whether the cloud is asked for anything: only where a sign-in can be kept.
const CLOUD_HERE: bool = cfg!(any(target_os = "macos", target_os = "linux"));
/// How long a registry request may take.
const REQUEST_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);
/// Telling the registry about a sign-out the Mac has already done.
const REVOKE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

/// The registry for the account: the Store's origin.
pub struct Http {
    origin: &'static str,
    vault: Box<dyn Vault>,
    aero: SessionSnapshot,
    profile: PathBuf,
    /// The browser check a protected route may ask for (`cloud_human`).
    human: std::sync::Arc<HumanGate>,
    /// Opens the check's page (the system browser; a lane build logs it).
    opener: std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// How often the check's result is asked for, and for how long.
    poll: std::time::Duration,
    patience: std::time::Duration,
    /// Told when Powermove refuses the stored session (`session_ended`).
    ended: Option<async_channel::Sender<()>>,
}
impl Http {
    pub fn new(origin: &'static str, vault: Box<dyn Vault>, profile: PathBuf) -> Self {
        Self {
            origin,
            vault,
            aero: Default::default(),
            profile,
            human: Default::default(),
            opener: std::sync::Arc::new(crate::platform::open_url),
            poll: std::time::Duration::from_millis(1500),
            patience: std::time::Duration::from_secs(180),
            ended: None,
        }
    }
    fn publish_session(mut self, snapshot: SessionSnapshot) -> Self {
        self.aero = snapshot;
        self.signed_in();
        self
    }
    /// Where the app hears that the session ended.
    pub(crate) fn with_ended(mut self, ended: async_channel::Sender<()>) -> Self {
        self.ended = Some(ended);
        self
    }
    /// Powermove refused the stored session (401): forgotten, as Sign Out
    /// does, and the app is told, so every surface shows signed out. Never a
    /// dead account left on screen.
    pub(crate) fn session_ended(&mut self) {
        if !self.signed_in() {
            return;
        }
        let _ = self.forget();
        if let Some(ended) = &self.ended {
            let _ = ended.try_send(());
        }
    }
    /// The gate the sign-in sheet watches and cancels.
    pub(crate) fn with_gate(mut self, gate: std::sync::Arc<HumanGate>) -> Self {
        self.human = gate;
        self
    }
    /// Tests: the browser stand-in and a quick poll.
    #[cfg(test)]
    pub(crate) fn with_browser(
        mut self,
        opener: impl Fn(&str) -> bool + Send + Sync + 'static,
        poll: std::time::Duration,
        patience: std::time::Duration,
    ) -> Self {
        self.opener = std::sync::Arc::new(opener);
        self.poll = poll;
        self.patience = patience;
        self
    }
    /// One request; a failure names only the registry's error code
    /// (`api:handle_taken`) or the transport, never a body or a token.
    pub(crate) fn call(
        &mut self,
        method: &str,
        path: &str,
        body: Option<Value>,
        auth: bool,
    ) -> pm_services::Result<Value> {
        let kind = body.as_ref().map(|_| "application/json".to_owned());
        let bytes = body.map(|b| b.to_string().into_bytes()).unwrap_or_default();
        self.send(method, path, bytes, kind, auth)
    }
    fn send(
        &mut self,
        method: &str,
        path: &str,
        body: Vec<u8>,
        kind: Option<String>,
        auth: bool,
    ) -> pm_services::Result<Value> {
        let bearer = if auth {
            let sealed = self
                .vault
                .read()
                .map_err(|_| ServiceError::message(ServiceErrorCode::Unavailable, "keychain"))?;
            self.aero.replace(sealed);
            Some(self.aero.token(self.origin).ok_or_else(|| {
                ServiceError::message(ServiceErrorCode::PermissionDenied, "api:unauthorized")
            })?)
        } else {
            None
        };
        let sent = self.send_as(method, path, body, kind, bearer, REQUEST_DEADLINE);
        // The stored session refused (Sign Out's own revoke never comes
        // through here: it sends the token it already forgot).
        if auth
            && let Err(error) = &sent
            && error.code == ServiceErrorCode::PermissionDenied
            && error.to_string() == "api:unauthorized"
        {
            self.session_ended();
        }
        sent
    }
    /// One request with `bearer` (or none), given up after `deadline`.
    fn send_as(
        &mut self,
        method: &str,
        path: &str,
        body: Vec<u8>,
        kind: Option<String>,
        bearer: Option<Secret>,
        deadline: std::time::Duration,
    ) -> pm_services::Result<Value> {
        #[cfg(debug_assertions)]
        if review_cloud() {
            return review::answer(method, path, &body);
        }
        let response = self.fetch(method, path, &body, &kind, bearer.as_ref(), None, deadline)?;
        // A protected route asks for a human: the browser check once, then
        // the request once more with its clearance (never a loop).
        let response = match cloud_human::challenge(response.status, &response.body) {
            Some(challenge) => {
                let store = cloud_human::Clearances::new(&self.profile);
                let clearance = match store.get(self.origin, &challenge.scope, now_ms()) {
                    Some(clearance) => clearance,
                    None => {
                        let clearance = self.verify_human(&challenge.ticket)?;
                        store.put(self.origin, &challenge.scope, &clearance, now_ms());
                        clearance
                    }
                };
                let retried = self.fetch(
                    method,
                    path,
                    &body,
                    &kind,
                    bearer.as_ref(),
                    Some(&clearance),
                    deadline,
                )?;
                if retried.status == 403 {
                    store.forget(self.origin, &challenge.scope);
                }
                retried
            }
            None => response,
        };
        let value: Value = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
        if (200..300).contains(&response.status) {
            return Ok(value);
        }
        let code = value["error"]
            .as_str()
            .or_else(|| value["error"]["code"].as_str())
            .filter(|c| c.len() <= 40 && c.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
            .unwrap_or("unknown");
        let kind = match response.status {
            401 | 403 => ServiceErrorCode::PermissionDenied,
            404 | 410 => ServiceErrorCode::NotFound,
            408 | 502..=504 => ServiceErrorCode::Offline,
            400 | 409 | 422 => ServiceErrorCode::InvalidInput,
            _ => ServiceErrorCode::Unavailable,
        };
        if code == "sole_owner"
            && let Some(alone) = SoleOwner::read(&value["workspaces"])
        {
            return Err(ServiceError::new(kind, alone));
        }
        Err(ServiceError::message(kind, format!("api:{code}")))
    }
    /// One request to the registry's own origin (the only place a bearer or
    /// a human clearance is ever sent).
    #[allow(clippy::too_many_arguments)]
    fn fetch(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        kind: &Option<String>,
        bearer: Option<&Secret>,
        human: Option<&str>,
        deadline: std::time::Duration,
    ) -> pm_services::Result<pm_runtime_v8::FetchResponse> {
        if !CLOUD_HERE {
            let closed = "A Powermove account can’t be used on this system yet.";
            return Err(ServiceError::message(ServiceErrorCode::Unavailable, closed));
        }
        let mut headers = vec![(
            "X-Powermove-Client".to_owned(),
            format!("desktop/{}", env!("CARGO_PKG_VERSION")),
        )];
        if let Some(kind) = kind {
            headers.push(("Content-Type".into(), kind.clone()));
        }
        if let Some(token) = bearer {
            headers.push(("Authorization".into(), format!("Bearer {}", token.expose())));
        }
        if let Some(clearance) = human {
            headers.push(("X-Powermove-Human".into(), clearance.to_owned()));
        }
        pm_compat_runner::net::send(
            pm_runtime_v8::FetchRequest {
                url: format!("{}{}", self.origin.trim_end_matches('/'), path),
                method: method.into(),
                headers,
                body: body.to_vec(),
                max_response_bytes: 1024 * 1024,
                deadline: std::time::Instant::now() + deadline,
            },
            pm_compat_runner::net::Reach::Origin(self.origin),
        )
        .map_err(|_| ServiceError::message(ServiceErrorCode::Offline, "network"))
    }
    /// The browser check: its page opens with the ticket only, and its result
    /// is asked for until it passes, fails, the sheet cancels it or three
    /// minutes go by.
    fn verify_human(&mut self, ticket: &str) -> pm_services::Result<String> {
        let unverified =
            || ServiceError::message(ServiceErrorCode::PermissionDenied, "api:human_unverified");
        let page = url::Url::parse_with_params(
            &format!("{}/v1/human", self.origin.trim_end_matches('/')),
            [("ticket", ticket)],
        )
        .map_err(|_| unverified())?;
        let gate = self.human.clone();
        gate.start();
        struct End<'a>(&'a HumanGate);
        impl Drop for End<'_> {
            fn drop(&mut self) {
                self.0.end();
            }
        }
        let _end = End(&gate);
        if !(self.opener)(page.as_str()) {
            return Err(unverified());
        }
        let ask = json!({ "ticket": ticket }).to_string().into_bytes();
        let kind = Some("application/json".to_owned());
        let until = std::time::Instant::now() + self.patience;
        while std::time::Instant::now() < until {
            // Wait, a slice at a time, so Cancel stops it at once.
            let next = std::time::Instant::now() + self.poll;
            while std::time::Instant::now() < next {
                if gate.cancelled() {
                    return Err(ServiceError::message(
                        ServiceErrorCode::PermissionDenied,
                        "api:human_cancelled",
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(50).min(self.poll));
            }
            let Ok(result) = self.fetch(
                "POST",
                "/v1/human/result",
                &ask,
                &kind,
                None,
                None,
                std::time::Duration::from_secs(10),
            ) else {
                continue;
            };
            match result.status {
                204 => continue,
                200..=299 => {
                    let value: Value = serde_json::from_slice(&result.body).unwrap_or_default();
                    return value["clearance"]
                        .as_str()
                        .filter(|c| !c.is_empty() && c.len() <= 2048)
                        .map(str::to_owned)
                        .ok_or_else(unverified);
                }
                _ => break,
            }
        }
        Err(unverified())
    }
    /// `POST` of git loose objects as `multipart/form-data`, one part per
    /// object named by its id (the registry's upload route).
    pub(crate) fn multipart(
        &mut self,
        path: &str,
        parts: &[(String, Vec<u8>)],
    ) -> pm_services::Result<Value> {
        let boundary = format!("powermove-{:016x}", now_ms());
        let mut body = Vec::new();
        for (sha, bytes) in parts {
            body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{sha}\"; filename=\"{sha}\"\r\nContent-Type: application/x-git-loose-object\r\n\r\n").as_bytes());
            body.extend_from_slice(bytes);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        self.send(
            "POST",
            path,
            body,
            Some(format!("multipart/form-data; boundary={boundary}")),
            true,
        )
    }
    /// Whether a sign-in could be kept here, before one begins.
    fn can_keep(&self) -> pm_services::Result<()> {
        self.vault.ready().map_err(|e| ServiceError::message(ServiceErrorCode::Unavailable, e))
    }
    fn cache_path(&self) -> PathBuf {
        self.profile.join("cloud/account.json")
    }
    /// Forgets the session on this Mac; a Keychain item that stays is an
    /// error (`keychain`), never a quiet sign-in on the next launch.
    fn forget(&mut self) -> pm_services::Result<()> {
        self.aero.replace(None);
        let _ = std::fs::remove_file(self.cache_path());
        self.vault
            .delete()
            .map_err(|_| ServiceError::message(ServiceErrorCode::Unavailable, "keychain"))
    }
    pub fn signed_in(&self) -> bool {
        if let Ok(sealed) = self.vault.read() {
            self.aero.replace(sealed);
        }
        self.aero.token(self.origin).is_some()
    }
    /// `DELETE /v1/me`, then the session is forgotten. `with` are the
    /// workspaces others are in which go too, once the person said so
    /// ([`SoleOwner`]).
    pub fn delete_account(&mut self, with: &[String]) -> pm_services::Result<()> {
        let body = (!with.is_empty()).then(|| json!({ "workspaces": with }));
        self.call("DELETE", "/v1/me", body, true)?;
        self.forget()
    }
    /// Which build staging's server is.
    #[cfg(feature = "staging")]
    pub(crate) fn server_version(&mut self) -> pm_services::Result<Value> {
        self.call("GET", "/v1/version", None, false)
    }
    /// `GET /v2/billing`: the plan, this period's credits and what can be
    /// bought. A backend without the route says Missing.
    fn billing(&mut self) -> pm_services::Result<BillingAnswer> {
        match self.call("GET", pm_agents::inference::BILLING, None, true) {
            Ok(value) => pm_agents::inference::parse_billing(200, value.to_string().as_bytes())
                .map_err(|e| ServiceError::message(ServiceErrorCode::InvalidData, e)),
            Err(error) if error.code == ServiceErrorCode::NotFound => Ok(BillingAnswer::Missing),
            Err(error) if error.code == ServiceErrorCode::PermissionDenied => {
                Ok(BillingAnswer::SignedOut)
            }
            Err(error) => Err(error),
        }
    }
    /// `POST /v2/billing/checkout` or `/portal`: the Stripe page to open,
    /// when it is one of Stripe's (or, in a development build, the local
    /// stack's own page).
    fn billing_page(&mut self, page: &str, plan: Option<&str>) -> pm_services::Result<String> {
        let body = plan.map(|plan| json!({ "plan": plan }));
        let path = format!("{}/{page}", pm_agents::inference::BILLING);
        let value = self.call("POST", &path, body.or(Some(json!({}))), true)?;
        value["url"]
            .as_str()
            .and_then(billing_url)
            .ok_or_else(|| ServiceError::message(ServiceErrorCode::InvalidData, "billing_url"))
    }
    /// `POST /v1/support/ticket`: a one-time ticket (two minutes, single use) that signs this account in to the
    /// support page.
    fn support_ticket(&mut self) -> pm_services::Result<String> {
        let value = self.call("POST", "/v1/support/ticket", Some(json!({})), true)?;
        value["ticket"]
            .as_str()
            .filter(|t| {
                t.len() == 43
                    && t.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
            .map(str::to_owned)
            .ok_or_else(|| ServiceError::message(ServiceErrorCode::InvalidData, "support_ticket"))
    }
    /// Remember Installs: what the Store installed or removed on this Mac.
    /// Reports an install (`release`) or uninstall of listing `repo`, held to
    /// this app's API as the Store holds it; the listing's install count as
    /// the Store answers with it.
    pub fn record_install(
        &mut self,
        repo: &str,
        release: Option<&str>,
    ) -> pm_services::Result<Option<u64>> {
        let api = pm_services::store::EXTENSION_API;
        let reply = match release {
            Some(release) => self.call(
                "POST",
                &format!("/v1/installs?api={api}"),
                Some(json!({"repoId":repo,"releaseId":release})),
                true,
            ),
            None => self.call("DELETE", &format!("/v1/installs/{repo}?api={api}"), None, true),
        }?;
        Ok(reply["installCount"].as_u64())
    }
}
impl CloudHost for Http {
    fn origin(&self) -> &str {
        self.origin
    }
    fn exchange(&mut self, exchange: Exchange) -> pm_services::Result<SessionPayload> {
        let body = json!({"state":exchange.state.expose(),"token":exchange.token.expose(),
            "verifier":exchange.verifier.expose()});
        self.call("POST", "/v1/auth/desktop/exchange", Some(body), false)
            .map(SessionPayload::new)
    }
    fn verify_email(&mut self, email: &str, code: &Secret) -> pm_services::Result<SessionPayload> {
        let body = json!({"email":email,"otp":code.expose()});
        self.call("POST", "/v1/auth/email/verify", Some(body), false)
            .map(SessionPayload::new)
    }
    fn send_email(&mut self, email: &str) -> pm_services::Result<()> {
        self.can_keep()?;
        self.call(
            "POST",
            "/v1/auth/email/send",
            Some(json!({ "email": email })),
            false,
        )
        .map(drop)
    }
    fn save_session(&mut self, session: SessionPayload, _: &str) -> pm_services::Result<()> {
        let session = session.expose();
        let (Some(token), Some(expires)) =
            (session["token"].as_str(), session["expiresAt"].as_str())
        else {
            return Err(ServiceError::message(
                ServiceErrorCode::InvalidData,
                "session",
            ));
        };
        let sealed =
            json!({"origin":self.origin.trim_end_matches('/'),"token":token,"expiresAt":expires});
        let bytes = sealed.to_string().into_bytes();
        self.vault
            .write(&bytes)
            .map_err(|e| ServiceError::message(ServiceErrorCode::Unavailable, e))?;
        self.aero.replace(Some(bytes));
        Ok(())
    }
    fn refresh_account(&mut self) -> pm_services::Result<Option<Account>> {
        if !self.signed_in() {
            return Ok(None);
        }
        let me = match self.call("GET", "/v1/me", None, true) {
            Ok(me) => me,
            // The registry ended the session.
            Err(error) if error.to_string() == "api:unauthorized" => {
                self.forget()?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        // Telemetry joins this install to the account's others by its
        // opaque id (never the e-mail).
        if let Some(id) = me["user"]["id"].as_str() {
            pm_telemetry::identify(id);
        }
        let account = Account {
            id: me["user"]["id"].as_str().unwrap_or_default().to_owned(),
            email: me["user"]["email"].as_str().unwrap_or_default().to_owned(),
            name: me["user"]["name"].as_str().unwrap_or_default().to_owned(),
            handle: me["publisher"]["handle"].as_str().map(str::to_owned),
            avatar: me["user"].get("avatar").cloned(),
            profile_picture: me["publisher"]["avatarUrl"].as_str().and_then(|path| {
                let origin = url::Url::parse(self.origin).ok()?;
                Some(pm_services::store::picture_url(&origin, path)?.into())
            }),
            remember_installs: me["settings"]["rememberInstalls"].as_bool().unwrap_or(true),
        };
        let cache = self.cache_path();
        if let Some(parent) = cache.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(
            cache,
            json!({"origin":self.origin,"account":account}).to_string(),
        );
        Ok(Some(account))
    }
    fn claim_handle(&mut self, handle: &str) -> pm_services::Result<()> {
        self.call(
            "POST",
            "/v1/me/handle",
            Some(json!({ "handle": handle })),
            true,
        )
        .map(drop)
    }
    fn remember_installs(&mut self, remember: bool) -> pm_services::Result<()> {
        self.call(
            "PATCH",
            "/v1/me/settings",
            Some(json!({ "rememberInstalls": remember })),
            true,
        )
        .map(drop)
    }
    /// This Mac forgets the session first, so Sign Out never waits on the
    /// network; then the registry is told, best effort, with the token it
    /// held (an env session's too: it is gone for the life of the process).
    fn sign_out(&mut self) -> pm_services::Result<()> {
        let token = stored_token(self.vault.as_ref(), self.origin);
        let forgotten = self.forget();
        if let Some(token) = token {
            let _ = self.send_as(
                "POST",
                "/v1/auth/sign-out",
                Vec::new(),
                None,
                Some(token),
                REVOKE_DEADLINE,
            );
        }
        forgotten
    }
}
/// The account cached for offline display, when it belongs to `origin`.
fn cached(profile: &Path, origin: &str) -> Option<Account> {
    let value: Value =
        serde_json::from_slice(&std::fs::read(profile.join("cloud/account.json")).ok()?).ok()?;
    (value["origin"] == origin)
        .then(|| serde_json::from_value(value["account"].clone()).ok())
        .flatten()
}

/// A sign-in with Google, waiting for its `powermove://auth` return link:
/// told the account's email, or the error.
type Google = Box<dyn FnOnce(Result<String, String>, &mut App)>;
struct Cloud {
    profile: PathBuf,
    origin: &'static str,
    account: Option<Account>,
    signed_in: bool,
    revision: u64,
    worker: ServiceWorker<Http>,
    aero: AeroAccount,
    browser: BrowserAuth,
    google: Option<Google>,
    busy: bool,
    billing: Billed,
    /// The browser check the worker may be waiting on.
    human: std::sync::Arc<HumanGate>,
    /// Powermove refused the session this launch: the quiet "Your session
    /// ended" until the person signs in again.
    ended: bool,
    /// The stored session has been looked at this launch.
    checked: bool,
}
impl Global for Cloud {}
/// The plan and credits of the account's first workspace.
#[derive(Default)]
struct Billed {
    state: Option<Result<Option<Billing>, ()>>,
    /// The Checkout that is open in the browser: a repeat click opens it
    /// again, never a second one.
    page: Option<String>,
    read_at: Option<std::time::Instant>,
    reading: bool,
}

/// Starts the account service for this profile and refreshes a stored session.
pub fn init(profile: PathBuf, cx: &mut App) {
    let origin = store_install::origin();
    let worker_profile = profile.clone();
    #[cfg(target_os = "linux")]
    ask_under_no_window(cx);
    init_with(
        profile,
        origin,
        move || {
            // A local development stack's session, given at launch
            // (`PM_CLOUD_SESSION`), lives in memory, never the Keychain. The
            // worker reads it once: after Sign Out it is gone for good.
            if let Some(vault) = local_vault(origin) {
                return Http::new(origin, Box::new(vault), worker_profile);
            }
            // A development review's account lives in memory, never the Keychain.
            #[cfg(debug_assertions)]
            if review_cloud() {
                return Http::new(
                    origin,
                    Box::new(review::Memory::seeded(origin)),
                    worker_profile,
                );
            }
            Http::new(origin, session_vault(&worker_profile), worker_profile)
        },
        cx,
    );
}
/// A locked keyring is asked for once the app's window is up, or the window
/// would cover the desktop's question: `main` has it wait, as some of the app
/// reads its keys before this.
#[cfg(target_os = "linux")]
fn ask_under_no_window(cx: &mut App) {
    use pm_cloud_client::keyring;
    use std::time::Duration;
    cx.spawn(async move |cx| {
        for _ in 0..50 {
            cx.background_executor().timer(Duration::from_millis(200)).await;
            if cx.update(|cx| cx.active_window().is_some()) {
                // Active a moment before it is drawn.
                cx.background_executor().timer(Duration::from_millis(500)).await;
                break;
            }
        }
        keyring::started();
    })
    .detach();
}
/// Where the account's session is kept: nowhere but in memory on a system
/// without a store for it, so nobody is signed in there.
fn session_vault(profile: &Path) -> Box<dyn Vault> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return Box::new(Keychain::for_app(profile));
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = profile;
        Box::new(Memory(None))
    }
}
/// The account's client for publishing to the Store: a local development
/// stack's session (`PM_CLOUD_SESSION`) in memory, as the account service
/// has it, otherwise the Keychain's.
pub(crate) fn account_http(profile: &Path) -> Http {
    let origin = store_install::origin();
    let vault: Box<dyn Vault> = match local_vault(origin) {
        Some(vault) => Box::new(vault),
        // A test never reads the login Keychain: signed out.
        None if cfg!(test) => Box::new(Memory(None)),
        None => session_vault(profile),
    };
    Http::new(origin, vault, profile.to_owned())
}
/// `init` on the host `host` makes (on the worker) for `origin`.
pub(crate) fn init_with(
    profile: PathBuf,
    origin: &'static str,
    host: impl FnOnce() -> Http + Send + 'static,
    cx: &mut App,
) {
    if cx.has_global::<Cloud>() {
        return;
    }
    let human = std::sync::Arc::new(HumanGate::default());
    let gate = human.clone();
    let (ended_tx, ended_rx) = async_channel::unbounded::<()>();
    let Ok(aero) = AeroAccount::start(origin, move || host().with_gate(gate).with_ended(ended_tx))
    else {
        return;
    };
    cx.set_global(Cloud {
        account: cached(&profile, origin),
        profile,
        origin,
        signed_in: false,
        revision: 1,
        worker: aero.worker.clone(),
        aero: aero.clone(),
        browser: BrowserAuth::default(),
        google: None,
        busy: false,
        billing: Billed::default(),
        human,
        ended: false,
        checked: false,
    });
    crate::transcription::set_account(std::sync::Arc::new(aero));
    #[cfg(target_os = "macos")]
    follow_activation(cx);
    // Any account call that finds the session refused (the account, billing,
    // Aero, the Store) lands here: one place says signed out, everywhere.
    cx.spawn(async move |cx| {
        while ended_rx.recv().await.is_ok() {
            cx.update(session_ended);
        }
    })
    .detach();
    // Whether a session is stored, and who it is, off the main thread.
    read_account(cx);
    // A stored session whose account couldn't be read (offline, the
    // registry down) on a Mac with none cached: read again until it is, so
    // no surface says Sign In while the session is there.
    cx.spawn(async move |cx| {
        let mut wait_for = ACCOUNT_RETRY;
        loop {
            cx.background_executor().timer(wait_for).await;
            match cx.update(|cx| account_unknown(cx)) {
                Some(true) => {
                    cx.update(read_account);
                    wait_for = (wait_for * 2).min(ACCOUNT_RETRY * 8);
                }
                Some(false) => wait_for = ACCOUNT_RETRY,
                None => return,
            }
        }
    })
    .detach();
}
/// How soon an account that couldn't be read is read again (doubling, to
/// eight times this).
const ACCOUNT_RETRY: std::time::Duration = std::time::Duration::from_secs(15);
/// Signed in with an account not yet read: `None` before the first check.
fn account_unknown(cx: &App) -> Option<bool> {
    let cloud = cx.try_global::<Cloud>()?;
    Some(cloud.checked && cloud.signed_in && cloud.account.is_none() && !cloud.busy)
}
/// Reads whether a session is stored, and who it is, on the worker.
fn read_account(cx: &mut App) {
    let Ok(pending) = cx.global::<Cloud>().worker.submit(|host| {
        let account = if host.signed_in() {
            host.refresh_account()
        } else {
            Ok(None)
        };
        // Read after the refresh: a session the registry refused is gone.
        Ok((host.signed_in(), account))
    }) else {
        return;
    };
    cx.spawn(async move |cx| {
        let Some((signed, account)) = wait(pending, cx).await else {
            return;
        };
        cx.update(|cx| {
            let cloud = cx.global_mut::<Cloud>();
            cloud.signed_in = signed;
            cloud.checked = true;
            // Offline: the cached account stays for display.
            if let Ok(account) = account {
                cloud.account = account.or(cloud.account.take().filter(|_| signed));
            }
            if !signed {
                cloud.account = None;
            }
            changed(cx);
            if signed {
                refresh_billing(cx);
            }
        });
    })
    .detach();
}
/// Powermove refused the stored session (already forgotten on the worker):
/// signed out on every surface, with the quiet notice in Settings ›
/// Account.
fn session_ended(cx: &mut App) {
    let cloud = cx.global_mut::<Cloud>();
    if !cloud.signed_in && cloud.account.is_none() && cloud.ended {
        return;
    }
    cloud.signed_in = false;
    cloud.account = None;
    cloud.billing = Billed::default();
    cloud.ended = true;
    changed(cx);
}
/// A session held in memory only (a local stack's, a review's).
#[derive(Default)]
pub(crate) struct Memory(pub(crate) Option<Vec<u8>>);
impl Vault for Memory {
    fn read(&self) -> Result<Option<Vec<u8>>, String> {
        Ok(self.0.clone())
    }
    fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.0 = Some(bytes.to_vec());
        Ok(())
    }
    fn delete(&mut self) -> Result<(), String> {
        self.0 = None;
        Ok(())
    }
}
/// The vault of a build on a local development stack that is given a session
/// (`PM_CLOUD_SESSION`; empty: signed out until its own sign-in): in memory,
/// never the Keychain.
fn local_vault(origin: &str) -> Option<Memory> {
    let given = std::env::var("PM_CLOUD_SESSION").ok()?;
    let local = store_install::LOCAL_CLOUD && pm_agents::inference::local_origin(origin);
    local.then(|| Memory(local_session_from(origin, Some(given))))
}
/// The session `PM_CLOUD_SESSION` gives a build on a local development
/// stack (debug, or the Sandbox's `dev-cloud-origin`), sealed for `origin`:
/// signed in as that stack's account from the start. Never on the real
/// cloud, never in a shipped release.
pub(crate) fn local_session_from(origin: &str, token: Option<String>) -> Option<Vec<u8>> {
    if !store_install::LOCAL_CLOUD || !pm_agents::inference::local_origin(origin) {
        return None;
    }
    let token =
        token.filter(|t| !t.is_empty() && t.len() <= 4096 && !t.chars().any(char::is_control))?;
    Some(
        json!({"origin":origin,"token":token,"expiresAt":"2099-01-01T00:00:00.000Z"})
            .to_string()
            .into_bytes(),
    )
}
async fn wait<T: Send + 'static>(
    pending: pm_services::worker::Pending<T>,
    cx: &mut AsyncApp,
) -> Option<T> {
    cx.background_executor()
        .spawn(async move { pending.wait().ok() })
        .await
}
#[derive(Clone, Default)]
struct SessionSnapshot(std::sync::Arc<std::sync::Mutex<Option<Vec<u8>>>>);
impl SessionSnapshot {
    fn replace(&self, sealed: Option<Vec<u8>>) {
        *self.0.lock().unwrap() = sealed;
    }
    fn token(&self, origin: &str) -> Option<Secret> {
        session_token(self.0.lock().unwrap().as_deref()?, origin)
    }
    fn session(&self, origin: &str) -> Option<pm_agents::inference::Session> {
        let token = self.token(origin)?;
        #[cfg(debug_assertions)]
        let origin = if review_cloud() { "review" } else { origin };
        Some(pm_agents::inference::Session {
            origin: origin.into(),
            token: token.expose().to_owned(),
        })
    }
}
#[derive(Clone)]
pub struct AeroAccount {
    origin: &'static str,
    worker: ServiceWorker<Http>,
    snapshot: SessionSnapshot,
    payers: crate::collab::payer::Payers,
}
impl AeroAccount {
    fn start(
        origin: &'static str,
        host: impl FnOnce() -> Http + Send + 'static,
    ) -> pm_services::Result<Self> {
        let snapshot = SessionSnapshot::default();
        let published = snapshot.clone();
        let worker = ServiceWorker::start(move || Ok(host().publish_session(published)))?;
        Ok(Self {
            origin,
            worker,
            snapshot,
            payers: Default::default(),
        })
    }
}
impl std::fmt::Debug for AeroAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AeroAccount")
    }
}
impl pm_agents::inference::PowermoveAccount for AeroAccount {
    fn ended(&self) {
        if let Some(session) = self.session() {
            self.ended_for(&session);
        }
    }
    fn ended_for(&self, rejected: &pm_agents::inference::Session) {
        let rejected = rejected.clone();
        let _ = self.worker.submit(move |host| {
            if host.aero.session(host.origin).as_ref() == Some(&rejected) {
                host.session_ended();
            }
            Ok(())
        });
    }
    fn session(&self) -> Option<pm_agents::inference::Session> {
        self.snapshot.session(self.origin)
    }
    fn payer(&self, project: Option<&str>) -> Result<pm_agents::inference::Payer, String> {
        self.payers.of(project)
    }
}

#[cfg(test)]
#[test]
fn aero_session_is_independent_of_a_busy_service_and_rejects_only_the_matching_sign_in() {
    use pm_agents::inference::PowermoveAccount;
    use std::{sync::mpsc, time::Duration};
    const ORIGIN: &str = "http://127.0.0.1:8787";
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_owned();
    let sealed = |token: &str| local_session_from(ORIGIN, Some(token.into())).unwrap();
    let first = sealed("first");
    let account = AeroAccount::start(ORIGIN, move || {
        Http::new(ORIGIN, Box::new(Memory(Some(first))), path)
    })
    .unwrap();
    let (ready, entered) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let next = sealed("next");
    let _busy = account
        .worker
        .submit(move |host| {
            ready.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(10)).unwrap();
            host.vault.write(&next).unwrap();
            assert!(host.signed_in());
            Ok(())
        })
        .unwrap();
    entered.recv_timeout(Duration::from_secs(2)).unwrap();
    let start = std::time::Instant::now();
    let old = account.session().unwrap();
    assert!(start.elapsed() < Duration::from_secs(1));
    account.ended_for(&old);
    release.send(()).unwrap();
    let (sent, done) = mpsc::channel();
    let _settled = account
        .worker
        .submit(move |host| {
            sent.send(host.aero.session(ORIGIN)).unwrap();
            host.forget()?;
            sent.send(host.aero.session(ORIGIN)).unwrap();
            Ok(())
        })
        .unwrap();
    assert!(
        done.recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_some_and(|s| s.token == "next")
    );
    assert!(done.recv_timeout(Duration::from_secs(2)).unwrap().is_none());
}
/// A headless eval host (`--listen`) on a local development stack: the
/// account `PM_CLOUD_SESSION` names (memory only, never the Keychain) for
/// Powermove Cloud transcription, with its plan read once. Nothing without
/// a local session.
pub fn headless_account(profile: PathBuf) {
    let origin = store_install::origin();
    let Some(vault @ Memory(Some(_))) = local_vault(origin) else {
        return;
    };
    let Ok(aero) = AeroAccount::start(origin, move || Http::new(origin, Box::new(vault), profile))
    else {
        return;
    };
    let worker = aero.worker.clone();
    crate::transcription::set_account(std::sync::Arc::new(aero));
    let Ok(pending) = worker.submit(|host| host.billing()) else {
        return;
    };
    let answer = pending
        .wait_timeout(std::time::Duration::from_secs(10))
        .ok()
        .flatten();
    let aerolite = match &answer {
        Some(BillingAnswer::Billing(b)) => pays(b),
        _ => None,
    };
    pm_builtins::speech::set_plan(pm_builtins::speech::Plan { signed_in: true, aerolite });
    // The worker lives for the process.
    std::mem::forget(worker);
}
/// The account Aero runs on, once the account service has started.
pub fn aero_account(
    cx: &App,
) -> Option<std::sync::Arc<dyn pm_agents::inference::PowermoveAccount>> {
    let cloud = cx.try_global::<Cloud>()?;
    Some(std::sync::Arc::new(cloud.aero.clone()))
}
/// Who pays for what is done in each project.
pub fn payers(cx: &App) -> Option<crate::collab::payer::Payers> {
    Some(cx.try_global::<Cloud>()?.aero.payers.clone())
}
/// The line on which the cloud says that something changed, over the same
/// session.
pub(crate) fn line(waits: Waits, heard: impl Fn(Heard) + Send + 'static, cx: &App) -> Option<Line> {
    let cloud = cx.try_global::<Cloud>().filter(|_| CLOUD_HERE)?;
    let account = std::sync::Arc::new(cloud.aero.clone());
    Line::keep(cloud.origin, account, env!("CARGO_PKG_VERSION"), waits, heard).ok()
}
/// Shared projects' calls over the same session, for a worker to make.
/// `None` until the account service has started, and without a cloud here.
pub fn shared_projects(cx: &App) -> Option<pm_cloud_client::Cloud> {
    // What a person syncs moves only from a Mac that keeps it in step.
    let mac = crate::library_sync::this_mac(cx);
    let cloud = cx.try_global::<Cloud>().filter(|_| CLOUD_HERE)?;
    let transport = pm_compat_runner::cloud_transport::AccountTransport::new(
        cloud.origin,
        std::sync::Arc::new(cloud.aero.clone()),
        env!("CARGO_PKG_VERSION"),
    );
    let calls = pm_cloud_client::Cloud::new(std::sync::Arc::new(transport));
    Some(match mac {
        Some(mac) => calls.from_mac(mac),
        None => calls,
    })
}
/// The profile the account is signed in on.
pub(crate) fn profile(cx: &App) -> Option<PathBuf> {
    Some(cx.try_global::<Cloud>()?.profile.clone())
}
/// The account shared projects belong to; `None` signed out, or while it
/// isn't known yet.
pub fn shared_account(cx: &App) -> Option<pm_cloud_client::shared::Account> {
    let cloud = cx.try_global::<Cloud>()?;
    let account = cloud.account.as_ref().filter(|a| cloud.signed_in && !a.id.is_empty())?;
    Some(pm_cloud_client::shared::Account {
        id: account.id.clone(),
        name: account.called(),
    })
}
/// The picture of who is signed in.
pub fn avatar(cx: &App) -> pm_shell::avatar::Avatar {
    let cloud = cx.try_global::<Cloud>();
    let account = cloud.and_then(|cloud| cloud.account.as_ref().filter(|_| cloud.signed_in));
    let said = account.and_then(|account| account.avatar.clone());
    said.and_then(|said| serde_json::from_value(said).ok()).unwrap_or_default()
}
/// The person chose another picture.
pub fn has_avatar(now: pm_shell::avatar::Avatar, cx: &mut App) {
    if let Some(account) = &mut cx.global_mut::<Cloud>().account {
        account.avatar = serde_json::to_value(now).ok();
    }
    changed(cx);
}
/// The person is called something else now.
pub fn has_name(now: String, cx: &mut App) {
    if let Some(account) = &mut cx.global_mut::<Cloud>().account {
        account.name = now;
    }
    changed(cx);
}
/// Settings › Account reads this through the built-in facts.
pub fn fact(cx: &App) -> Value {
    let Some(cloud) = cx.try_global::<Cloud>() else {
        return Value::Null;
    };
    let account = cloud.account.as_ref().filter(|_| cloud.signed_in);
    json!({"revision":cloud.revision,"signedIn":account.is_some(),
        "avatar":account.map(|_| json!(avatar(cx)).to_string()),"identity":account.map(|a| if a.name.trim().is_empty() { a.identity() } else { a.called() }),"email":account.map(|a| a.email.clone()),
        "rememberInstalls":account.map(|a| a.remember_installs),"busy":cloud.busy,
        "sessionEnded":account.is_none() && cloud.ended,
        "billing":account.map(|_| billing_fact(&cloud.billing))})
}
fn billing_fact(billed: &Billed) -> Value {
    let billing = match &billed.state {
        None => return json!({"state":"loading"}),
        Some(Err(())) => return json!({"state":"error"}),
        Some(Ok(None)) => return json!({"state":"missing"}),
        Some(Ok(Some(billing))) => billing,
    };
    json!({"state":"ready","subscribed":billing.subscribed(),
        "plan":billing.plan.as_ref().map(|p| json!({"id":p.id,"name":p.name,"priceCents":p.price_cents})),
        "plans":billing.plans.iter().map(|p| json!({"id":p.id,"name":p.name,"priceCents":p.price_cents,"credits":p.credits})).collect::<Vec<_>>(),
        "waiting":billed.page.is_some()})
}
/// Whether the person's own plan pays; `None` for one that needs seeing to,
/// where the cloud says what is wrong.
fn pays(billing: &pm_agents::inference::Billing) -> Option<bool> {
    match billing.subscribed() {
        true => (billing.status == Some(pm_agents::inference::Status::Active)).then_some(true),
        false => Some(false),
    }
}
/// Transcription's view of the account: signed in, and on an active paid
/// plan (Powermove Cloud spends its credits; unset, Cloud is the default).
fn share_plan(cx: &App) {
    let Some(cloud) = cx.try_global::<Cloud>() else {
        return;
    };
    let signed_in = cloud.signed_in && cloud.account.is_some();
    let aerolite = match &cloud.billing.state {
        Some(Ok(Some(billing))) if signed_in => pays(billing),
        _ => None,
    };
    pm_builtins::speech::set_plan(pm_builtins::speech::Plan { signed_in, aerolite });
    // The plan is known once the session is looked at and, signed in, its
    // billing read (offline counts): only then may an unset Cloud | Local
    // choice move the profile's speech model.
    if cloud.checked && (!signed_in || cloud.billing.state.is_some()) {
        pm_builtins::speech::migrate(true);
    }
}
/// Every editor republishes its built-ins, so Settings shows the change.
fn changed(cx: &mut App) {
    cx.global_mut::<Cloud>().revision += 1;
    share_plan(cx);
    // Deferred: a command arrives inside its editor's update, and every
    // editor (that one too) republishes Settings.
    cx.defer(|cx| {
        for editor in crate::entry::editors(cx) {
            editor.update(cx, |c, cx| c.update_builtins(cx));
        }
    });
}

/// The email code's two steps for the first run's account step, on the same
/// worker, host and session store as the sign-in sheet: `send_code` asks the
/// registry to email a code; `verify_code` checks it, saves the session and
/// reads the account. `done` gets the registry's error code on a failure
/// (`api:unauthorized` wrong, `api:gone` expired, `network`).
pub fn send_code(
    email: String,
    cx: &mut App,
    done: impl FnOnce(Result<(), String>, &mut App) + 'static,
) {
    run_code(CloudWork::SendEmail { email }, cx, move |result, cx| {
        done(result.map(drop), cx)
    });
}
pub fn verify_code(
    email: String,
    code: String,
    cx: &mut App,
    done: impl FnOnce(Result<String, String>, &mut App) + 'static,
) {
    let work = CloudWork::VerifyEmail {
        email: email.clone(),
        code: Secret::new(code),
    };
    run_code(work, cx, move |result, cx| {
        done(
            result.map(|reply| match reply {
                CloudReply::Account(Some(account)) if !account.email.is_empty() => account.email,
                _ => email,
            }),
            cx,
        )
    });
}
fn run_code(
    work: CloudWork,
    cx: &mut App,
    done: impl FnOnce(Result<CloudReply, String>, &mut App) + 'static,
) {
    let Some(cloud) = cx.try_global::<Cloud>() else {
        return done(Err("unavailable".into()), cx);
    };
    let ticket = pm_services::surfaces::Flight::default().start();
    let Some(task) = CloudTask::new(ticket, cloud.origin, work) else {
        return done(Err("unavailable".into()), cx);
    };
    let Ok(pending) = cloud.worker.submit(move |host| Ok(task.run(host))) else {
        return done(Err("unavailable".into()), cx);
    };
    cx.spawn(async move |cx| {
        let result = wait(pending, cx)
            .await
            .map(|done| done.result.map_err(|e| e.to_string()))
            .unwrap_or_else(|| Err("unavailable".into()));
        cx.update(|cx| {
            if let Ok(CloudReply::Account(account)) = &result {
                apply_account(account.clone(), cx);
            }
            done(result, cx);
        });
    })
    .detach();
}
/// The sign-in sheet's sentence for a failed send (`verifying: false`) or
/// check of a code, for the first run's account step.
/// The account worker is waiting for the browser check.
pub(crate) fn verifying_human(cx: &App) -> bool {
    cx.try_global::<Cloud>()
        .is_some_and(|c| c.human.verifying())
}
/// The sign-in sheet's Cancel while the browser check is open.
pub(crate) fn cancel_human(cx: &App) {
    if let Some(cloud) = cx.try_global::<Cloud>() {
        cloud.human.cancel();
    }
}
pub(crate) fn code_error(code: &str, verifying: bool) -> String {
    if let Some(why) = code.strip_prefix(KEYRING) {
        return why.to_owned();
    }
    if matches!(code, "api:human_unverified" | "api:human_cancelled") {
        return "Verification wasn’t completed. Try again.".into();
    }
    let error = match (verifying, code) {
        (_, "api:rate_limited") => AuthError::RateLimited,
        (_, "api:client_too_old") => AuthError::OldClient,
        (_, "network") => AuthError::Offline,
        (false, "api:email_blocked") => AuthError::EmailBlocked,
        // Only staging turns an address away.
        (false, "api:forbidden") => AuthError::NotOnStaging,
        (false, _) => AuthError::EmailRejected,
        (true, "api:unauthorized" | "api:bad_request") => AuthError::WrongCode,
        (true, "api:gone") => AuthError::ExpiredCode,
        (true, _) => AuthError::CheckCode,
    };
    copy::auth_error(error, "", "")
}
/// Development builds: the account step against a review backend
/// (`PM_NATIVE_REVIEW_CLOUD=1`): no network, no Keychain; signed in from the
/// start with `PM_NATIVE_REVIEW_SIGNED_IN=<email>`.
#[cfg(debug_assertions)]
fn review_cloud() -> bool {
    std::env::var_os("PM_NATIVE_REVIEW_CLOUD").is_some()
}
/// The review backend: code 123456 signs in, 000000 is wrong, 111111 has
/// expired; an address at `offline.example` can't be reached, one at
/// `blocked.example` can't be emailed; the handle
/// `taken` is someone else's. The session stays in memory.
#[cfg(debug_assertions)]
mod review {
    use super::*;
    use std::sync::Mutex;
    static EMAIL: Mutex<String> = Mutex::new(String::new());
    /// The review account's billing: free, aerolite, aero, cancelling,
    /// past_due, out, or extra (out of plan credits, on extra usage)
    /// (`PM_NATIVE_REVIEW_BILLING`, or a review link).
    static BILLING: std::sync::LazyLock<Mutex<String>> = std::sync::LazyLock::new(|| {
        Mutex::new(std::env::var("PM_NATIVE_REVIEW_BILLING").unwrap_or_else(|_| "free".into()))
    });
    /// Extra usage the review account bought (Add Extra Usage… adds a pack).
    static EXTRA: std::sync::LazyLock<Mutex<u64>> = std::sync::LazyLock::new(|| {
        Mutex::new(if *BILLING.lock().unwrap() == "extra" {
            1250
        } else {
            0
        })
    });
    pub fn set_billing(state: &str) {
        *BILLING.lock().unwrap() = state.to_owned();
        *EXTRA.lock().unwrap() = if state == "extra" { 1250 } else { 0 };
    }
    /// `GET /v2/billing` for a review state, shaped as the contract says.
    fn billing(state: &str) -> Value {
        // As the backend: Aerolite is the one plan offered (Aero isn't yet).
        let mut plans = json!([{"id":"aerolite","name":"Aerolite","priceCents":999,"credits":1000}]);
        // The review's workspaces are of the day Aero is, or there'd be none.
        if std::env::var_os("PM_NATIVE_REVIEW_CLOUD").is_some()
            && let Some(plans) = plans.as_array_mut()
        {
            plans.push(json!({"id":"aero","name":"Aero","priceCents":1999,"credits":2000}));
        }
        let extra = *EXTRA.lock().unwrap();
        if state == "free" {
            return json!({"plan":null,"status":null,"cancelAtPeriodEnd":false,
                "credits":{"included":0,"used":0,"remaining":0},"period":null,"daily":[],"plans":plans,
                "extra":{"remaining":extra,"usable":false,"paused":false},
                "extraUsagePack":{"credits":1000,"priceCents":500,"maxQuantity":20}});
        }
        let aero = state == "aero";
        let (id, name, price, included) = if aero {
            ("aero", "Aero", 1999, 2000)
        } else {
            ("aerolite", "Aerolite", 999, 1000)
        };
        let mut spent: Vec<u64> = [40, 12, 0, 66, 18, 0, 0, 24, 9, 5, 0, 14, 0, 0]
            .iter()
            .map(|c| if aero { c * 3 } else { *c })
            .collect();
        if state == "out" || state == "extra" {
            let before: u64 = spent[..spent.len() - 1].iter().sum();
            *spent.last_mut().unwrap() = included - before;
        }
        let used: u64 = spent.iter().sum();
        let daily: Vec<Value> = spent
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let date = if i < 6 {
                    format!("2026-11-{}", 25 + i)
                } else {
                    format!("2026-12-{:02}", i - 5)
                };
                json!({"date": date, "credits": c})
            })
            .collect();
        json!({"plan":{"id":id,"name":name,"priceCents":price,"interval":"month"},
            "status":if state == "past_due" { "past_due" } else { "active" },
            "cancelAtPeriodEnd":state == "cancelling",
            "credits":{"included":included,"used":used,"remaining":included - used},
            "period":{"start":"2026-11-25T00:00:00Z","end":"2026-12-25T00:00:00Z"},
            "daily":daily,"plans":plans,
            "extra":{"remaining":extra,"usable":state != "past_due","paused":false},
            "extraUsagePack":{"credits":1000,"priceCents":500,"maxQuantity":20}})
    }
    static HANDLE: Mutex<String> = Mutex::new(String::new());
    pub(super) use super::Memory;
    impl Memory {
        /// Signed in from the start as `PM_NATIVE_REVIEW_SIGNED_IN` (an
        /// email), when the review launch names one; else signed out.
        pub fn seeded(origin: &str) -> Self {
            let Ok(email) = std::env::var("PM_NATIVE_REVIEW_SIGNED_IN") else {
                return Self::default();
            };
            *EMAIL.lock().unwrap() = email;
            Self(Some(
                json!({"origin":origin,"token":"review-session","expiresAt":"2099-01-01T00:00:00.000Z"})
                    .to_string()
                    .into_bytes(),
            ))
        }
    }
    pub fn answer(method: &str, path: &str, body: &[u8]) -> pm_services::Result<Value> {
        let body: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let fail = |kind, code: &str| Err(ServiceError::message(kind, code.to_owned()));
        // A beat, as a network would take.
        std::thread::sleep(std::time::Duration::from_millis(700));
        match (method, path) {
            ("POST", "/v1/auth/email/send") => {
                let email = body["email"].as_str().unwrap_or_default();
                if email.ends_with("@offline.example") {
                    return fail(ServiceErrorCode::Offline, "network");
                }
                if email.ends_with("@blocked.example") {
                    return fail(ServiceErrorCode::InvalidInput, "api:email_blocked");
                }
                *EMAIL.lock().unwrap() = email.to_owned();
                Ok(json!({ "ok": true }))
            }
            ("POST", "/v1/auth/email/verify") => match body["otp"].as_str() {
                Some("123456") => {
                    Ok(json!({"token":"review-session","expiresAt":"2099-01-01T00:00:00.000Z"}))
                }
                Some("111111") => fail(ServiceErrorCode::NotFound, "api:gone"),
                _ => fail(ServiceErrorCode::PermissionDenied, "api:unauthorized"),
            },
            ("GET", "/v2/billing") => {
                let state = BILLING.lock().unwrap().clone();
                Ok(billing(&state))
            }
            // Checkout "paid" at once (as its webhook would land before the
            // browser comes back); the Portal changes nothing.
            ("POST", "/v2/billing/checkout") => {
                let plan = body["plan"].as_str().unwrap_or_default().to_owned();
                if !matches!(plan.as_str(), "aerolite" | "aero") {
                    return fail(ServiceErrorCode::InvalidInput, "api:bad_plan");
                }
                if *BILLING.lock().unwrap() != "free" {
                    return fail(ServiceErrorCode::InvalidInput, "api:has_plan");
                }
                *BILLING.lock().unwrap() = plan.clone();
                Ok(json!({"url": format!("https://checkout.stripe.com/c/pay/cs_review_{plan}")}))
            }
            // Extra usage "paid" at once: one pack.
            ("POST", "/v2/billing/extra-usage/checkout") => {
                if matches!(BILLING.lock().unwrap().as_str(), "free" | "past_due") {
                    return fail(ServiceErrorCode::InvalidInput, "api:plan_required");
                }
                *EXTRA.lock().unwrap() += 1000;
                Ok(json!({"url": "https://checkout.stripe.com/c/pay/cs_review_extra"}))
            }
            ("POST", "/v2/billing/portal") => {
                Ok(json!({"url": "https://billing.stripe.com/p/session/review"}))
            }
            ("GET", "/v1/me") => {
                let handle = HANDLE.lock().unwrap().clone();
                Ok(json!({"user":{"id":crate::collab::fake::ME,"email":EMAIL.lock().unwrap().clone(),
                    "avatar":crate::collab::fake::avatar(crate::collab::fake::ME)},
                    "publisher":{"handle":(!handle.is_empty()).then_some(handle)}}))
            }
            // A new account's handle; "taken" is someone else's.
            ("POST", "/v1/me/handle") => match body["handle"].as_str() {
                Some("taken") => fail(ServiceErrorCode::InvalidInput, "api:handle_taken"),
                Some(handle) => {
                    *HANDLE.lock().unwrap() = handle.to_owned();
                    Ok(json!({ "ok": true }))
                }
                None => fail(ServiceErrorCode::InvalidInput, "api:handle_invalid"),
            },
            _ => Ok(json!({ "ok": true })),
        }
    }
}
/// Development review link `powermove://review/billing/<state>`: the review
/// account's billing changes (as its webhooks would) and is read again.
#[cfg(debug_assertions)]
pub fn review_billing(state: &str, cx: &mut App) {
    if review_cloud() {
        review::set_billing(state);
        refresh_billing(cx);
    }
}
/// Who is signed in, if anyone: the account's email (its handle if it has
/// no email), as the first run's account step names it.
pub fn identity(cx: &App) -> Option<String> {
    let cloud = cx.try_global::<Cloud>()?;
    let account = cloud.account.as_ref().filter(|_| cloud.signed_in)?;
    Some(if account.email.is_empty() {
        account.identity()
    } else {
        account.email.clone()
    })
}
/// The signed-in account's id, once the registry said it.
pub fn account_id(cx: &App) -> Option<String> {
    let cloud = cx.try_global::<Cloud>()?;
    let account = cloud.account.as_ref().filter(|_| cloud.signed_in)?;
    Some(account.id.clone()).filter(|id| !id.is_empty())
}
pub(crate) fn store_identity(cx: &App) -> Option<String> {
    let cloud = cx.try_global::<Cloud>()?;
    let account = cloud.account.as_ref().filter(|_| cloud.signed_in)?;
    Some(match &account.handle {
        Some(handle) if !handle.is_empty() => format!("@{handle}"),
        _ => account.identity(),
    })
}

/// The signed-in person's public handle and the picture on their profile,
/// once they have a handle.
pub(crate) fn publisher(cx: &App) -> Option<(String, Option<String>)> {
    let cloud = cx.try_global::<Cloud>()?;
    let account = cloud.account.as_ref().filter(|_| cloud.signed_in)?;
    let handle = account.handle.clone().filter(|handle| !handle.is_empty())?;
    Some((handle, account.profile_picture.clone()))
}
/// Their picture was changed from the Store.
pub(crate) fn set_profile_picture(picture: Option<String>, cx: &mut App) {
    if cx.has_global::<Cloud>()
        && let Some(account) = &mut cx.global_mut::<Cloud>().account
    {
        account.profile_picture = picture;
    }
}

/// Calls `f` with who is signed in whenever the account changes.
pub fn on_change(cx: &mut App, f: impl Fn(Option<String>, &mut App) + 'static) {
    cx.observe_global::<Cloud>(move |cx| f(identity(cx), cx))
        .detach();
}
pub(crate) fn sign_in_available(cx: &App) -> bool {
    cx.has_global::<Cloud>()
}

/// Settings › Account › Sign In…, Home's and the Store's: the sign-in sheet
/// on `window` (`sign_in`, the first run's sign-in in a sheet).
pub fn open_sign_in(window: pm_shell::OsWindow, cx: &mut App) {
    if cx.has_global::<Cloud>() {
        crate::sign_in::open(window, cx);
    }
}
/// Who is signed in has no publisher handle yet (a new account).
pub(crate) fn needs_handle(cx: &App) -> bool {
    cx.try_global::<Cloud>()
        .and_then(|c| c.account.as_ref().filter(|_| c.signed_in))
        .is_some_and(|a| a.handle.as_deref().is_none_or(str::is_empty))
}
/// The sign-in sheet's handle step: claim `handle` for the account.
/// `done` gets the registry's error code on a failure.
pub(crate) fn claim_handle(
    handle: String,
    cx: &mut App,
    done: impl FnOnce(Result<(), String>, &mut App) + 'static,
) {
    run_code(CloudWork::ClaimHandle { handle }, cx, move |result, cx| {
        done(result.map(drop), cx)
    });
}
/// The handle step's sentence for a failure.
pub(crate) fn handle_error(code: &str, handle: &str) -> String {
    let error = match code {
        "api:rate_limited" => AuthError::RateLimited,
        "api:client_too_old" => AuthError::OldClient,
        "api:handle_taken" => AuthError::HandleTaken,
        "api:handle_reserved" => AuthError::HandleReserved,
        "api:handle_invalid" => AuthError::InvalidHandle,
        _ => AuthError::SaveHandle,
    };
    copy::auth_error(error, "Google", handle)
}
pub(crate) fn invalid_handle(handle: &str) -> Option<String> {
    (!valid_handle(handle)).then(|| copy::auth_error(AuthError::InvalidHandle, "", handle))
}
/// Continue with Google: the registry's page opens in the browser and the
/// `powermove://auth` return link finishes the sign-in, telling `done` the
/// account's email or why not. `Err` here: the browser could not open.
pub(crate) fn sign_in_with_google(
    cx: &mut App,
    done: impl FnOnce(Result<String, String>, &mut App) + 'static,
) -> Result<(), String> {
    let mut verifier = [0u8; 32];
    let mut state = [0u8; 16];
    if !random(&mut verifier) || !random(&mut state) {
        return Err(copy::auth_error(AuthError::Browser, "Google", ""));
    }
    if !cx.has_global::<Cloud>() {
        return Err(copy::auth_error(AuthError::Browser, "Google", ""));
    }
    let cloud = cx.global_mut::<Cloud>();
    let origin = cloud.origin;
    let Some(url) = cloud.browser.begin(origin, verifier, state, now_ms()) else {
        return Err(copy::auth_error(AuthError::Browser, "Google", ""));
    };
    let file = cloud.profile.join("dev-sign-in-url.txt");
    // A development build reading a fixture Store never opens a browser over
    // the person's work: the review plays the browser from this file.
    let open = move || match store_install::is_dev() {
        true => {
            let _ = std::fs::write(&file, url.as_str());
            true
        }
        false => crate::platform::open_url(url.as_str()),
    };
    if cfg!(target_os = "macos") && !open() {
        cloud.browser.cancel();
        return Err(copy::auth_error(AuthError::Browser, "Google", ""));
    }
    cloud.google = Some(Box::new(done));
    #[cfg(not(target_os = "macos"))]
    open_if_kept(open, cx);
    Ok(())
}
/// Opens the browser once the keyring can take what comes back, which may
/// first ask the person to unlock it.
#[cfg(not(target_os = "macos"))]
fn open_if_kept(open: impl FnOnce() -> bool + 'static, cx: &mut App) {
    let Ok(pending) = cx.global::<Cloud>().worker.submit(|host| Ok(host.can_keep())) else {
        return;
    };
    cx.spawn(async move |cx| {
        let kept = wait(pending, cx).await.unwrap_or(Ok(()));
        cx.update(|cx| {
            // The sheet was closed meanwhile.
            if cx.global::<Cloud>().google.is_none() {
                return;
            }
            let why = match kept {
                Ok(()) if open() => return,
                Ok(()) => copy::auth_error(AuthError::Browser, "Google", ""),
                Err(why) => code_error(&why.to_string(), true),
            };
            let cloud = cx.global_mut::<Cloud>();
            cloud.browser.cancel();
            if let Some(done) = cloud.google.take() {
                done(Err(why), cx);
            }
        });
    })
    .detach();
}
/// The sheet closed or went back while Google was open: a late return link
/// finds nothing waiting.
pub(crate) fn cancel_google(cx: &mut App) {
    if cx.has_global::<Cloud>() {
        let cloud = cx.global_mut::<Cloud>();
        cloud.google = None;
        cloud.browser.cancel();
    }
}
fn random(bytes: &mut [u8]) -> bool {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(bytes))
        .is_ok()
}
/// A `powermove://auth` return link (entrypoints). Only a Google sign-in
/// waiting for it takes it; anything else stays an Error Log line.
pub fn receive_link(state: &str, token: &str, cx: &mut App) -> bool {
    if !cx.has_global::<Cloud>() {
        return false;
    }
    let cloud = cx.global_mut::<Cloud>();
    let waiting = cloud.google.is_some();
    let raw = url::Url::parse_with_params(&format!("{}://auth", pm_environment::URL_SCHEME), [("state", state), ("token", token)])
        .map(String::from)
        .unwrap_or_default();
    let origin = cloud.origin;
    let Some(exchange) = cloud
        .browser
        .receive_for_sheet(&raw, origin, now_ms(), waiting)
    else {
        return false;
    };
    let Some(done) = cloud.google.take() else {
        return false;
    };
    run_code(CloudWork::Exchange(exchange), cx, move |result, cx| {
        done(
            result
                .map(|reply| match reply {
                    CloudReply::Account(Some(account)) => account.email,
                    _ => String::new(),
                })
                .map_err(|why| match why.starts_with(KEYRING) {
                    true => code_error(&why, true),
                    false => copy::auth_error(AuthError::ReturnLink, "Google", ""),
                }),
            cx,
        )
    });
    true
}
/// Runs one Settings › Account action on the worker and applies its reply.
fn submit(work: CloudWork, cx: &mut App) {
    let cloud = cx.global_mut::<Cloud>();
    let ticket = pm_services::surfaces::Flight::default().start();
    let Some(task) = CloudTask::new(ticket, cloud.origin, work) else {
        // An origin this build can't reach for account changes: said, never
        // a button that quietly does nothing.
        crate::alert::note(&explain_settings("api:unknown"), "");
        return;
    };
    cloud.busy = true;
    let Ok(pending) = cloud.worker.submit(move |host| Ok(task.run(host))) else {
        cloud.busy = false;
        return;
    };
    cx.spawn(async move |cx| {
        let Some(done) = wait(pending, cx).await else {
            return;
        };
        cx.update(|cx| complete(done, cx));
    })
    .detach();
}
fn apply_account(account: Option<Account>, cx: &mut App) {
    let cloud = cx.global_mut::<Cloud>();
    cloud.signed_in = account.is_some();
    if account.is_some() {
        cloud.ended = false;
    }
    cloud.account = account;
    changed(cx);
    refresh_billing(cx);
}
fn complete(done: pm_services::surfaces::agent_auth::CloudCompletion, cx: &mut App) {
    cx.global_mut::<Cloud>().busy = false;
    match &done.result {
        Ok(CloudReply::Account(account)) => {
            if account.is_some() && !cx.global::<Cloud>().signed_in {
                crate::library_sync::signed_in(cx);
            }
            apply_account(account.clone(), cx)
        }
        Ok(CloudReply::SignedOut) => {
            cx.global_mut::<Cloud>().ended = false;
            apply_account(None, cx);
        }
        _ => {
            if let Err(error) = &done.result {
                crate::alert::note(&explain_settings(&error.to_string()), "");
            }
            changed(cx);
            refresh_billing(cx);
        }
    }
}
fn explain_settings(code: &str) -> String {
    if code == "network" {
        "Can’t reach Powermove Cloud. Check your connection and try again.".into()
    } else if code == "keychain" {
        if cfg!(target_os = "macos") {
            "Powermove couldn’t remove your sign-in from the Keychain. Try again.".into()
        } else {
            "Powermove couldn’t remove your sign-in from your desktop’s keyring. Unlock it and try again.".into()
        }
    } else {
        "Your account couldn’t be updated. Try again.".into()
    }
}

/// Reads the account's billing on the worker; Settings › Account and Aero
/// follow the answer. Signed out: forgotten.
pub fn refresh_billing(cx: &mut App) {
    if !cx.has_global::<Cloud>() {
        return;
    }
    let cloud = cx.global_mut::<Cloud>();
    if !cloud.signed_in {
        cloud.billing = Billed::default();
        return;
    }
    if cloud.billing.reading {
        return;
    }
    cloud.billing.reading = true;
    let Ok(pending) = cloud.worker.submit(|host| Ok(host.billing())) else {
        cloud.billing.reading = false;
        return;
    };
    cx.spawn(async move |cx| {
        let answer = wait(pending, cx).await;
        cx.update(|cx| {
            let cloud = cx.global_mut::<Cloud>();
            cloud.billing.reading = false;
            cloud.billing.read_at = Some(std::time::Instant::now());
            match answer {
                Some(Ok(BillingAnswer::Billing(billing))) => {
                    // A plan bought: the wait for Checkout is over.
                    if billing.subscribed() {
                        cloud.billing.page = None;
                    }
                    cloud.billing.state = Some(Ok(Some(billing)));
                }
                Some(Ok(BillingAnswer::Missing)) => cloud.billing.state = Some(Ok(None)),
                // The session ended: the account's own refresh signs out.
                Some(Ok(BillingAnswer::SignedOut)) => cloud.billing = Billed::default(),
                _ => {
                    // Offline: what was read stays; nothing read yet is an error.
                    if !matches!(cloud.billing.state, Some(Ok(Some(_)))) {
                        cloud.billing.state = Some(Err(()));
                    }
                }
            }
            changed(cx);
        });
    })
    .detach();
}
/// Aero's Subscribe (the composer, the empty agent panel, Home's sidebar,
/// onboarding): Checkout for the first plan the backend offers. Settings ›
/// Workspaces when none has been read yet, and for somebody in several
/// workspaces, to see which one it is for.
pub fn subscribe_offered(cx: &mut App) {
    if crate::collab::settings::show_first(cx) {
        return;
    }
    let plan = cx
        .try_global::<Cloud>()
        .and_then(|cloud| match &cloud.billing.state {
            Some(Ok(Some(billing))) => billing.plans.first().map(|p| p.id.clone()),
            _ => None,
        });
    match plan {
        Some(plan) => subscribe(plan, cx),
        None => crate::settings_window::show_page("workspaces", cx),
    }
}
/// The help center and Mallo's chat: Median's site on our domain.
pub const SUPPORT_URL: &str = "https://support.trypowermove.com/support";
/// Where the app sends the browser for support. With a one-time ticket it goes through this account's cloud first
/// (`/v1/support/open`, the ticket in the fragment, so it never reaches a server log), which signs the browser in to
/// the help site and goes on there; without one, straight to the help site.
pub(crate) fn support_link(origin: &str, ticket: Option<&str>) -> String {
    match ticket {
        Some(ticket) => format!("{origin}/v1/support/open#ticket={ticket}"),
        None => SUPPORT_URL.to_owned(),
    }
}
/// Help › Contact Support… and Settings › About › Get Help: the help site, signed in to this account when there is
/// one; signed out, or when no ticket can be had, it opens anonymously. The browser opens either way.
pub fn contact_support(cx: &mut App) {
    contact_support_with(cx, |url| {
        crate::platform::open_url(url);
    });
}
pub(crate) fn contact_support_with(cx: &mut App, open: impl FnOnce(&str) + 'static) {
    let pending = cx
        .has_global::<Cloud>()
        .then(|| cx.global_mut::<Cloud>())
        .and_then(|cloud| {
            let origin = cloud.origin;
            cloud
                .signed_in
                .then(|| cloud.worker.submit(|host| Ok(host.support_ticket())).ok())
                .flatten()
                .map(|pending| (origin, pending))
        });
    let Some((origin, pending)) = pending else {
        return open(&support_link("", None));
    };
    cx.spawn(async move |cx| {
        let ticket = match wait(pending, cx).await {
            Some(Ok(ticket)) => Some(ticket),
            _ => None,
        };
        cx.update(|_| open(&support_link(origin, ticket.as_deref())));
    })
    .detach();
}
/// Checkout for `plan`, for the account's first workspace.
pub fn subscribe(plan: String, cx: &mut App) {
    if !cx.has_global::<Cloud>() {
        return;
    }
    let cloud = cx.global_mut::<Cloud>();
    // One click, one Checkout: a request in flight takes no other, and a
    // page already open is opened again rather than made anew.
    if cloud.busy || !cloud.signed_in {
        return;
    }
    if let Some(url) = cloud.billing.page.clone() {
        crate::platform::open_url(&url);
        return crate::collab::settings::checkout(&plan, None, cx);
    }
    cloud.busy = true;
    let wanted = plan.clone();
    let Ok(pending) = cloud.worker.submit(move |host| Ok(host.billing_page("checkout", Some(&wanted)))) else {
        cloud.busy = false;
        return;
    };
    changed(cx);
    cx.spawn(async move |cx| {
        let answer = wait(pending, cx).await;
        cx.update(|cx| {
            let cloud = cx.global_mut::<Cloud>();
            cloud.busy = false;
            let failed = match answer {
                Some(Ok(url)) if crate::platform::open_url(&url) => {
                    cloud.billing.page = Some(url);
                    None
                }
                Some(Ok(_)) => Some("Powermove couldn’t open your browser. Try again."),
                Some(Err(error)) => Some(billing_error(&error.to_string())),
                None => Some(billing_error("network")),
            };
            // Bought in another window, perhaps: it is read.
            if failed.is_some() {
                refresh_billing(cx);
            }
            changed(cx);
            crate::collab::settings::checkout(&plan, failed, cx);
        });
    })
    .detach();
}
fn billing_error(code: &str) -> &'static str {
    match code {
        "network" => "Can’t reach Powermove. Check your connection and try again.",
        "api:has_plan" => "This workspace already has a plan.",
        "api:rate_limited" => "Too many tries. Wait a moment and try again.",
        _ => "Billing couldn’t open. Try again.",
    }
}
/// Cancel, while the page waits for Checkout: the next one is a new one.
pub(crate) fn forget_checkout(cx: &mut App) {
    if cx.has_global::<Cloud>() {
        cx.global_mut::<Cloud>().billing.page = None;
    }
}
/// The Stripe page a billing call may open: Checkout or the Portal on
/// Stripe's own hosts over https, or a local stack's page in a build that
/// may use one. Kept canonical; nothing else is ever opened.
pub(crate) fn billing_url(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    // Stripe's own Checkout links carry a `#…` fragment the page needs, so a
    // fragment is allowed on Stripe's hosts only.
    let plain = url.username().is_empty() && url.password().is_none();
    let stripe = url.scheme() == "https"
        && url.port().is_none()
        && matches!(
            url.host_str(),
            Some("checkout.stripe.com" | "billing.stripe.com" | "invoice.stripe.com")
        );
    let local = pm_agents::inference::LOCAL_ORIGINS
        && url.fragment().is_none()
        && url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
        && url.port().is_some();
    (plain && (stripe || local)).then(|| url.to_string())
}
/// `powermove://billing/return?status=success|cancel|portal|extra`:
/// Checkout paid or cancelled, the Portal closed, or extra usage bought,
/// when the link is exactly that.
pub fn billing_return(raw: &str) -> Option<&'static str> {
    let url = url::Url::parse(raw).ok()?;
    if url.scheme() != pm_environment::URL_SCHEME
        || url.host_str() != Some("billing")
        || url.path() != "/return"
        || !url.username().is_empty()
        || url.port().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let mut pairs = url.query_pairs();
    let (key, value) = pairs.next()?;
    if key != "status" || pairs.next().is_some() {
        return None;
    }
    match value.as_ref() {
        "success" => Some("success"),
        "cancel" => Some("cancel"),
        "portal" => Some("portal"),
        "extra" => Some("extra"),
        _ => None,
    }
}
/// The browser came back from Checkout or the Portal: Settings › Workspaces
/// comes forward at the workspace the page was for, read again.
pub fn billing_returned(status: &str, cx: &mut App) {
    forget_checkout(cx);
    refresh_billing(cx);
    if !crate::collab::settings::paid(status, cx) {
        crate::settings_window::show_page("workspaces", cx);
    }
}
/// The app became active: while Checkout is open, or when
/// the plan was read a while ago, it is read again.
#[cfg(target_os = "macos")]
fn follow_activation(cx: &mut App) {
    use objc2_app_kit::NSApplicationDidBecomeActiveNotification;
    let (tx, rx) = async_channel::unbounded::<()>();
    let block = block2::RcBlock::new(
        move |_: std::ptr::NonNull<objc2_foundation::NSNotification>| {
            let _ = tx.try_send(());
        },
    );
    // SAFETY: a notification name constant; the observer lives for the process.
    let token = unsafe {
        objc2_foundation::NSNotificationCenter::defaultCenter()
            .addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidBecomeActiveNotification),
                None,
                None,
                &block,
            )
    };
    std::mem::forget(token);
    cx.spawn(async move |cx| {
        while rx.recv().await.is_ok() {
            cx.update(came_forward);
        }
    })
    .detach();
}
/// The app became active (off the Mac, one of its editors' windows did).
pub(crate) fn came_forward(cx: &mut App) {
    crate::sharing::look_at_all(cx);
    crate::library_sync::look(cx);
    crate::collab::settings::look_for_plan(cx);
    let Some(cloud) = cx.try_global::<Cloud>() else {
        return;
    };
    let stale = cloud
        .billing
        .read_at
        .is_none_or(|at| at.elapsed() > std::time::Duration::from_secs(300));
    if account_unknown(cx) == Some(true) {
        read_account(cx);
    } else if cloud.billing.page.is_some() || stale {
        refresh_billing(cx);
    }
}

/// Settings › Account › Sign Out, and Home's account menu. Signing out is
/// this Mac forgetting the session: it never depends on the registry's
/// origin or on the network (a development Sandbox on a local stack's
/// `http://` origin signs out like any other build). A Google sign-in
/// waiting for its return link is dropped with it.
pub fn sign_out(cx: &mut App) {
    if !cx.has_global::<Cloud>() {
        return;
    }
    let cloud = cx.global_mut::<Cloud>();
    cloud.google = None;
    cloud.browser.cancel();
    cloud.busy = true;
    let ticket = pm_services::surfaces::Flight::default().start();
    let Ok(pending) = cloud.worker.submit(move |host| {
        Ok(pm_services::surfaces::agent_auth::CloudCompletion {
            ticket,
            result: host.sign_out().map(|()| CloudReply::SignedOut),
        })
    }) else {
        cloud.busy = false;
        return;
    };
    cx.spawn(async move |cx| {
        let Some(done) = wait(pending, cx).await else {
            return;
        };
        cx.update(|cx| complete(done, cx));
    })
    .detach();
}
/// Settings › Account › Remember Installs on This Account.
pub fn set_remember(remember: bool, cx: &mut App) {
    if cx.has_global::<Cloud>() {
        submit(CloudWork::RememberInstalls(remember), cx);
    }
}
/// An account isn't deleted while these workspaces have no other owner and
/// others are in them: their ids and names.
#[derive(Clone, Debug, PartialEq)]
pub struct SoleOwner(pub Vec<(String, String)>);
impl SoleOwner {
    fn read(workspaces: &Value) -> Option<Self> {
        let read = |w: &Value| Some((w["id"].as_str()?.to_owned(), w["name"].as_str()?.to_owned()));
        let all: Vec<_> = workspaces.as_array()?.iter().filter_map(read).collect();
        (!all.is_empty()).then_some(Self(all))
    }
}
impl std::fmt::Display for SoleOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("api:sole_owner")
    }
}
impl std::error::Error for SoleOwner {}

/// Settings › Account › Delete Account…, after its confirmation.
pub fn delete_account(owner: pm_shell::OsWindow, cx: &mut App) {
    crate::collab::links_that_go(cx, move |links, cx| {
        let mut confirm = copy::delete_account();
        let going = crate::collab::goes_with_account(cx).unwrap_or_default();
        let links = crate::collab::links_that_end(links);
        confirm.informative = [going, links, confirm.informative].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
        ask_to_delete(confirm, vec![], owner, cx);
    });
}
fn ask_to_delete(
    confirm: copy::Confirmation,
    with: Vec<String>,
    owner: pm_shell::OsWindow,
    cx: &mut App,
) {
    use crate::alert::{Alert, Button};
    let rx = Alert::new(
        confirm.message,
        confirm.informative,
        vec![
            Button::new("Cancel", false).default().cancel(),
            Button::new(confirm.buttons[1].clone(), true).destructive(),
        ],
    )
    .sheet(&owner);
    cx.spawn(async move |cx| {
        if rx.recv().await != Ok(Some(true)) {
            return;
        }
        cx.update(|cx| {
            let pending = cx.global::<Cloud>().worker.submit(move |host| {
                Ok(host.delete_account(&with).map_err(|e| {
                    let alone = e.diagnostic().downcast_ref::<SoleOwner>().cloned();
                    (e.to_string(), alone)
                }))
            });
            let Ok(pending) = pending else {
                return;
            };
            cx.spawn(async move |cx| {
                let result = wait(pending, cx).await;
                cx.update(|cx| {
                    let cloud = cx.global_mut::<Cloud>();
                    match result {
                        Some(Ok(())) => {
                            cloud.signed_in = false;
                            cloud.account = None;
                        }
                        // Others lose these with it: a yes of its own.
                        Some(Err((_, Some(SoleOwner(alone))))) => {
                            let (ids, names): (Vec<_>, Vec<_>) = alone.into_iter().unzip();
                            let confirm = copy::delete_account_with(&names);
                            return ask_to_delete(confirm, ids, owner, cx);
                        }
                        Some(Err((error, None)))
                            if let Some(words) = copy::delete_account_failed(&error) =>
                        {
                            crate::alert::note(words, "");
                        }
                        _ => crate::alert::note(&explain_settings("api:unknown"), ""),
                    }
                    changed(cx);
                });
            })
            .detach();
        });
    })
    .detach();
}
/// A Store install or uninstall on an account that remembers installs (v1
/// `addInstall`/`deleteInstall`). Worker threads only; quiet on failure.
/// Signed in as the account service is (`account_http`). The listing's
/// install count once the Store has it.
pub fn remember_install(profile: &Path, repo: &str, release: Option<&str>) -> Option<u64> {
    let mut http = account_http(profile);
    if !remembers_installs(profile, store_install::origin()) || !http.signed_in() {
        return None;
    }
    http.record_install(repo, release).ok().flatten()
}
/// Installs are remembered (and counted) unless the person said no: the
/// registry applies their choice too, so an account this Mac hasn't read
/// yet still counts.
fn remembers_installs(profile: &Path, origin: &str) -> bool {
    cached(profile, origin).is_none_or(|a| a.remember_installs)
}

#[cfg(test)]
#[test]
fn an_install_counts_unless_the_person_said_no() {
    let profile = tempfile::tempdir().unwrap();
    let origin = "https://store.example";
    // Not read on this Mac yet: counted (the registry applies the choice).
    assert!(remembers_installs(profile.path(), origin));
    std::fs::create_dir_all(profile.path().join("cloud")).unwrap();
    let write = |remember: bool| {
        let account = Account {
            id: "person".into(),
            email: "person@example.com".into(),
            name: String::new(),
            handle: None,
            avatar: None,
            profile_picture: None,
            remember_installs: remember,
        };
        std::fs::write(
            profile.path().join("cloud/account.json"),
            serde_json::to_vec(&json!({"origin":origin,"account":account})).unwrap(),
        )
        .unwrap();
    };
    write(false);
    assert!(!remembers_installs(profile.path(), origin));
    write(true);
    assert!(remembers_installs(profile.path(), origin));
}

#[cfg(test)]
mod billing_tests {
    use super::{billing_return, billing_url};

    /// Only Stripe's Checkout and Portal over https open; a local stack's
    /// page only in a build that may use one.
    #[test]
    fn only_stripes_pages_open_from_billing() {
        for ok in [
            "https://checkout.stripe.com/c/pay/cs_test_1",
            "https://billing.stripe.com/p/session/test_1",
            // Live Checkout links end in a fragment the page needs.
            "https://checkout.stripe.com/c/pay/cs_live_a1#fidkdWxOYHwnPyd1blpxYHZxWjA0",
        ] {
            assert_eq!(billing_url(ok).as_deref(), Some(ok));
        }
        for refused in [
            "http://checkout.stripe.com/c/pay/cs_test_1",
            "https://checkout.stripe.com.evil.example/c",
            "https://evil.example/?u=https://checkout.stripe.com",
            "https://user@checkout.stripe.com/c",
            "https://checkout.stripe.com:8443/c",
            "https://stripe.com/c",
            "javascript:alert(1)",
            "file:///etc/passwd",
        ] {
            assert_eq!(billing_url(refused), None, "{refused}");
        }
        let local = billing_url("http://127.0.0.1:8787/v2/dev/checkout?s=1");
        assert_eq!(local.is_some(), pm_agents::inference::LOCAL_ORIGINS);
    }

    /// A shipped release never opens a local page from billing.
    #[cfg(all(not(debug_assertions), not(feature = "dev-cloud-origin")))]
    #[test]
    fn a_shipped_release_opens_only_stripe() {
        assert_eq!(billing_url("http://127.0.0.1:8787/checkout"), None);
        assert_eq!(billing_url("http://localhost:8787/checkout"), None);
    }

    #[test]
    fn the_billing_return_link_is_exactly_success_or_cancel() {
        for status in ["success", "cancel", "portal", "extra"] {
            let link = format!("powermove://billing/return?status={status}");
            assert_eq!(billing_return(&link), Some(status));
        }
        for other in [
            "powermove://billing/return",
            "powermove://billing/return?status=paid",
            "powermove://billing/return?status=success&x=1",
            "powermove://billing/return?status=success&status=portal",
            "powermove://billing/elsewhere?status=success",
            "powermove://auth?state=s&token=t",
            "https://billing/return?status=success",
        ] {
            assert_eq!(billing_return(other), None, "{other}");
        }
    }
}

#[cfg(test)]
mod profile_session_tests {
    use super::{Items as _, Keychain, ProfileItems, Vault as _};
    use std::os::unix::fs::PermissionsExt as _;

    /// The profile store keeps the session owner-only, reads back what it
    /// wrote, replaces it whole, and signing out leaves nothing behind.
    #[test]
    fn the_profile_keeps_the_session_owner_only() {
        let profile = tempfile::tempdir().unwrap();
        let mut vault = Keychain::with_items(
            "com.powermove.native.v2-sandbox Powermove Cloud".into(),
            "session".into(),
            None,
            Box::new(ProfileItems::new(profile.path())),
        );
        assert_eq!(vault.read().unwrap(), None);
        vault.write(br#"{"token":"one"}"#).unwrap();
        vault.write(br#"{"token":"two"}"#).unwrap();
        assert_eq!(
            vault.read().unwrap().as_deref(),
            Some(&br#"{"token":"two"}"#[..])
        );
        let dir = profile.path().join("cloud/secrets");
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1, "one file, no temp left: {files:?}");
        assert_eq!(
            std::fs::metadata(&files[0]).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // Another account or bundle never reads it.
        let other = ProfileItems::new(profile.path());
        assert_eq!(
            other
                .read("com.powermove.native Powermove Cloud", "session")
                .unwrap(),
            None
        );
        vault.delete().unwrap();
        vault.delete().unwrap();
        assert_eq!(vault.read().unwrap(), None);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }
}
