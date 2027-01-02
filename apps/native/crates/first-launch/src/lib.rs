//! Native beta first-launch migration. Call on a background worker before
//! attaching the shell's library. No source profile is ever opened for writing.
//! Checkpoints contain private user state; keep them out of Git/telemetry.
mod checkpoint;
mod closure;
mod delta;
mod disk;
mod extension_import;
pub mod extension_transfer;
pub mod later;
pub mod preview;
pub mod report;
pub mod secrets;
pub mod store_preparation;
pub mod surfaces;
use pm_environment::here;
pub use checkpoint::Checkpoint;
pub use delta::{
    Conflict, ConflictKind, DeltaPrepared, WaitingFolder, allow_folders, delta, delta_if_changed,
    delta_media, delta_store, waiting_folders,
};
pub use disk::LowDisk;

use anyhow::{Context, Result, ensure};
use fs2::FileExt;
use pm_kernel::{
    Kernel, KernelConfig, LibraryStore,
    locks::{OpenDecision, older_electron_running},
    persistence::{DiskFormat, LibraryWriter},
    session::{ShellCall, ShellReply},
    state::{ExtensionEntry, StateOp, StateTransaction},
};
use pm_model::json::{Value as KernelValue, parse, to_canonical_string};
pub use pm_native_migrate::source_access;
use pm_native_migrate::{
    indexeddb, local_storage,
    migration::{self, ClosureInput, Pass},
    snapshot::Snapshot,
};
use secrets::{SecretAccess, SecretStep};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

/// The native profile folder can't be used: linked, foreign or overlapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileRefused;
impl std::fmt::Display for ProfileRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the native library folder can't be used")
    }
}
impl std::error::Error for ProfileRefused {}
/// macOS answered no, or never answered. A fresh click is the only retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeychainDenied;
impl std::fmt::Display for KeychainDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(here!("Keychain access wasn't allowed"))
    }
}
impl std::error::Error for KeychainDenied {}
/// A preserved input requiring a real adapter, not a success-shaped capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationRequirement {
    MainFileMediaAdapter,
}
impl std::fmt::Display for MigrationRequirement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("main_file_media_adapter_required: preserved main-reference Media Store contains records unsupported by the native importer")
    }
}
impl std::error::Error for MigrationRequirement {}
/// `Media Store/<64 hex>.<ext>`: how the original app names owned payloads.
fn leftover_payload(path: &Path) -> bool {
    let mut parts = path.components();
    let (Some(first), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if first.as_os_str() != "Media Store" {
        return false;
    }
    let name = name.as_os_str().to_string_lossy();
    let Some((hash, extension)) = name.split_once('.') else {
        return false;
    };
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && (1..=8).contains(&extension.len())
        && extension.bytes().all(|b| b.is_ascii_alphanumeric())
}
fn require_supported_media(cp: &Checkpoint, checkpoint_root: &Path) -> Result<()> {
    let paths = cp
        .files
        .keys()
        .filter(|path| {
            path.starts_with("Media Store/Index")
                || (path.starts_with("Media Store") && path.components().count() == 2)
        })
        .collect::<Vec<_>>();
    if paths.is_empty() {
        return Ok(());
    }
    // delta-data supplies the real verified file-index importer. Keep beta2's
    // refusal for malformed/unrecognized records and unindexed owned payloads;
    // merely preserving their bytes is not evidence of media migration.
    let media_root = checkpoint_root.join("profile/Media Store");
    let records = pm_native_migrate::library_media::read_link_index(
        &media_root,
        &cp.source.join("Media Store"),
    )
    .map_err(|error| {
        anyhow::Error::new(MigrationRequirement::MainFileMediaAdapter).context(error)
    })?;
    let mut admitted = std::collections::BTreeSet::new();
    for record in records {
        use sha2::{Digest, Sha256};
        admitted.insert(PathBuf::from(format!(
            "Media Store/Index/{:x}.json",
            Sha256::digest(record.key.as_bytes())
        )));
        if let Some(owned) = record.owned_path {
            let name = owned.file_name().context("owned media has no filename")?;
            admitted.insert(Path::new("Media Store").join(name));
        }
    }
    // The original app finds media only through its Index. A content-named
    // payload no record names is a leftover (an interrupted import, a removed
    // item): unreachable there too, so it stays preserved in the checkpoint
    // and is no reason to refuse the library. Anything else unknown still is.
    if paths
        .iter()
        .any(|path| !admitted.contains(*path) && !leftover_payload(path))
    {
        return Err(MigrationRequirement::MainFileMediaAdapter.into());
    }
    Ok(())
}
/// The shipping app's profile folder (named for the first native beta).
pub use pm_environment::PRODUCTION_PROFILE as BETA_BUNDLE_ID;
/// The shipping app's profile, whichever app this is (Powermove Preview
/// copies from it and never writes to it).
pub fn beta_profile(application_support: &Path) -> PathBuf {
    application_support.join(BETA_BUNDLE_ID)
}
/// This app's own profile: it follows the build's identity (`preview`).
pub fn own_profile(application_support: &Path) -> PathBuf {
    application_support.join(preview::identity().profile_folder)
}
/// The shipped Electron profile folder inside Application Support.
pub const ELECTRON_FOLDER: &str = "Powermove";
/// The one profile layout shared by the app and this coordinator.
pub fn default_paths(application_support: &Path) -> Config {
    Config {
        electron_profile: application_support.join(ELECTRON_FOLDER),
        native_profile: own_profile(application_support),
    }
}
/// What this launch has to do, from local file metadata only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launch {
    /// No original app on this Mac: onboarding, then the editor.
    Fresh,
    /// A source exists and bootstrap isn't finished: the gate runs.
    Migrate,
    /// Bootstrap finished earlier: no gate and no wait on the original app.
    /// Newer work there comes in only when the person asks (`later`).
    Later,
}
pub fn detect(config: &Config) -> Launch {
    let state = config.native_profile.join("migration.json");
    if disk::json::<State>(&state).is_ok_and(|s| s.completed.contains(&Step::Secrets)) {
        Launch::Later
    } else if config.electron_profile.is_dir()
        && (state.exists() || !config.native_profile.join("store").exists())
    {
        Launch::Migrate
    } else {
        // Work began here before the original app appeared. It stays as it is.
        Launch::Fresh
    }
}
/// Written here when the last onboarding step finishes: the person's
/// choices. Its own file, so the original app's `onboarding-v1.json`, which
/// comes across with the library, never stands for this app's onboarding.
pub const ONBOARDING_MARKER: &str = "onboarding-native.json";
/// Whether this app's onboarding finished in this profile. Builds before
/// `ONBOARDING_MARKER` wrote the choices into `onboarding-v1.json` (the
/// original app's marker is `{"version":1}` with no choices), so those count.
pub fn onboarding_completed(native: &Path) -> bool {
    native.join(ONBOARDING_MARKER).is_file()
        || std::fs::read(native.join("onboarding-v1.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .is_some_and(|record| record.get("timelineMode").is_some())
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub electron_profile: PathBuf,
    pub native_profile: PathBuf,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum Step {
    Checkpoint,
    /// Checking which media each project uses, and that its bytes are intact.
    /// Never recorded as completed: its result is `availability.json`.
    Inventory,
    Bootstrap,
    Library,
    Media,
    LocalStorage,
    Extensions,
    Secrets,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct State {
    pub version: u32,
    pub bundle_id: String,
    pub source: PathBuf,
    pub checkpoint_hash: Option<String>,
    pub availability_hash: Option<String>,
    pub completed: BTreeSet<Step>,
    pub imported_projects: BTreeSet<String>,
    pub imported_keys: BTreeSet<String>,
    pub imported_files: BTreeSet<PathBuf>,
    pub history_refusals: BTreeSet<String>,
    pub missing_projects: BTreeSet<String>,
    pub secrets: SecretStep,
    pub imported_secrets: BTreeSet<String>,
    /// Per source project: what was imported, so a later delta can tell a
    /// native edit from an edit in the original app.
    #[serde(default)]
    pub receipts: std::collections::BTreeMap<String, delta::ProjectReceipt>,
    /// Newest merged delta checkpoint, the three-way base of the next one.
    #[serde(default)]
    pub delta_base: Option<String>,
    #[serde(default)]
    pub extensions_imported: bool,
    #[serde(default)]
    pub extension_receipts: std::collections::BTreeMap<String, extension_import::Receipt>,
    #[serde(default)]
    pub extension_provenance: std::collections::BTreeMap<String, serde_json::Value>,
    /// Both versions kept. The original's bytes stay in its delta checkpoint.
    #[serde(default)]
    pub conflicts: BTreeSet<delta::Conflict>,
    /// Source metadata stamp of the newest merged capture.
    #[serde(default)]
    pub source_stamp: Option<String>,
    /// Snapshot id of the media pass that describes the library now.
    #[serde(default)]
    pub latest_pass: Option<String>,
    /// That pass's base hash: a later pass over the same snapshot (folders
    /// allowed since) has the same snapshot and another base.
    #[serde(default)]
    pub latest_pass_base: Option<String>,
    /// The person's answer about originals in folders macOS guards.
    #[serde(default)]
    pub folder_access: Option<source_access::Choice>,
    /// What became of each folder macOS guards, by its resolved path: a later
    /// run opens only granted ones and never asks in the background.
    #[serde(default)]
    pub folder_outcomes: std::collections::BTreeMap<PathBuf, source_access::Outcome>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    WaitingForElectron,
    Started(Step),
    /// Only counts; private names/paths/secret material never go to UI events.
    Progress {
        step: Step,
        done: usize,
        total: usize,
    },
    Published(Step),
    SecretPromptRequired,
    /// Some originals are in folders macOS guards; nothing there was opened.
    FolderAccessRequired,
    Complete,
}
#[derive(Clone, Debug)]
pub enum Outcome {
    WaitingForElectron,
    NeedsSecretConsent {
        interrupted: bool,
    },
    /// Folders macOS guards, by Finder name, with how many originals each holds.
    /// The host explains the system prompt, then calls `run_with_folder_access`.
    NeedsFolderAccess {
        folders: Vec<(String, usize)>,
    },
    Complete {
        projects: usize,
        history_refusals: usize,
        missing_projects: usize,
        blocked_owners: usize,
        proxy_only: usize,
        already_offline: usize,
        /// Offline because folder access wasn't given; each keeps its source.
        not_reached: usize,
    },
}
/// Completed bootstrap launches capture a fresh media delta, without rewriting
/// imported settings/library state. Interrupted bootstrap resumes its checkpoint.
/// The hook runs AFTER durable publication and may return an error to pause.
pub fn run(config: &Config, hook: impl FnMut(Event) -> Result<()>) -> Result<Outcome> {
    let (_, native) = validate(config)?;
    if native.join("migration.json").is_file() {
        let state: State = disk::json(&native.join("migration.json"))?;
        if state.completed.contains(&Step::Secrets) {
            return delta::delta(config, hook);
        }
    }
    run_inner(config, None, false, false, None, hook)
}
/// The person's answer to the folder explanation (`NeedsFolderAccess`): `Allow`
/// opens the originals there, which shows the macOS prompt; `Skip` leaves them
/// offline. Recorded, so a relaunch doesn't ask again.
pub fn run_with_folder_access(
    config: &Config,
    choice: source_access::Choice,
    hook: impl FnMut(Event) -> Result<()>,
) -> Result<Outcome> {
    run_inner(config, None, false, false, Some(choice), hook)
}
/// The host must display `secrets::PROMPT` and receive a fresh user approval
/// before each invocation of this opt-in entry point. A crash after access began
/// leaves AccessStarted, and ordinary `run` never retries that Keychain access.
pub fn resume_with_secret_consent(
    config: &Config,
    access: &mut dyn SecretAccess,
    hook: impl FnMut(Event) -> Result<()>,
) -> Result<Outcome> {
    run_inner(config, Some(access), false, false, None, hook)
}
/// N002 Not Now / Continue Without Them. Finishes the isolated beta import,
/// retaining every encrypted input and imported locator. Never accesses Keychain.
/// A later ordinary launch/delta cannot turn this choice into another prompt.
pub fn skip_secret_consent(
    config: &Config,
    hook: impl FnMut(Event) -> Result<()>,
) -> Result<Outcome> {
    run_inner(config, None, true, false, None, hook)
}
fn validate(config: &Config) -> Result<(PathBuf, PathBuf)> {
    checked_paths(config).context(ProfileRefused)
}
fn checked_paths(config: &Config) -> Result<(PathBuf, PathBuf)> {
    let source = config.electron_profile.canonicalize()?;
    let native = disk::resolved(&config.native_profile)?;
    ensure!(
        config
            .native_profile
            .file_name()
            .is_some_and(|s| s == BETA_BUNDLE_ID),
        "native beta profile must use its bundle id directory"
    );
    ensure!(
        !native.starts_with(&source) && !source.starts_with(&native),
        "native profile overlaps Electron profile"
    );
    ensure!(
        !fs::symlink_metadata(&config.native_profile).is_ok_and(|m| m.file_type().is_symlink()),
        "native profile cannot be a symlink"
    );
    Ok((source, native))
}
/// The engine's compiled-shader cache folder in the native profile.
pub const SHADER_CACHE: &str = "shader-cache";
/// Telemetry's sharing choice and its offline outbox in the native profile.
pub const TELEMETRY_PREFS: &str = "telemetry.json";
pub const TELEMETRY_OUTBOX: &str = "telemetry-outbox";
/// What 2.2.0 left in a profile before refusing the copy: the extension
/// history's folder, and the flag that says older extension settings were
/// tied to their publishers.
const EXTENSION_HISTORY: &str = "extension-history";
const VALUES_TIED: &str = ".extension-values-tied";
fn fresh_destination(native: &Path) -> Result<()> {
    if native.exists() && !native.join("migration.json").exists() {
        // A kill may occur after creating the process lock or temporary state
        // file, before the first state rename. Those two private artifacts are
        // safe to resume. The engine starts before this gate and keeps its
        // compiled-shader cache here: derived data, never work. Any other
        // preexisting destination remains refused.
        for entry in fs::read_dir(native)? {
            let entry = entry?;
            if entry.file_name() == SHADER_CACHE && entry.file_type()?.is_dir() {
                continue;
            }
            // Telemetry starts before this gate in release builds and keeps its
            // sharing choice and outbox here: app-owned, never work. Refusing
            // them refused every Powermove 1 user's first launch of 2.0.1.
            if entry.file_name() == TELEMETRY_PREFS && entry.file_type()?.is_file()
                || entry.file_name() == TELEMETRY_OUTBOX && entry.file_type()?.is_dir()
            {
                continue;
            }
            // Written by 2.2.0 with no extensions here yet: never work.
            if entry.file_name() == EXTENSION_HISTORY && entry.file_type()?.is_dir()
                || entry.file_name() == VALUES_TIED && entry.file_type()?.is_file()
            {
                continue;
            }
            ensure!(
                ["first-launch.lock", "migration.first-launch-part"]
                    .iter()
                    .any(|n| entry.file_name() == *n),
                "destination is not a fresh native beta profile"
            );
            ensure!(
                entry.file_type()?.is_file(),
                "invalid bootstrap recovery artifact"
            );
        }
    }
    Ok(())
}
fn validate_native_paths(native: &Path) -> Result<()> {
    // Reject linked ancestors before any writer runs. Existing beta files may
    // be edited/deleted, but native paths must never point back into Electron.
    for path in [
        "store",
        "Media Store",
        "first-launch-checkpoint",
        "first-launch-deltas",
        "extensions-shared",
        "extensions",
        "extensions-provenance.json",
        "extensions-overlay",
    ] {
        let p = native.join(path);
        ensure!(
            !fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()),
            "symlink in native migration paths"
        );
    }
    disk::walk(&native.join("Media Store"))?;
    Ok(())
}
fn publish(root: &Path, state: &State) -> Result<()> {
    disk::atomic(&root.join("migration.json"), state)
}
fn finish(
    root: &Path,
    state: &mut State,
    step: Step,
    hook: &mut impl FnMut(Event) -> Result<()>,
) -> Result<()> {
    state.completed.insert(step);
    publish(root, state)?;
    hook(Event::Published(step))
}
fn run_inner(
    config: &Config,
    mut access: Option<&mut dyn SecretAccess>,
    skip_secrets: bool,
    retry_current_secrets: bool,
    folder_choice: Option<source_access::Choice>,
    mut hook: impl FnMut(Event) -> Result<()>,
) -> Result<Outcome> {
    let (source, native) = validate(config)?;
    // Waiting performs no writes, not even to the native destination. Never
    // remove, follow, or acquire Electron's SingletonLock.
    if older_electron_running(&source) {
        hook(Event::WaitingForElectron)?;
        return Ok(Outcome::WaitingForElectron);
    }
    fresh_destination(&native).context(ProfileRefused)?;
    disk::private_dir(&native)?;
    disk::space(&native, 0)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(native.join("first-launch.lock"))?;
    lock.try_lock_exclusive()
        .context("first launch already running")?;
    let _lock = lock;
    validate_native_paths(&native)?;
    let mut state: State = if native.join("migration.json").exists() {
        disk::json(&native.join("migration.json"))?
    } else {
        // Nothing is tied yet: the settings about to come across still are.
        match fs::remove_file(native.join(VALUES_TIED)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        let state = empty_state(source.clone());
        publish(&native, &state)?;
        state
    };
    // The person's answer covers the folders the explanation named (`Pending`),
    // never folders found later.
    if let Some(choice) = folder_choice {
        state.folder_access = Some(choice);
        source_access::answer(
            &mut state.folder_outcomes,
            choice == source_access::Choice::Allow,
        );
        publish(&native, &state)?;
    }
    // Only a host that installed a policy guards folders; without one, opens are direct.
    source_access::choose(source_access::Choice::Ask);
    source_access::remember(&state.folder_outcomes);
    ensure!(
        state.version == 1 && state.bundle_id == BETA_BUNDLE_ID && state.source == source,
        "profile migration identity mismatch"
    );
    let root = native.join("first-launch-checkpoint");
    // A capture this run hashed every file it staged; only a resumed run, whose
    // checkpoint sat on disk, verifies it again.
    let cp = if root.exists() {
        Checkpoint::load(&root)?
    } else {
        // Totals before each Started, so the window never shows a stale step's bytes.
        source_access::begin_bytes(checkpoint::capture_bytes(&source)?);
        hook(Event::Started(Step::Checkpoint))?;
        // Stamped before capture; capture itself proves nothing moved after.
        state.source_stamp = Some(checkpoint::source_stamp(&source)?);
        publish(&native, &state)?;
        Checkpoint::capture(&source, &root)?
    };
    require_supported_media(&cp, &root)?;
    ensure!(cp.source == source, "checkpoint belongs to another source");
    let hash = disk::hash(&root.join("checkpoint.json"))?.0;
    if let Some(expected) = &state.checkpoint_hash {
        ensure!(expected == &hash, "checkpoint manifest changed");
    } else {
        state.checkpoint_hash = Some(hash);
    }
    if !state.completed.contains(&Step::Checkpoint) {
        finish(&native, &mut state, Step::Checkpoint, &mut hook)?;
    }
    let batches = read_batches(&cp, &root)?;
    let closure_path = root.join("availability.json");
    let closure: ClosureInput = if closure_path.exists() {
        disk::json(&closure_path)?
    } else {
        source_access::begin_bytes(0);
        hook(Event::Started(Step::Inventory))?;
        let c = closure::inventory(&cp, &root, &batches, &mut |done, total| {
            hook(Event::Progress {
                step: Step::Inventory,
                done,
                total,
            })
        })?;
        state.folder_outcomes.extend(source_access::outcomes());
        publish(&native, &state)?;
        // Nothing in a guarded folder was opened. Explain before macOS asks.
        let folders = source_access::asked();
        if !folders.is_empty() {
            hook(Event::FolderAccessRequired)?;
            return Ok(Outcome::NeedsFolderAccess { folders });
        }
        disk::atomic(&closure_path, &c)?;
        c
    };
    let availability_hash = disk::hash(&closure_path)?.0;
    if let Some(expected) = &state.availability_hash {
        ensure!(
            expected == &availability_hash,
            "availability checkpoint changed"
        );
    } else {
        state.availability_hash = Some(availability_hash);
        publish(&native, &state)?;
    }
    // Keep the kernel's library lock throughout transfer, including media.
    // Passing Electron here would reject a safe native write if it starts later;
    // source immutability is already established by the sealed checkpoint.
    let writer = LibraryWriter::open(&native, DiskFormat::V1_2, None)
        .map_err(|e| anyhow::anyhow!("native library unavailable: {e:?}"))?;
    source_access::begin_bytes(0);
    if !state.completed.contains(&Step::Bootstrap) {
        hook(Event::Started(Step::Bootstrap))?;
        bootstrap(&cp, &root, &native, &writer, &mut state, &mut hook)?;
        finish(&native, &mut state, Step::Bootstrap, &mut hook)?;
    }
    if !state.completed.contains(&Step::Library) {
        hook(Event::Started(Step::Library))?;
        library(&cp, &root, &native, &writer, &mut state, &mut hook)?;
        finish(&native, &mut state, Step::Library, &mut hook)?;
    }
    source_access::begin_bytes(0);
    hook(Event::Started(Step::Media))?;
    let pass = media(&native, &root, &batches, &closure, &mut hook)?;
    state.folder_outcomes.extend(source_access::outcomes());
    publish(&native, &state)?;
    if !state.completed.contains(&Step::Media) {
        state.latest_pass = Some(pass.snapshot.clone());
        state.latest_pass_base = Some(pass.base_hash.clone());
        finish(&native, &mut state, Step::Media, &mut hook)?;
    }
    if !state.completed.contains(&Step::LocalStorage) {
        hook(Event::Started(Step::LocalStorage))?;
        let entries = if let Some(path) = &cp.local_storage {
            local_storage::read(&Snapshot::open(&root.join(path))?)?
        } else {
            Vec::new()
        };
        // Preserve every origin/key and exact DOM value, including arbitrary
        // trusted-extension state; no browser evaluator flag activates native code.
        pm_kernel::profile::ProfileStorage::new(&writer).import_local_storage(
            &entries
                .into_iter()
                .map(|e| pm_kernel::profile::LocalStorageEntry {
                    origin: e.origin,
                    key: e.key,
                    value: e.value,
                })
                .collect::<Vec<_>>(),
        )?;
        finish(&native, &mut state, Step::LocalStorage, &mut hook)?;
    }
    writer.flush()?;
    drop(writer);
    if !state.completed.contains(&Step::Extensions) {
        hook(Event::Started(Step::Extensions))?;
        extension_import::import(&cp, &root, &native, &mut state)?;
        extensions(&native, Vec::new())?;
        state.extensions_imported = true;
        finish(&native, &mut state, Step::Extensions, &mut hook)?;
    }
    if state.secrets != SecretStep::Complete || retry_current_secrets {
        let retry =
            retry_current_secrets || (access.is_some() && state.completed.contains(&Step::Secrets));
        if retry_current_secrets {
            ensure!(
                state.completed.contains(&Step::Secrets),
                "finish first launch before retrying sign-ins from Settings"
            );
        }
        let secret_profile = if retry {
            secrets::capture_retry(&source, &native)?
        } else {
            root.join("profile")
        };
        let payloads = secrets::inventory(&secret_profile)?;
        if payloads.is_empty() {
            state.secrets = SecretStep::Complete;
            finish(&native, &mut state, Step::Secrets, &mut hook)?;
        } else if skip_secrets {
            ensure!(
                matches!(
                    state.secrets,
                    SecretStep::PromptRequired | SecretStep::AccessStarted | SecretStep::Skipped
                ),
                "show the consent choice before declining it"
            );
            state.secrets = SecretStep::Skipped;
            finish(&native, &mut state, Step::Secrets, &mut hook)?;
        } else if let Some(access) = access.as_mut() {
            ensure!(
                state.secrets == SecretStep::PromptRequired
                    || state.secrets == SecretStep::AccessStarted
                    || state.secrets == SecretStep::Skipped
                    || retry_current_secrets,
                "run first launch and show the secret prompt before granting consent"
            );
            state.secrets = SecretStep::AccessStarted;
            publish(&native, &state)?;
            hook(Event::Started(Step::Secrets))?;
            let password = access.legacy_password().context(KeychainDenied)?;
            for payload in payloads {
                let id = format!(
                    "{}:{}",
                    payload.id,
                    blake3::hash(&payload.ciphertext).to_hex()
                );
                if state.imported_secrets.contains(&id) {
                    continue;
                }
                let plain = secrets::decrypt_mac(&password, &payload.ciphertext)?;
                access.put_native(&id, &plain)?;
                // Persist only the native item's location; plaintext never enters the kernel.
                pm_kernel::profile::ProfileStorage::new(
                    &LibraryWriter::open(&native, pm_kernel::persistence::DiskFormat::V1_2, None)
                        .map_err(|e| anyhow::anyhow!("{e:?}"))?,
                )
                .register_secret(&pm_kernel::profile::SecretLocator {
                    id: payload.id.clone(),
                    version: blake3::hash(&payload.ciphertext).to_hex().to_string(),
                    service: format!("{} migration secrets", BETA_BUNDLE_ID),
                    account: blake3::hash(id.as_bytes()).to_hex().to_string(),
                })?;
                state.imported_secrets.insert(id);
                publish(&native, &state)?;
            }
            state.secrets = SecretStep::Complete;
            finish(&native, &mut state, Step::Secrets, &mut hook)?;
        } else if state.secrets != SecretStep::Skipped {
            let interrupted = state.secrets == SecretStep::AccessStarted;
            if !interrupted && state.secrets != SecretStep::PromptRequired {
                state.secrets = SecretStep::PromptRequired;
                publish(&native, &state)?;
            }
            hook(Event::SecretPromptRequired)?;
            return Ok(Outcome::NeedsSecretConsent { interrupted });
        }
    }
    hook(Event::Complete)?;
    Ok(summary(&native, &state, &pass))
}
fn read_batches(cp: &Checkpoint, root: &Path) -> Result<Vec<(Snapshot, Vec<indexeddb::Record>)>> {
    cp.indexeddb
        .iter()
        .map(|path| {
            let s = Snapshot::open(&root.join(path))?;
            let records = indexeddb::read(&s)?.records;
            Ok((s, records))
        })
        .collect()
}
fn media(
    native: &Path,
    checkpoint_root: &Path,
    batches: &[(Snapshot, Vec<indexeddb::Record>)],
    closure: &ClosureInput,
    hook: &mut impl FnMut(Event) -> Result<()>,
) -> Result<Pass> {
    let cp: Checkpoint = disk::json(&checkpoint_root.join("checkpoint.json"))?;
    let disk_records = pm_native_migrate::library_media::read_link_index(
        &checkpoint_root.join("profile/Media Store"),
        &cp.source.join("Media Store"),
    )?;
    disk::space(native, 0)?;
    source_access::begin_bytes(0);
    let mut count = 0;
    // One record publication per source record, however many objects it has.
    let total = batches.iter().map(|(_, r)| r.len()).sum::<usize>() + disk_records.len();
    pm_native_migrate::linked::link_many_with_disk(
        &batches
            .iter()
            .map(|(s, r)| (s, r.as_slice()))
            .collect::<Vec<_>>(),
        &disk_records,
        closure,
        &native.join("Media Store"),
        |checkpoint| {
            disk::space(native, 0)?;
            if checkpoint != migration::Checkpoint::RecordPublished {
                return Ok(());
            }
            count += 1;
            hook(Event::Progress {
                step: Step::Media,
                done: count,
                total,
            })
        },
    )
}
fn available_media_keys(native: &Path) -> BTreeSet<String> {
    use sha2::{Digest, Sha256};
    let root = native.join("Media Store");
    let mut keys = BTreeSet::new();
    for file in fs::read_dir(root.join("keys"))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
    {
        let Ok(input) = File::open(file.path()) else {
            continue;
        };
        let Ok(key) = serde_json::from_reader::<_, migration::KeyRecord>(input) else {
            continue;
        };
        if file.file_name().to_string_lossy()
            != format!("{:x}.json", Sha256::digest(key.key.as_bytes()))
            || key.hash.len() != 64
            || !key.hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            continue;
        }
        let valid = |path: &Path| {
            fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == key.size)
        };
        let external = key
            .path
            .as_ref()
            .is_some_and(|p| p.is_absolute() && valid(p));
        if external || valid(&root.join("objects").join(&key.hash[..2]).join(&key.hash)) {
            keys.insert(key.key);
        }
    }
    keys
}
// A file cannot lend an offline asset its index does not name. This negative
// check reads only container metadata; possible matches still use the kernel's
// normal identity/checksum proof, including legacy inline-media handling.
fn may_lend(path: &Path, wanted: &BTreeSet<String>, stored: &BTreeSet<String>) -> bool {
    (|| -> Result<bool> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?;
        ensure!(file.metadata()?.is_file(), "not a regular project file");
        let container = pm_model::container::read_container(
            &file,
            pm_model::container::ReadOptions {
                verify_media: false,
            },
        )?;
        let doc = &container.document;
        let project = doc.get("proj").unwrap_or(doc);
        let needed = |id: &str| {
            if !wanted.contains(id) || stored.contains(id) {
                return false;
            }
            let Some(asset) = project
                .get("assets")
                .and_then(|a| a.get(id))
                .filter(|a| a.as_object().is_some())
            else {
                return true;
            };
            let key = asset
                .get("storageKey")
                .and_then(KernelValue::as_str)
                .unwrap_or(id);
            let fingerprint = asset
                .get("fingerprint")
                .and_then(KernelValue::as_str)
                .map(|fp| format!("media:{fp}"));
            // Every matching identity uses these same keys in for_copy. If any
            // is already available, its store bytes win and the file lends none.
            !stored.contains(key)
                && !stored.contains(id)
                && !fingerprint.as_ref().is_some_and(|fp| stored.contains(fp))
        };
        if container
            .media
            .iter()
            .chain(&container.archived_media)
            .any(|r| r.id.as_str().is_some_and(needed))
        {
            return Ok(true);
        }
        for root in [doc, project] {
            for field in ["media", "nativeLegacyMediaArchive"] {
                if let Some(map) = root.get(field).and_then(KernelValue::as_object)
                    && map.iter().any(|(id, _)| id.as_str().is_some_and(needed))
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    })()
    .unwrap_or(true)
}
fn summary(native: &Path, state: &State, pass: &Pass) -> Outcome {
    // Media the original app had lost from its store but kept in a project's
    // file are not offline: the copy reads them from that file.
    let stored_keys = available_media_keys(native);
    let mut lent = std::collections::BTreeMap::new();
    let mut wanted = std::collections::BTreeMap::<String, BTreeSet<String>>::new();
    for entry in pass
        .closure
        .iter()
        .filter(|e| e.status == migration::Status::AlreadyOffline)
    {
        if let Some(copy) = state.receipts.get(&entry.reference.owner)
            && let Some(id) = &entry.reference.legacy_id
        {
            wanted
                .entry(copy.native.clone())
                .or_default()
                .insert(id.clone());
        }
    }
    let mut offline = |e: &&migration::ClosureEntry| {
        let Some(copy) = state.receipts.get(&e.reference.owner) else {
            return true;
        };
        let ids = lent.entry(copy.native.clone()).or_insert_with(|| {
            // A missing association cannot lend bytes. Read its small metadata
            // before asking the kernel to load the full project and history.
            let store = LibraryStore::open(native);
            let can_lend = ["projectMeta", "projectState"].into_iter().any(|prefix| {
                store
                    .read(&format!("{prefix}.{}", copy.native))
                    .ok()
                    .flatten()
                    .and_then(|m| {
                        m.get("embeddedMedia")
                            .and_then(|m| m.get("path"))
                            .and_then(KernelValue::as_str)
                            .map(PathBuf::from)
                    })
                    .is_some_and(|p| {
                        p.is_file()
                            && wanted
                                .get(&copy.native)
                                .is_some_and(|ids| may_lend(&p, ids, &stored_keys))
                    })
            });
            if can_lend {
                pm_kernel::embedded_media::lent(native, &copy.native)
            } else {
                BTreeSet::new()
            }
        });
        !e.reference
            .legacy_id
            .as_ref()
            .is_some_and(|id| ids.contains(id))
    };
    Outcome::Complete {
        projects: state.imported_projects.len(),
        history_refusals: state.history_refusals.len(),
        missing_projects: state.missing_projects.len(),
        blocked_owners: pass.blocked_owners.len(),
        // Files, not references: undo history and every project that uses
        // one repeat the same media.
        proxy_only: pass
            .closure
            .iter()
            .filter(|e| e.status == migration::Status::ProxyOnly)
            .map(media_file)
            .collect::<BTreeSet<_>>()
            .len(),
        already_offline: pass
            .closure
            .iter()
            .filter(|e| e.status == migration::Status::AlreadyOffline)
            .filter(&mut offline)
            .map(media_file)
            .collect::<BTreeSet<_>>()
            .len(),
        // Files, not references: undo history repeats the same original.
        not_reached: pass
            .closure
            .iter()
            .filter(|e| e.status == migration::Status::NotReached)
            .filter_map(|e| e.reference.source_path.as_ref())
            .collect::<BTreeSet<_>>()
            .len(),
    }
}
/// One media file: its path when it has one, else its media key.
fn media_file(e: &migration::ClosureEntry) -> String {
    e.reference.source_path.as_ref().map_or_else(
        || e.reference.key.clone(),
        |p| p.to_string_lossy().into_owned(),
    )
}
fn bootstrap(
    cp: &Checkpoint,
    root: &Path,
    native: &Path,
    writer: &LibraryWriter,
    state: &mut State,
    hook: &mut impl FnMut(Event) -> Result<()>,
) -> Result<()> {
    let store = LibraryStore::open(&root.join("profile"));
    for key in cp.logical_keys.keys() {
        if project_key(key) || state.imported_keys.contains(key) {
            continue;
        }
        let value = store.read(key)?.context("checkpoint key disappeared")?;
        let (target, value) = imported_key(key, value, &cp.projects)?;
        if writer.store().read(&target)?.is_none() {
            disk::space(native, to_canonical_string(&value).len() as u64)?;
            writer.set(&target, value)?;
            writer.flush()?;
        }
        state.imported_keys.insert(key.clone());
        publish(native, state)?;
        hook(Event::Progress {
            step: Step::Bootstrap,
            done: state.imported_keys.len(),
            total: cp.logical_keys.len(),
        })?;
    }
    for (relative, entry) in &cp.files {
        if relative.starts_with("store")
            || relative == Path::new("extensions-provenance.json")
            || state.imported_files.contains(relative)
        {
            continue;
        }
        let target = native.join(checkpoint::file_target(relative)?);
        if !target.exists() {
            place_file(&root.join("profile").join(relative), &target, entry, native)?;
        }
        state.imported_files.insert(relative.clone());
    }
    // Files have been fsynced. This receipt supplies one full storage barrier
    // for the batch before any callback can observe it as complete.
    publish(native, state)?;
    disk::private_dir(&native.join("extensions-overlay"))?;
    seal_shared(&native.join("extensions-shared"))
}
fn seal_shared(shared: &Path) -> Result<()> {
    fn seal(p: &Path) -> Result<()> {
        for e in fs::read_dir(p)? {
            let p = e?.path();
            let m = fs::symlink_metadata(&p)?;
            ensure!(
                !m.file_type().is_symlink(),
                "symlink in extension checkpoint"
            );
            if m.is_dir() {
                seal(&p)?;
            } else {
                let exec = m.permissions().mode() & 0o100;
                fs::set_permissions(&p, fs::Permissions::from_mode(0o400 | exec))?;
            }
        }
        fs::set_permissions(p, fs::Permissions::from_mode(0o500))?;
        Ok(())
    }
    if shared.is_dir() {
        seal(shared)?;
    }
    Ok(())
}
/// Verified copy into a native path, published by rename. Never leaves the profile.
fn place_file(from: &Path, target: &Path, entry: &disk::FileEntry, native: &Path) -> Result<()> {
    disk::private_dir(target.parent().unwrap())?;
    ensure!(
        target.parent().unwrap().canonicalize()?.starts_with(native),
        "native file destination escaped profile"
    );
    let temp = target.with_file_name(format!(
        "{}.first-launch-copy",
        target
            .file_name()
            .context("missing filename")?
            .to_string_lossy()
    ));
    if temp.exists() {
        disk::archive(&temp)?;
    }
    let copied = disk::copy_staged(from, &temp)?;
    ensure!(copied.hash == entry.hash, "checkpoint copy differs");
    fs::rename(temp, target)?;
    disk::sync_staged(&File::open(target.parent().unwrap())?)?;
    Ok(())
}
const PROJECT_FAMILIES: [&str; 10] = [
    "projects",
    "projectTrash",
    "projectArchive",
    "autosave",
    "project",
    "projectJournal",
    "projectState",
    "projectMeta",
    "projectHistory",
    "projectWorkspace",
];
fn project_key(key: &str) -> bool {
    PROJECT_FAMILIES.contains(&key.split('.').next().unwrap_or(key))
}
/// A nonproject key as the native library stores it. Settings and storage
/// values stay exact. Only agent-family OWNER keys follow their copied project;
/// attachment IDs stay stable.
fn imported_key(
    key: &str,
    mut value: KernelValue,
    projects: &std::collections::BTreeMap<String, String>,
) -> Result<(String, KernelValue)> {
    if ["workspaces", "workspaceTrash"].contains(&key) {
        let raw = as_json(&value)?;
        if let Some(items) = raw.as_array() {
            value = to_kernel(&serde_json::Value::Array(
                items
                    .iter()
                    .map(pm_native_migrate::workspace::migrate)
                    .collect(),
            ))?;
        }
    }
    if [
        "openWindows",
        "windowTabs",
        "lastActiveProject",
        "openTabs",
        "restoreWindows",
    ]
    .contains(&key)
    {
        let mut logical = as_json(&value)?;
        remap_project_refs(&mut logical, projects, true);
        value = to_kernel(&logical)?;
    } else if key.starts_with("agentThreads.") {
        let mut logical = as_json(&value)?;
        remap_project_refs(&mut logical, projects, false);
        value = to_kernel(&logical)?;
    }
    let target = match key.split_once('.') {
        Some((family, id)) if ["agentThreads", "agentModel"].contains(&family) => format!(
            "{family}.{}",
            projects.get(id).map(String::as_str).unwrap_or(id)
        ),
        _ => key.to_owned(),
    };
    Ok((target, value))
}

fn remap_project_refs(
    value: &mut serde_json::Value,
    ids: &std::collections::BTreeMap<String, String>,
    all_strings: bool,
) {
    match value {
        serde_json::Value::String(s) if all_strings => {
            if let Some(id) = ids.get(s) {
                *s = id.clone();
            }
        }
        serde_json::Value::Array(values) => {
            for v in values {
                remap_project_refs(v, ids, all_strings);
            }
        }
        serde_json::Value::Object(map) => {
            for (key, v) in map {
                if key == "projectId" || key == "project" || all_strings {
                    remap_project_refs(v, ids, true);
                } else {
                    remap_project_refs(v, ids, false);
                }
            }
        }
        _ => {}
    }
}
fn library(
    cp: &Checkpoint,
    root: &Path,
    native: &Path,
    writer: &LibraryWriter,
    state: &mut State,
    hook: &mut impl FnMut(Event) -> Result<()>,
) -> Result<()> {
    let store = LibraryStore::open(&root.join("profile"));
    if !root.join("profile/store").is_dir() {
        return Ok(());
    }
    let trash: BTreeSet<_> = store.trash()?.into_iter().map(|r| r.id).collect();
    for (source, id) in &cp.projects {
        if state.imported_projects.contains(source) {
            continue;
        }
        let Some(p) = store.load(source)? else {
            state.missing_projects.insert(source.clone());
            publish(native, state)?;
            continue;
        };
        let copy = delta::project_copy(&p, id)?;
        if copy.refused {
            state.history_refusals.insert(source.clone());
        }
        if writer.store().load(id)?.is_none() {
            disk::space(native, copy.bytes().saturating_mul(3))?;
            copy.save(writer, id)?;
        }
        state.receipts.insert(source.clone(), copy.receipt(id));
        if trash.contains(source) {
            writer.trash(id)?;
        }
        state.imported_projects.insert(source.clone());
        publish(native, state)?;
        hook(Event::Progress {
            step: Step::Library,
            done: state.imported_projects.len(),
            total: cp.projects.len(),
        })?;
    }
    Ok(())
}
fn as_json(v: &KernelValue) -> Result<serde_json::Value> {
    Ok(serde_json::from_str(&to_canonical_string(v))?)
}
fn to_kernel(v: &serde_json::Value) -> Result<KernelValue> {
    parse(&serde_json::to_string(v)?).map_err(|_| anyhow::anyhow!("invalid migration JSON"))
}
/// Registers shared extension copies and applies `ops`, through the kernel so
/// its durable state record stays the one authority on settings.
fn extensions(native: &Path, mut ops: Vec<StateOp>) -> Result<()> {
    let mut kernel = Kernel::new(KernelConfig::default());
    let result = kernel.shell(ShellCall::AttachLibrary {
        profile: native.into(),
        format: DiskFormat::V1_2,
        electron_profile: None,
    })?;
    ensure!(
        matches!(result, ShellReply::Library(OpenDecision::Writable)),
        "native library not writable"
    );
    // Apply merged settings before deriving entries: otherwise registering an
    // already-known extension writes its old toggle over the imported toggle.
    if !ops.is_empty() {
        kernel.state_transaction(StateTransaction {
            expected_revision: None,
            ops: std::mem::take(&mut ops),
        })?;
    }
    let shared = native.join("extensions");
    if shared.is_dir() {
        for e in fs::read_dir(&shared)? {
            let e = e?;
            let path = e.path().join("manifest.json");
            if !path.is_file() {
                continue;
            }
            let manifest: serde_json::Value = disk::json(&path)?;
            let id = e
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("invalid extension filename"))?;
            if id.starts_with('.') {
                continue;
            }
            let enabled = kernel.state().extensions.get(&id).is_none_or(|e| e.enabled);
            let pm_kernel::profile::ProfileReply::Sources(sources) = kernel
                .profile(pm_kernel::profile::ProfileCall::ExtensionSources { id: id.clone() })?
            else {
                unreachable!()
            };
            ops.push(StateOp::Extension(ExtensionEntry {
                id,
                installed: true,
                enabled,
                version: manifest
                    .get("version")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .into(),
                source: to_kernel(&serde_json::json!({"shared":sources.shared,
                    "readOnly":sources.shared_read_only,"overlay":sources.overlay}))?,
            }));
        }
    }
    if !ops.is_empty() {
        kernel.state_transaction(StateTransaction {
            expected_revision: None,
            ops,
        })?;
    }
    Ok(())
}

/// Result of an explicit Settings retry. No secret count or decrypted value is
/// part of the UI contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretRetryOutcome {
    WaitingForElectron,
    Complete,
}
/// Bring Sign-Ins from the Original App… while the native library is attached.
/// Run on a worker after fresh consent. `kernel` must own `config.native_profile`.
/// Locators go through its actor; this never creates a competing LibraryWriter.
/// It reads fresh encrypted source and retains every old checkpoint/receipt.
pub fn retry_secret_consent_in_library(
    config: &Config,
    kernel: &pm_kernel::KernelHandle,
    access: &mut dyn SecretAccess,
    mut hook: impl FnMut(Event) -> Result<()>,
) -> Result<SecretRetryOutcome> {
    let (source, native) = validate(config)?;
    if older_electron_running(&source) {
        return Ok(SecretRetryOutcome::WaitingForElectron);
    }
    let lease = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(native.join("first-launch.lock"))?;
    lease
        .try_lock_exclusive()
        .context("first launch already running")?;
    validate_native_paths(&native)?;
    let mut state: State = disk::json(&native.join("migration.json"))?;
    ensure!(
        state.version == 1 && state.bundle_id == BETA_BUNDLE_ID && state.source == source,
        "profile migration identity mismatch"
    );
    ensure!(
        state.completed.contains(&Step::Secrets),
        "finish first launch before retrying sign-ins from Settings"
    );
    let profile = secrets::capture_retry(&source, &native)?;
    let payloads = secrets::inventory(&profile)?;
    let pending: Vec<_> = payloads
        .into_iter()
        .filter(|p| {
            !state.imported_secrets.contains(&format!(
                "{}:{}",
                p.id,
                blake3::hash(&p.ciphertext).to_hex()
            ))
        })
        .collect();
    if !pending.is_empty() {
        state.secrets = SecretStep::AccessStarted;
        publish(&native, &state)?;
        hook(Event::Started(Step::Secrets))?;
        let password = access.legacy_password().context(KeychainDenied)?;
        for payload in pending {
            let version = blake3::hash(&payload.ciphertext).to_hex().to_string();
            let id = format!("{}:{version}", payload.id);
            let plain = secrets::decrypt_mac(&password, &payload.ciphertext)?;
            access.put_native(&id, &plain)?;
            let locator = pm_kernel::profile::SecretLocator {
                id: payload.id,
                version,
                service: format!("{BETA_BUNDLE_ID} migration secrets"),
                account: blake3::hash(id.as_bytes()).to_hex().to_string(),
            };
            kernel
                .profile(pm_kernel::profile::ProfileCall::RegisterSecret(locator))
                .wait()
                .context("native kernel stopped during secret registration")??;
            state.imported_secrets.insert(id);
            publish(&native, &state)?;
        }
    }
    state.secrets = SecretStep::Complete;
    finish(&native, &mut state, Step::Secrets, &mut hook)?;
    Ok(SecretRetryOutcome::Complete)
}

fn empty_state(source: PathBuf) -> State {
    State {
        version: 1,
        bundle_id: BETA_BUNDLE_ID.into(),
        source,
        checkpoint_hash: None,
        availability_hash: None,
        completed: BTreeSet::new(),
        imported_projects: BTreeSet::new(),
        imported_keys: BTreeSet::new(),
        imported_files: BTreeSet::new(),
        history_refusals: BTreeSet::new(),
        missing_projects: BTreeSet::new(),
        secrets: SecretStep::NotStarted,
        imported_secrets: BTreeSet::new(),
        receipts: Default::default(),
        delta_base: None,
        extensions_imported: false,
        extension_receipts: Default::default(),
        extension_provenance: Default::default(),
        conflicts: BTreeSet::new(),
        source_stamp: None,
        latest_pass: None,
        latest_pass_base: None,
        folder_access: None,
        folder_outcomes: Default::default(),
    }
}
