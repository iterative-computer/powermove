//! Installing a release from the Store. With a host-pinned publisher key the
//! native installer accepts a release only with that key's signature over its
//! exact file inventory; see docs/native/store-host.md for what the server
//! has to publish. While the Store signs nothing, a release is installed as
//! the shipped app installs one: read from the Store origin only, its archive
//! must hash to the registry's record and its files to the record's git tree.
//! Either way it must name the extension, release and version the person
//! chose, and an update must be newer than the one installed.
use crate::{
    KernelStoreAdapter, StoreAuthority,
    ext_write::{self, After, Commit, Version, Who},
    net,
    store_host::STORE_MARKER,
};
use pm_ext_history::{Author, Choices, History, ObjectId, Sides};
use pm_runtime_v8::{Error, Result};
use pm_store_host::{
    identity::ExtensionId,
    artifact::{ArtifactStore, FileArtifacts, SignedRelease, TrustStore, VerifiedRelease},
    install::ExtensionState,
    permission::Permission,
};
use serde_json::json;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

/// The one release version rule (the registry's), compared as numbers.
pub use pm_store_host::identity::{newer, release_version};

pub use pm_environment::ORIGIN;
/// The extension API this app runs (`pm_services::store::EXTENSION_API`), named on every Store request.
pub const STORE_API: u32 = 4;
const MAX_ENVELOPE: usize = 8 * 1024 * 1024;
const MAX_ARCHIVE: usize = 64 * 1024 * 1024;

/// `(publisher, key id, Ed25519 public key)`. Empty until the Store signs
/// releases; extension or catalog input can never add to this list.
const PINNED_KEYS: &[(&str, &str, [u8; 32])] = &[];

/// Where Powermove Cloud is for a build that must never reach it: a
/// loopback port nothing listens on (every request fails as offline).
pub const OFFLINE_ORIGIN: &str = "http://127.0.0.1:9";

/// The Powermove Cloud this build talks to (the Store, the account, its
/// sessions and Aero's usage all use it). Development builds started with
/// `--dev-store-origin http://127.0.0.1:<port>/` read a fixture on this Mac.
/// Otherwise only a release build that is not a lane's reaches [`ORIGIN`]:
/// a development build and any lane-launched bundle (`PM_NATIVE_NO_ORIGINAL`,
/// which every lane launch sets) get [`OFFLINE_ORIGIN`], so testing never
/// touches the real cloud (owner, 2026-11-25). A build that may use a local
/// development stack (debug, or the Sandbox's `dev-cloud-origin` feature)
/// started with `PM_CLOUD_ORIGIN=http://127.0.0.1:<port>` runs its account,
/// billing and Aero there; a shipped release never reads it.
pub fn origin() -> &'static str {
    choose_origin(
        dev().map(|dev| dev.origin).or_else(local_cloud),
        cfg!(debug_assertions),
        lane_launch(),
    )
}
/// The Store is asked for nothing where its extensions have no walls to run
/// behind yet. One on this computer (a test's, a development stack's) is.
pub fn open_here(origin: &str) -> Result<()> {
    if cfg!(target_os = "macos") || origin.starts_with("http://127.0.0.1:") {
        return Ok(());
    }
    Err(Error::Host("The Powermove Store isn’t on Linux yet.".into()))
}
/// Whether this build may run on a local development cloud.
pub const LOCAL_CLOUD: bool = cfg!(debug_assertions) || cfg!(feature = "dev-cloud-origin");
/// The local development cloud `PM_CLOUD_ORIGIN` names, when this build may
/// use one and it is plain HTTP on this Mac with a port, nothing else.
fn local_cloud() -> Option<&'static str> {
    static LOCAL: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *LOCAL.get_or_init(|| {
        local_cloud_from(
            LOCAL_CLOUD,
            std::env::var("PM_CLOUD_ORIGIN").ok().as_deref(),
        )
        .map(|origin| &*Box::leak(origin.into_boxed_str()))
    })
}
fn local_cloud_from(allowed: bool, raw: Option<&str>) -> Option<String> {
    let url = url::Url::parse(raw.filter(|_| allowed)?).ok()?;
    (url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
        && url.port().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none())
    .then(|| url.as_str().trim_end_matches('/').to_owned())
}
/// Launched by a lane (`pm-gui` and the lane launchers set this on every
/// lane app), whatever the build.
pub fn lane_launch() -> bool {
    std::env::var_os("PM_NATIVE_NO_ORIGINAL").is_some()
}
fn choose_origin(dev: Option<&'static str>, debug: bool, lane: bool) -> &'static str {
    match dev {
        Some(origin) => origin,
        None if debug || lane => OFFLINE_ORIGIN,
        None => ORIGIN,
    }
}
/// Whether this development build reads a fixture Store (`--dev-store-origin`).
pub fn is_dev() -> bool {
    dev().is_some()
}
/// A development build's fixture Store: its loopback origin and the one test
/// key (`--dev-store-key publisher:key-id:<64 hex>`) its releases are signed
/// with. Release builds compile this away; no catalog or extension input can
/// reach it.
struct DevStore {
    origin: &'static str,
    key: Option<(String, String, [u8; 32])>,
}
fn dev() -> Option<&'static DevStore> {
    #[cfg(debug_assertions)]
    {
        static DEV: std::sync::OnceLock<Option<DevStore>> = std::sync::OnceLock::new();
        DEV.get_or_init(|| {
            let origin = std::env::var("PM_DEV_STORE_ORIGIN").ok()?;
            let url = url::Url::parse(&origin).ok()?;
            if url.scheme() != "http" || url.host_str() != Some("127.0.0.1") || url.path() != "/" {
                return None;
            }
            let key = std::env::var("PM_DEV_STORE_KEY").ok().and_then(|raw| {
                let mut parts = raw.splitn(3, ':');
                let (publisher, key, hex) = (parts.next()?, parts.next()?, parts.next()?);
                let mut bytes = [0u8; 32];
                (hex.len() == 64).then_some(())?;
                for (i, byte) in bytes.iter_mut().enumerate() {
                    *byte = u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok()?;
                }
                Some((publisher.to_owned(), key.to_owned(), bytes))
            });
            Some(DevStore {
                origin: Box::leak(origin.into_boxed_str()),
                key,
            })
        })
        .as_ref()
    }
    #[cfg(not(debug_assertions))]
    {
        None
    }
}

/// Whether this build trusts a signing key: releases must then be signed.
pub fn signed() -> bool {
    !PINNED_KEYS.is_empty() || dev().is_some_and(|dev| dev.key.is_some())
}

/// Why a release was not installed, in words a person can act on.
fn refusal(error: pm_store_host::Error) -> Error {
    use pm_store_host::Error as Store;
    Error::Host(match error {
        Store::Integrity(_) => {
            "This release's signature doesn't match its files, so it wasn't installed.".into()
        }
        Store::Invalid(_) => "This isn't a valid Store release, so it wasn't installed.".into(),
        Store::Conflict | Store::Stale => {
            "Another change to this extension happened first. Try installing again.".into()
        }
        other => {
            eprintln!("[store] install refused: {other}");
            "The release couldn't be saved on this Mac, so it wasn't installed. Try again.".into()
        }
    })
}

pub fn pinned() -> Result<TrustStore> {
    let mut trust = TrustStore::default();
    for (publisher, key, bytes) in PINNED_KEYS {
        let key_bytes = ed25519_dalek::VerifyingKey::from_bytes(bytes)
            .map_err(|_| Error::Invalid("pinned Store key"))?;
        trust
            .trust((*publisher).into(), (*key).into(), key_bytes)
            .map_err(|e| Error::Host(format!("{e:?}")))?;
    }
    if let Some((publisher, key, bytes)) = dev().and_then(|dev| dev.key.as_ref()) {
        let key_bytes = ed25519_dalek::VerifyingKey::from_bytes(bytes)
            .map_err(|_| Error::Invalid("development Store key"))?;
        trust
            .trust(publisher.clone(), key.clone(), key_bytes)
            .map_err(|e| Error::Host(format!("{e:?}")))?;
    }
    Ok(trust)
}

/// What a person chose on a Store page: the release and its repository, the
/// extension and version that page names for it, and the access it showed.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub release: &'a str,
    pub repo: &'a str,
    pub extension: &'a str,
    pub version: &'a str,
    /// The access the page listed for this release (manifest permission
    /// names): the downloaded release must declare exactly this. `None`:
    /// the page had none to show (its details didn't load).
    pub declared: Option<&'a [String]>,
    /// What the person allowed when they were asked (permission names),
    /// apart from what the release declares: only these are granted, and
    /// nothing installs while the release asks for anything else.
    pub approved: &'a [String],
}
/// What an install did with edits made on this Mac to the folder it replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edits {
    /// There were none (or nothing was replaced).
    None,
    /// The update kept them.
    Kept,
    /// They clashed with these files of the new release, which was installed
    /// as it is; the edited version is the one before it in History.
    Clashed(Vec<String>),
}
/// An installed release's extension, and what became of edits made here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub id: String,
    pub edits: Edits,
    /// Installed, but its History couldn't be written yet: the next launch
    /// finishes it, and until then History may not show this version.
    pub history_pending: bool,
    /// Files History leaves out (too large, links) whose paths this version
    /// ships: they stay with the folder it replaced, in the archive.
    pub set_aside: Vec<String>,
}
/// Verifies the release against the pins and the request, then installs
/// exactly its sealed files and commits it through the kernel, so discovery
/// finds it as it finds any installed extension. A valid envelope for
/// another extension, release or version, or one not newer than the release
/// installed now, is refused before anything changes.
#[cfg(test)]
pub(crate) fn install_verified(
    kernel: &dyn StoreAuthority,
    profile: &Path,
    namespace: &str,
    request: &Request,
    release: &SignedRelease,
    archive: &[u8],
    trust: &TrustStore,
) -> Result<String> {
    let verified = pm_store_host::artifact::verify(
        release,
        archive,
        trust,
        pm_store_host::artifact::Limits::default(),
    )
    .map_err(refusal)?;
    commit(None, kernel, profile, namespace, request, &verified).map(|installed| installed.id)
}
/// Installs `files` into a throwaway `profile` the way the Store installs a
/// release of them: admitted from its tree as the registry would record it
/// ([`pm_store_host::artifact::admit_tree`]), everything it asks for
/// approved, then written and committed through the kernel. What the publish
/// check runs, so a release that passes it installs. `Err`: why it wouldn't,
/// as one plain sentence.
pub fn trial(
    kernel: &dyn StoreAuthority,
    profile: &Path,
    namespace: &str,
    id: &str,
    files: &[(String, Vec<u8>)],
) -> std::result::Result<(), String> {
    use pm_store_host::artifact::{Limits, RegistryRelease};
    let wouldnt = |_| "The Store wouldn’t install it: its manifest or files aren’t valid.".to_owned();
    let couldnt = |_| "Powermove couldn’t try it in the sandbox. Try again.".to_owned();
    let files: std::collections::BTreeMap<String, Vec<u8>> = files.iter().cloned().collect();
    let tree = History::new(profile)
        .store(
            "trial",
            &profile.join("extensions").join(id),
            &files
                .iter()
                .map(|(path, data)| {
                    let file = pm_ext_history::File { data: data.clone(), executable: false };
                    (path.clone(), file)
                })
                .collect(),
        )
        .map_err(couldnt)?;
    let record = RegistryRelease {
        release_id: "trial".into(),
        extension: ExtensionId::new(id).map_err(|_| wouldnt(()))?,
        publisher: "trial".into(),
        tar_sha256: "0".repeat(64),
        tree_sha: tree.to_string(),
    };
    let verified = pm_store_host::artifact::admit_tree(&record, files, Limits::default())
        .map_err(|_| wouldnt(()))?;
    let manifest = verified.manifest();
    let asks: Vec<String> = manifest.permissions.iter().filter_map(|p| name(*p)).collect();
    let request = Request {
        release: "trial",
        repo: "trial",
        extension: id,
        version: &manifest.version,
        declared: Some(&asks),
        approved: &asks,
    };
    commit(None, kernel, profile, namespace, &request, &verified)
        .map(drop)
        .map_err(|e| match e {
            Error::Host(message) => message,
            _ => wouldnt(()),
        })
}
/// Where a verified release goes and what it replaces, once it is known to
/// be the release the person chose and allowed to replace what's there.
struct Place {
    id: String,
    root: PathBuf,
    folder_present: bool,
    current: Option<ExtensionState>,
    switching_publisher: bool,
    /// What installing it grants: what it asks for, all of it approved.
    grants: BTreeSet<Permission>,
    /// It replaces the install the shipped app made of this listing: what
    /// that saved carries on.
    continues: bool,
}
/// Refuses a release for another extension, release or version than the
/// request, one over a local extension, one not newer than the release
/// installed now (unless it is another publisher's), and one that would be
/// allowed access its page didn't show, before anything changes. Hold the
/// lock: the folder is read.
fn place(
    kernel: &dyn StoreAuthority,
    profile: &Path,
    namespace: &str,
    request: &Request,
    verified: &VerifiedRelease,
) -> Result<Place> {
    use pm_store_host::install::StoreKernel;
    let statement = verified.statement();
    if statement.release_id != request.release
        || statement.extension.as_str() != request.extension
        || verified.manifest().version != request.version
    {
        return Err(Error::Host(
            "This release isn't the one the Store page offered, so it wasn't installed.".into(),
        ));
    }
    let id = statement.extension.as_str();
    let root = profile.join("extensions");
    let target = root.join(id);
    let folder_present = fs::symlink_metadata(&target).is_ok();
    let marked = folder_present && crate::store_host::marker(&target).is_some();
    if marked {
        claim_legacy(kernel, namespace, &root, id)?;
    }
    let local_in_kernel = kernel.state().extensions.get(id).is_some_and(|entry| {
        entry.installed && entry.source.get(crate::store_kernel::SLOT).is_none()
    });
    if local_in_kernel || (folder_present && !marked) {
        return Err(Error::Host(
            "This extension is already installed locally. Delete it in Settings › Extensions before installing from the Store.".into(),
        ));
    }
    let current = KernelStoreAdapter::new(kernel)
        .load(&statement.extension)
        .map_err(refusal)?;
    let pinned_publisher = current
        .as_ref()
        .and_then(|state| {
            state
                .active
                .as_ref()
                .or_else(|| state.archives.last().map(|a| &a.release))
        })
        .map(|release| release.publisher.as_str());
    let switching_publisher = pinned_publisher.is_some_and(|p| p != statement.publisher);
    if !switching_publisher
        && folder_present
        && let Some(installed) = installed_version(&current)
        && !newer(request.version, installed)
    {
        return Err(Error::Host(format!(
            "{installed} is installed, and this release ({}) isn't newer, so it wasn't installed.",
            request.version
        )));
    }
    let grants = approvals(&current, verified, request)?;
    let continues = pinned_publisher == Some(crate::store_host::LEGACY_PUBLISHER)
        && folder_present
        && crate::store_host::marker(&target).is_some_and(|marker| {
            marker.get("publisher").is_none() && marker["repoId"] == request.repo
        });
    Ok(Place {
        id: id.to_owned(),
        root,
        folder_present,
        current,
        switching_publisher,
        grants,
        continues,
    })
}
/// Permission names as the manifest writes them (`None`: one isn't one).
fn permissions(names: &[String]) -> Option<BTreeSet<Permission>> {
    names
        .iter()
        .map(|p| serde_json::from_value(serde_json::Value::String(p.clone())).ok())
        .collect()
}
/// What installing this release grants, when the person approved all it
/// asks for (by this Mac's own record of their decisions, never the
/// folder's) and the page showed what it declares; otherwise nothing is
/// installed and the person is sent back to the page.
fn approvals(
    current: &Option<ExtensionState>,
    verified: &VerifiedRelease,
    request: &Request,
) -> Result<BTreeSet<Permission>> {
    let manifest = verified.manifest();
    if let Some(declared) = request.declared
        && permissions(declared).as_ref() != Some(&manifest.permissions)
    {
        return Err(Error::Host(
            "This version asks for other access than its Store page showed. Nothing was installed. Open its page again to review it.".into(),
        ));
    }
    let statement = verified.statement();
    let asked = pm_store_host::permission::asks(
        current.as_ref(),
        &statement.publisher,
        &statement.release_id,
        manifest,
    );
    let approved = permissions(request.approved).unwrap_or_default();
    let unasked: Vec<&str> = asked
        .difference(&approved)
        .map(|p| access(*p))
        .collect();
    if unasked.is_empty() {
        return Ok(asked);
    }
    Err(Error::Host(format!(
        "This version asks to {}, which you weren't asked about. Nothing was installed. Open its page to review the access it asks for.",
        unasked.join(" and ")
    )))
}
/// What a permission lets an extension do, in the page's words.
pub(crate) fn access(permission: Permission) -> &'static str {
    match permission {
        Permission::FullAccess => "use full access to Powermove",
        Permission::ProjectWrite => "edit your project",
        Permission::Assets => "import files",
        Permission::Network => "use the internet",
        Permission::Clipboard => "use the clipboard",
    }
}
fn installed_version(current: &Option<ExtensionState>) -> Option<&str> {
    current
        .as_ref()
        .and_then(|state| state.active.as_ref())
        .map(|active| active.manifest.version.as_str())
}
/// A folder carrying the Store marker whose kernel entry has no Store record
/// (the shipped app installed it, and its host record came first, so it
/// read as local) gets the record it lacks, as starting it would give it.
fn claim_legacy(kernel: &dyn StoreAuthority, namespace: &str, root: &Path, id: &str) -> Result<()> {
    let lacking = kernel.state().extensions.get(id).is_some_and(|entry| {
        entry.installed && entry.source.get(crate::store_kernel::SLOT).is_none()
    });
    if !lacking {
        return Ok(());
    }
    let found = crate::discovery::scan(&[root.to_owned()])
        .into_iter()
        .find(|found| found.id == id && found.store.is_some())
        .ok_or_else(|| Error::Host("This Store extension's folder can't be read.".into()))?;
    let marker = found.store.clone().unwrap_or_default();
    crate::store_host::adopt_folder(kernel, namespace, &found, "", &marker)
}
/// Every Store install on this Mac whose kernel entry lacks its Store
/// record gets it (enabled or not, trusted or not, healthy or not), so it
/// can update. Run on launch, before extensions start.
pub fn claim_legacy_installs(kernel: &dyn StoreAuthority, profile: &Path, namespace: &str) {
    let root = profile.join("extensions");
    for found in crate::discovery::scan(&[root.clone()]) {
        if found.store.is_some() {
            let _ = claim_legacy(kernel, namespace, &root, &found.id);
        }
    }
}
/// Commits the release in the kernel's Store record. An update replaces the
/// release this app installed before, at its revision. Switching to another
/// publisher's extension sharing the same manifest id (for example, between
/// a fork and its upstream) uses replace_publisher so the previous
/// publisher's permissions are cleared.
fn admit(
    kernel: &dyn StoreAuthority,
    namespace: &str,
    verified: &VerifiedRelease,
    place: &Place,
    artifacts: &mut impl ArtifactStore,
) -> Result<()> {
    let mut adapter = Granting {
        kernel: KernelStoreAdapter::new(kernel).continuing(place.continues),
        release: &verified.statement().release_id,
        grants: &place.grants,
    };
    let expected = place.current.as_ref().map(|state| state.revision);
    if place.switching_publisher {
        pm_store_host::install::replace_publisher(
            &mut adapter,
            artifacts,
            namespace,
            verified,
            expected,
        )
    } else {
        pm_store_host::install::install(&mut adapter, artifacts, namespace, verified, expected)
    }
    .map_err(refusal)
    .map(drop)
}
/// The kernel's Store record, with the person's approvals for `release`
/// written into the same write that activates it: activation and consent
/// count together or not at all, so no crash leaves one without the other.
struct Granting<'a> {
    kernel: KernelStoreAdapter<'a>,
    release: &'a str,
    grants: &'a BTreeSet<Permission>,
}
impl pm_store_host::install::StoreKernel for Granting<'_> {
    fn load(&self, id: &ExtensionId) -> pm_store_host::Result<Option<ExtensionState>> {
        self.kernel.load(id)
    }
    fn compare_exchange(
        &mut self,
        id: &ExtensionId,
        expected: Option<u64>,
        next: &ExtensionState,
    ) -> pm_store_host::Result<()> {
        let mut next = next.clone();
        if next
            .active
            .as_ref()
            .is_some_and(|active| active.release_id == self.release)
        {
            pm_store_host::permission::grant(&mut next, self.grants);
        }
        self.kernel.compare_exchange(id, expected, &next)
    }
}
/// Whether this folder's Store release runs with full access: the folder
/// is the release this Mac admitted (its marker names it and its
/// publisher), both its manifest and the admitted one ask for full access,
/// and the person allowed it for exactly that release.
pub fn full_access(kernel: &dyn StoreAuthority, found: &crate::discovery::Discovered) -> bool {
    use pm_store_host::install::StoreKernel;
    let (Some(marker), Ok(manifest)) = (&found.store, &found.manifest) else {
        return false;
    };
    let Ok(id) = ExtensionId::new(found.id.clone()) else {
        return false;
    };
    let declares = manifest["permissions"]
        .as_array()
        .is_some_and(|p| p.iter().any(|p| p == "full-access"));
    let Ok(Some(state)) = KernelStoreAdapter::new(kernel).load(&id) else {
        return false;
    };
    let Some(active) = &state.active else {
        return false;
    };
    declares
        && crate::discovery::project_origin(&found.directory).is_none()
        && marker["releaseId"] == active.release_id.as_str()
        && marker["publisher"]
            .as_str()
            .is_none_or(|publisher| publisher == active.publisher)
        && pm_store_host::permission::full_access(&state)
}
/// The access the person already decided on (allowed or denied) for the
/// Store release this folder is, by the kernel's record of it: what an
/// update by the same publisher won't ask about again. Full access is never
/// among them (each release that wants it asks). `None`: the kernel has no
/// record of this folder's release.
pub fn decided(kernel: &dyn StoreAuthority, found: &crate::discovery::Discovered) -> Option<Vec<String>> {
    use pm_store_host::install::StoreKernel;
    let marker = found.store.as_ref()?;
    let id = ExtensionId::new(found.id.clone()).ok()?;
    let state = KernelStoreAdapter::new(kernel).load(&id).ok()??;
    let active = state.active.as_ref()?;
    (marker["releaseId"] == active.release_id.as_str()).then(|| {
        state
            .permissions
            .iter()
            .filter(|(p, d)| **p != Permission::FullAccess && d.publisher == active.publisher)
            .filter_map(|(p, _)| serde_json::to_value(p).ok()?.as_str().map(str::to_owned))
            .collect()
    })
}
/// The version of the Store release a folder was installed as: what an
/// update merges against and Updates offers to update from. The folder's
/// own manifest can name another (a restored version, or a fork published
/// at its own version keeps the release's working copy).
pub fn installed_release_version(kernel: &dyn StoreAuthority, found: &crate::discovery::Discovered) -> Option<String> {
    use pm_store_host::install::StoreKernel;
    let marker = found.store.as_ref()?;
    let id = ExtensionId::new(found.id.clone()).ok()?;
    let state = KernelStoreAdapter::new(kernel).load(&id).ok()??;
    let active = state.active.as_ref()?;
    (marker["releaseId"] == active.release_id.as_str()).then(|| active.manifest.version.clone())
}
/// What files declaring `manifest` (a manifest.json's bytes), restored in
/// place of Store install `id`, would ask the person: the access they
/// declare that its publisher has no decision on. Full access isn't among
/// them: other files ask for it as a release does. Empty for an extension
/// the Store didn't install.
pub fn restore_asks(kernel: &dyn StoreAuthority, id: &str, manifest: &[u8]) -> Vec<String> {
    parsed(manifest)
        .and_then(|manifest| asked(kernel, id, &manifest))
        .map(|(_, asks)| asks.iter().filter_map(|p| name(*p)).collect())
        .unwrap_or_default()
}
/// The person allowed `approved` (permission names) for files declaring
/// `manifest` restored in place of Store install `id`: what they asked
/// that the person allowed is allowed for its publisher.
pub fn allow_restored(
    kernel: &dyn StoreAuthority,
    id: &str,
    manifest: &[u8],
    approved: &[String],
) -> Result<()> {
    match parsed(manifest) {
        Some(manifest) => allow(kernel, id, &manifest, approved),
        None => Ok(()),
    }
}
/// The access the files in Store install `found`'s folder declare that its
/// publisher has no decision on (permission names): what it waits on the
/// person's OK for before it starts. Empty when they ask nothing new, or
/// the Store didn't install it.
pub fn waiting(kernel: &dyn StoreAuthority, found: &crate::discovery::Discovered) -> Vec<String> {
    let (Some(_), Ok(manifest)) = (&found.store, &found.manifest) else {
        return Vec::new();
    };
    asked(kernel, &found.id, manifest)
        .map(|(_, asks)| asks.iter().filter_map(|p| name(*p)).collect())
        .unwrap_or_default()
}
/// The person allowed `approved` (permission names) of what Store install
/// `id`'s files wait on ([`waiting`]).
pub fn allow_waiting(
    kernel: &dyn StoreAuthority,
    profile: &Path,
    id: &str,
    approved: &[String],
) -> Result<()> {
    let folder = profile.join("extensions").join(id);
    let found = crate::discovery::scan(&[profile.join("extensions")])
        .into_iter()
        .find(|found| found.id == id && found.directory == folder && found.store.is_some())
        .ok_or_else(|| Error::Host("This extension changed since you looked at it. Try again.".into()))?;
    let manifest = found
        .manifest
        .map_err(|_| Error::Host("This extension’s manifest can’t be read.".into()))?;
    allow(kernel, id, &manifest, approved)
}
/// What the person allowed of what files declaring `manifest` ask of
/// Store install `id` is allowed for its publisher.
fn allow(kernel: &dyn StoreAuthority, id: &str, manifest: &serde_json::Value, approved: &[String]) -> Result<()> {
    use pm_store_host::install::StoreKernel;
    let Some((mut state, asks)) = asked(kernel, id, manifest) else {
        return Ok(());
    };
    let approved = permissions(approved).unwrap_or_default();
    let publisher = state.active.as_ref().map(|a| a.publisher.clone()).unwrap_or_default();
    for permission in asks.intersection(&approved) {
        state.permissions.insert(
            *permission,
            pm_store_host::permission::PermissionDecision {
                publisher: publisher.clone(),
                decision: pm_store_host::permission::Decision::Allow,
                release: None,
            },
        );
    }
    let expected = state.revision;
    state.revision += 1;
    let extension = ExtensionId::new(id).map_err(|_| Error::Invalid("extension id"))?;
    KernelStoreAdapter::new(kernel)
        .compare_exchange(&extension, Some(expected), &state)
        .map_err(refusal)
}
/// A manifest.json's bytes, parsed as discovery parses them.
fn parsed(manifest: &[u8]) -> Option<serde_json::Value> {
    crate::manifest::parse(&serde_json::from_slice(manifest).ok()?).ok()
}
/// Store install `id`'s record and what files declaring `manifest` (as
/// [`parsed`]) would ask of it.
fn asked(
    kernel: &dyn StoreAuthority,
    id: &str,
    manifest: &serde_json::Value,
) -> Option<(ExtensionState, BTreeSet<Permission>)> {
    use pm_store_host::install::StoreKernel;
    let manifest: pm_store_host::permission::Manifest =
        serde_json::from_value(manifest.clone()).ok()?;
    let state = KernelStoreAdapter::new(kernel).load(&ExtensionId::new(id).ok()?).ok()??;
    let active = state.active.as_ref()?;
    let asks = pm_store_host::permission::asks(Some(&state), &active.publisher, &active.generation(), &manifest);
    let asks = asks.into_iter().filter(|p| *p != Permission::FullAccess).collect();
    Some((state, asks))
}
fn name(permission: Permission) -> Option<String> {
    serde_json::to_value(permission).ok()?.as_str().map(str::to_owned)
}
/// Who published Store install `id` (its active release), and whether
/// every release this Mac recorded for it is theirs. `None`: the Store
/// didn't install it, or it isn't installed now.
pub fn publisher_of(kernel: &dyn StoreAuthority, id: &str) -> Option<(String, bool)> {
    use pm_store_host::install::StoreKernel;
    let state = KernelStoreAdapter::new(kernel).load(&ExtensionId::new(id).ok()?).ok()??;
    let publisher = state.active.as_ref()?.publisher.clone();
    let sole = state.archives.iter().all(|archived| archived.release.publisher == publisher);
    Some((publisher, sole))
}
/// The person gives full access to the Store release `release` installed
/// as `id`, the one the Installed row showed them. Refused when the folder
/// or the admitted release is another by now, or it doesn't ask for it.
pub fn allow_full_access(
    kernel: &dyn StoreAuthority,
    profile: &Path,
    namespace: &str,
    id: &str,
    release: &str,
) -> Result<()> {
    use pm_store_host::install::StoreKernel;
    if !crate::manifest::extension_id(id) {
        return Err(Error::Invalid("extension id"));
    }
    let history = History::new(profile);
    let _held = locked(&history, kernel, id)?;
    let changed =
        || Error::Host("This extension changed since you looked at it. Try again.".into());
    let folder = profile.join("extensions").join(id);
    let found = crate::discovery::scan(&[profile.join("extensions")])
        .into_iter()
        .find(|found| found.id == id && found.directory == folder)
        .ok_or_else(changed)?;
    let marker = found.store.clone().ok_or_else(changed)?;
    let extension = ExtensionId::new(id).map_err(|_| Error::Invalid("extension id"))?;
    let mut adapter = KernelStoreAdapter::new(kernel);
    // An install the shipped app made has no Store record until it first
    // starts: it gets the one starting it would give it.
    if !matches!(adapter.load(&extension), Ok(Some(ref state)) if state.active.is_some()) {
        crate::store_host::adopt_folder(kernel, namespace, &found, "", &marker)?;
    }
    let mut state = adapter.load(&extension).map_err(refusal)?.ok_or_else(changed)?;
    let active = state.active.as_ref().ok_or_else(changed)?;
    let asks = active.effective().permissions.contains(&Permission::FullAccess);
    if marker["releaseId"] != release || active.release_id != release || !asks {
        return Err(changed());
    }
    let expected = state.revision;
    pm_store_host::permission::grant(&mut state, &BTreeSet::from([Permission::FullAccess]));
    state.revision = expected + 1;
    adapter
        .compare_exchange(&extension, Some(expected), &state)
        .map_err(refusal)?;
    if !full_access(kernel, &found) {
        return Err(changed());
    }
    Ok(())
}
/// A release that arrived as git objects is kept as them, in its extension's
/// history: they are stored there before the kernel is asked.
struct InHistory;
impl ArtifactStore for InHistory {
    fn preserve(&mut self, _: &VerifiedRelease) -> pm_store_host::Result<()> {
        Ok(())
    }
}
fn write_marker(staging: &Path, repo: &str, release: &str, publisher: &str) -> std::io::Result<()> {
    fs::write(
        staging.join(STORE_MARKER),
        json!({"repoId":repo,"releaseId":release,"publisher":publisher}).to_string(),
    )
}
/// The Store couldn't be reached (the transport's own words, a timeout):
/// said the way every Store page says it. Limits keep their own reason.
fn unreachable_store(error: Error) -> Error {
    match error {
        Error::Host(_) => {
            Error::Host("Can’t reach the Store. Check your connection and try again.".into())
        }
        other => other,
    }
}
fn host(error: impl std::fmt::Display) -> Error {
    ext_write::unchanged(error)
}
fn failed(error: pm_ext_history::Error) -> Error {
    Error::Host(error.0)
}
/// A failure as the sentence a person reads: the Store's own sentence, or
/// `otherwise` for anything else, whose details go to the log.
pub fn said(error: Error, otherwise: &str) -> String {
    match error {
        Error::Host(message) => message,
        other => {
            eprintln!("[store] {other:?}");
            otherwise.into()
        }
    }
}
/// The profile's history and its lock, held for a whole write, with any
/// write to `id` a crash cut off settled first (so a retry starts clean).
fn locked<'a>(
    history: &'a History,
    kernel: &dyn StoreAuthority,
    id: &str,
) -> Result<pm_ext_history::Lock> {
    let held = history.lock().map_err(failed)?;
    let _ = crate::ext_write::recover(history, &held, Some(kernel), Some(id));
    Ok(held)
}
/// Before an update replaces the folder, edits made on this Mac become a
/// version of their own. When that fails, nothing is updated: the edits
/// would have no version to come back to.
fn record_edits(history: &History, key: &str, folder: &Path) -> Result<()> {
    history
        .record(key, folder, &Author::person(None), "Edited on this Mac")
        .map(drop)
        .map_err(|_| {
            Error::Host(
                "Your edits couldn't be saved to History first, so nothing was changed. Try again.".into(),
            )
        })
}
/// Installs a verified release from its files (a signed release, or the
/// archive while the Store can't send git objects). Its files become a
/// version in History, after the release the folder came from, and from
/// there it installs as a release that came as git objects does: edits
/// merge with it, or stay one version back when they clash.
fn commit(
    origin: Option<&'static str>,
    kernel: &dyn StoreAuthority,
    profile: &Path,
    namespace: &str,
    request: &Request,
    verified: &VerifiedRelease,
) -> Result<Installed> {
    let history = History::new(profile);
    let statement = verified.statement();
    let held = locked(&history, kernel, statement.extension.as_str())?;
    let place = place(kernel, profile, namespace, request, verified)?;
    let mut artifacts = FileArtifacts::new(profile.join("store-artifacts")).map_err(refusal)?;
    let key = pm_ext_history::store_key(request.repo, &place.id);
    let target = place.root.join(&place.id);
    let files: pm_ext_history::Files = statement
        .files
        .keys()
        .map(|path| {
            let data = verified.file(path).unwrap_or_default().to_vec();
            let file = pm_ext_history::File {
                data,
                executable: false,
            };
            (path.clone(), file)
        })
        .collect();
    let tree = history.store(&key, &target, &files).map_err(failed)?;
    // After the release the folder came from, when History has it.
    let before = installed_version(&place.current)
        .filter(|_| !place.switching_publisher)
        .and_then(|version| history.release(&key, version).ok().flatten());
    let release = history
        .commit_aside(
            &key,
            &target,
            tree,
            before.as_slice(),
            &Author::store(),
            &trailers(
                &format!("Release {} from the Store", request.version),
                request,
            ),
        )
        .map_err(failed)?;
    history
        .set_release_here(&key, request.version, release)
        .map_err(failed)?;
    install_commit(
        origin,
        kernel,
        profile,
        namespace,
        request,
        verified,
        Arrived {
            history: &history,
            held: &held,
            place,
            commit: release,
            tree,
            stores: false,
        },
        &mut artifacts,
    )
}
/// A history message naming the release and version it came with.
fn trailers(summary: &str, request: &Request) -> String {
    format!(
        "{summary}\n\nRelease: {}\nVersion: {}\n",
        request.release, request.version
    )
}
/// How an update meets edits made on this Mac.
enum Plan {
    /// No edits: the release as it is.
    Release,
    /// The edits merged with the release into this tree.
    Kept(ObjectId),
    /// These files clashed: the release as it is.
    Clashed(Vec<String>),
}
/// Installs a release that arrived as git objects. Its commit joins the
/// extension's history (as the Store's newest release and as its version's
/// tag) and the folder is written from it. A first install makes the release
/// the newest version. An update without edits made here moves on to the
/// new release; with edits, they merge with it against the release they were
/// made to, and when they clash the release is installed as it is and the
/// edited version stays one step back in History. The folder is staged,
/// swapped in, committed by the kernel and then named in History, under the
/// lock, journaled: a crash anywhere finishes or undoes it on launch.
fn commit_git(
    origin: &'static str,
    kernel: &dyn StoreAuthority,
    profile: &Path,
    namespace: &str,
    request: &Request,
    verified: &VerifiedRelease,
    release: &pm_ext_history::Release,
) -> Result<Installed> {
    let history = History::new(profile);
    let held = locked(&history, kernel, verified.statement().extension.as_str())?;
    let place = place(kernel, profile, namespace, request, verified)?;
    let key = pm_ext_history::store_key(request.repo, &place.id);
    history
        .import_release(&held, &key, release)
        .map_err(failed)?;
    let arrived = Arrived {
        history: &history,
        held: &held,
        place,
        commit: release.imported.commit,
        tree: release.imported.tree,
        stores: true,
    };
    install_commit(
        Some(origin),
        kernel,
        profile,
        namespace,
        request,
        verified,
        arrived,
        &mut InHistory,
    )
}
/// A release in History, ready to install: the commit and tree it is, and
/// whether that commit is the Store's own (it came as git objects) rather
/// than one made here from its files.
struct Arrived<'a> {
    history: &'a History,
    held: &'a pm_ext_history::Lock,
    place: Place,
    commit: ObjectId,
    tree: ObjectId,
    stores: bool,
}
/// Installs a release that is a commit in History. A first install makes
/// it the newest version. An update without edits made here moves on to
/// it; with edits, they merge with it against the release they were made
/// to, and when they clash the release is installed as it is and the edited
/// version stays one step back in History. The folder is staged, swapped
/// in, committed by the kernel and then named in History, under the lock,
/// journaled: a crash anywhere finishes or undoes it on launch.
#[allow(clippy::too_many_arguments)]
fn install_commit(
    origin: Option<&'static str>,
    kernel: &dyn StoreAuthority,
    profile: &Path,
    namespace: &str,
    request: &Request,
    verified: &VerifiedRelease,
    arrived: Arrived,
    artifacts: &mut impl ArtifactStore,
) -> Result<Installed> {
    let Arrived {
        history,
        held,
        place,
        commit: new,
        tree: new_tree,
        stores,
    } = arrived;
    let id = place.id.clone();
    let target = place.root.join(&id);
    let key = pm_ext_history::store_key(request.repo, &id);
    // An update merges against the release the folder came from, under the
    // same listing; another listing's release starts over.
    let updating = place.folder_present && pm_ext_history::key(&target, &id) == key;
    let installed = installed_version(&place.current).filter(|_| !place.switching_publisher);
    if let Some(origin) = origin
        && updating
        && installed.is_some_and(|version| history.tag(&key, version).ok().flatten().is_none())
    {
        // The release the folder came from isn't in History yet (installed
        // before installs came through Git, or from the archive): linked
        // first, so the merge starts from it.
        let _ = pm_ext_history::quietly(|| link_held(origin, profile, &id, None, held));
    }
    // A save that lands between recording the edits and the swap is kept:
    // the folder goes back, and the update starts over with it recorded.
    let mut tries = 0;
    loop {
        tries += 1;
        match install_once(
            kernel, namespace, request, verified, history, held, &place, new, new_tree, stores,
            installed, updating, artifacts,
        ) {
            Err(Error::Host(message)) if message == SAVED_MEANWHILE && tries < 3 => continue,
            Err(Error::Host(message)) if message == SAVED_MEANWHILE => {
                return Err(Error::Host(
                    "The extension kept changing while it was being updated. Try again.".into(),
                ));
            }
            done => return done,
        }
    }
}
/// Whether `tree` is exactly the files of the release the kernel recorded
/// for `place` (each by its SHA-256), apart from History.
fn is_installed_release(place: &Place, history: &History, key: &str, tree: ObjectId) -> bool {
    use sha2::{Digest, Sha256};
    let Some(active) = place.current.as_ref().and_then(|state| state.active.as_ref()) else {
        return false;
    };
    let seals = &active.proof.statement.files;
    let Ok(files) = history.files(key, tree) else {
        return false;
    };
    !seals.is_empty()
        && files.len() == seals.len()
        && files.iter().all(|(path, file)| {
            seals.get(path).is_some_and(|seal| {
                let digest = Sha256::digest(&file.data);
                seal.sha256 == digest.iter().map(|b| format!("{b:02x}")).collect::<String>()
            })
        })
}
/// The files that differ between two trees of history `key`.
fn changed(history: &History, key: &str, a: ObjectId, b: ObjectId) -> Vec<String> {
    let (Ok(a), Ok(b)) = (history.files(key, a), history.files(key, b)) else {
        return vec![];
    };
    let paths: BTreeSet<&String> = a
        .keys()
        .chain(b.keys())
        .filter(|path| a.get(*path).map(|f| &f.data) != b.get(*path).map(|f| &f.data))
        .collect();
    paths.into_iter().cloned().collect()
}
/// What a test does between staging an install and swapping it in (once).
#[cfg(test)]
pub(crate) mod between {
    type Step = Box<dyn FnOnce()>;
    thread_local!(static STEP: std::cell::RefCell<Option<Step>> = const { std::cell::RefCell::new(None) });
    pub fn set(step: impl FnOnce() + 'static) {
        STEP.with(|s| *s.borrow_mut() = Some(Box::new(step)));
    }
    pub(super) fn run() {
        if let Some(step) = STEP.with(|s| s.borrow_mut().take()) {
            step();
        }
    }
}
/// The folder was saved while it was being replaced.
const SAVED_MEANWHILE: &str = "The extension was saved while it was being updated.";
#[allow(clippy::too_many_arguments)]
fn install_once(
    kernel: &dyn StoreAuthority,
    namespace: &str,
    request: &Request,
    verified: &VerifiedRelease,
    history: &History,
    held: &pm_ext_history::Lock,
    place: &Place,
    new: ObjectId,
    new_tree: ObjectId,
    stores: bool,
    installed: Option<&str>,
    updating: bool,
    artifacts: &mut impl ArtifactStore,
) -> Result<Installed> {
    let id = place.id.clone();
    let target = place.root.join(&id);
    let key = pm_ext_history::store_key(request.repo, &id);
    let edited_key = pm_ext_history::key(&target, &id);
    if place.folder_present {
        record_edits(history, &edited_key, &target)?;
    }
    let recorded = history.head(&edited_key).ok().flatten().map(|v| v.tree);
    let main = history.head(&key).map_err(failed)?.map(|v| (v.id, v.tree));
    let plan = match main {
        // Edits merge against exactly the release the folder was installed
        // as, never another version's tree.
        Some((main, tree)) if updating && tree != new_tree => {
            match installed.and_then(|version| history.release(&key, version).ok().flatten()) {
                Some(base) if history.version(&key, base).is_ok_and(|base| base.tree == tree) => {
                    Plan::Release
                }
                Some(base) => {
                    let merge = history
                        .merge(&key, Some(base), main, new, Sides::Release, &Choices::new())
                        .map_err(failed)?;
                    match merge.tree {
                        Some(merged) if merged != new_tree => Plan::Kept(merged),
                        Some(_) => Plan::Release,
                        None => Plan::Clashed(merge.clashes.into_iter().map(|c| c.path).collect()),
                    }
                }
                // That release isn't in History: the kernel's record of its
                // files says whether the folder is still it. If not, the
                // merge is declined and the edits stay a version back.
                None if is_installed_release(place, history, &key, tree) => Plan::Release,
                None => Plan::Clashed(changed(history, &key, tree, new_tree)),
            }
        }
        _ => Plan::Release,
    };
    let tree = match &plan {
        Plan::Kept(merged) => *merged,
        _ => new_tree,
    };
    let publisher = &verified.statement().publisher;
    let set_aside = std::cell::RefCell::new(Vec::new());
    let fill = |staging: &Path| -> std::io::Result<()> {
        history
            .write_tree(&key, tree, staging)
            .map_err(|e| std::io::Error::other(e.0))?;
        if place.folder_present {
            *set_aside.borrow_mut() = pm_ext_history::carry_untracked(&target, staging)
                .map_err(|e| std::io::Error::other(e.0))?;
        }
        write_marker(staging, request.repo, request.release, publisher)
    };
    let version = request.version;
    let summary = match &plan {
        Plan::Release => format!("Installed {version} from the Store"),
        Plan::Kept(_) => format!("Updated to {version}, kept your edits"),
        Plan::Clashed(files) => format!(
            "Updated to {version}; your edits to {} are in the version before",
            files.join(", ")
        ),
    };
    let from = main.map(|(main, _)| main);
    let after = After {
        key: key.clone(),
        // The release's version and the Store's newest release, when this
        // is the Store's own commit.
        tag: stores.then(|| (version.to_owned(), new)),
        remote: stores.then_some(new),
        builtin: None,
        version: Some(Version::Release {
            commit: new,
            tree,
            parents: from.into_iter().chain([new]).collect(),
            from,
            who: Who::Store,
            message: trailers(&summary, request),
        }),
    };
    let write = ext_write::stage(
        history,
        held,
        &place.root,
        &id,
        Commit::Release(request.release.to_owned()),
        Some(&fill),
        Some(after),
    )
    .map_err(host)?;
    #[cfg(test)]
    between::run();
    let finished = write.complete(held, |replaced| {
        // The folder replaced must be the one just recorded.
        let now = replaced
            .and_then(|folder| pm_ext_history::read_folder(folder).ok())
            .and_then(|files| history.store(&edited_key, &target, &files).ok());
        if place.folder_present && now != recorded {
            return Err(Error::Host(SAVED_MEANWHILE.into()));
        }
        admit(kernel, namespace, verified, place, artifacts)
    })?;
    Ok(Installed {
        id,
        history_pending: finished == ext_write::Finished::HistoryPending,
        set_aside: set_aside.into_inner(),
        edits: match plan {
            Plan::Release => Edits::None,
            Plan::Kept(_) => Edits::Kept,
            Plan::Clashed(files) => Edits::Clashed(files),
        },
    })
}

/// Uninstalls a Store extension: its folder moves to the archive (with its
/// files and any edits), and a release this app installed is archived in the
/// kernel's Store record too, keeping its identity, decisions and values.
/// Only Store installs (folders with the marker) can be removed this way.
pub fn uninstall(kernel: &dyn StoreAuthority, profile: &Path, id: &str) -> Result<()> {
    if !crate::manifest::extension_id(id) {
        return Err(Error::Invalid("extension id"));
    }
    let history = History::new(profile);
    let held = locked(&history, kernel, id)?;
    uninstall_held(kernel, &profile.join("extensions"), id, &history, &held)
}
fn uninstall_held(
    kernel: &dyn StoreAuthority,
    root: &Path,
    id: &str,
    history: &History,
    held: &pm_ext_history::Lock,
) -> Result<()> {
    let folder = root.join(id);
    if crate::store_host::marker(&folder).is_none() {
        return Err(Error::Host(
            "Only extensions installed from the Store can be uninstalled here.".into(),
        ));
    }
    let extension = pm_store_host::identity::ExtensionId::new(id)
        .map_err(|_| Error::Invalid("extension id"))?;
    // The last saves are a version before it goes.
    record_edits(history, &pm_ext_history::key(&folder, id), &folder)?;
    use pm_store_host::install::StoreKernel;
    let active = KernelStoreAdapter::new(kernel)
        .load(&extension)
        .ok()
        .flatten()
        .filter(|state| state.active.is_some());
    let write = ext_write::stage(
        history,
        held,
        root,
        id,
        if active.is_some() {
            Commit::Removed
        } else {
            Commit::Swap
        },
        None,
        Some(deleted(&folder, id)),
    )
    .map_err(host)?;
    write.complete(held, |_| match &active {
        Some(state) => {
            pm_store_host::install::uninstall(
                &mut KernelStoreAdapter::new(kernel),
                &extension,
                state.revision,
            )
            .map_err(refusal)?;
            Ok(())
        }
        None => Ok(()),
    })
    .map(drop)
}
/// The history a deletion ends with: the extension is gone.
fn deleted(folder: &Path, id: &str) -> After {
    After {
        key: pm_ext_history::key(folder, id),
        version: Some(Version::Folder {
            who: Who::Person,
            message: "Deleted".into(),
            always: false,
        }),
        ..After::default()
    }
}

/// Settings › Extensions › Delete…: a Store install is uninstalled as the
/// Store does; any other extension folder moves to the archive with its files
/// (manifest, source, fork provenance). Saved values stay in the profile. It
/// goes from whichever of the Library's folders have it: one left in the other
/// would load in its place.
pub fn archive(kernel: &dyn StoreAuthority, profile: &Path, id: &str) -> Result<()> {
    if !crate::manifest::extension_id(id) {
        return Err(Error::Invalid("extension id"));
    }
    let history = History::new(profile);
    let held = locked(&history, kernel, id)?;
    let mut roots = pm_ext_history::registry::LIBRARY.map(|root| profile.join(root)).to_vec();
    roots.retain(|root| fs::symlink_metadata(root.join(id)).is_ok());
    // The one that loads is the last.
    let Some((root, under)) = roots.split_last() else {
        return Err(Error::Host("That extension isn’t on this Mac.".into()));
    };
    let folder = root.join(id);
    if crate::store_host::marker(&folder).is_some() {
        return uninstall_held(kernel, root, id, &history, &held);
    }
    record_edits(&history, &pm_ext_history::key(&folder, id), &folder)?;
    let goes = |root: &Path, after| {
        let write = ext_write::stage(&history, &held, root, id, Commit::Swap, None, after).map_err(host)?;
        write.complete(&held, |_| Ok(())).map(drop)
    };
    for root in under {
        goes(root, None)?;
    }
    goes(root, Some(deleted(&folder, id)))
}

/// Where releases come from and the keys that may sign them.
pub struct Source {
    pub origin: &'static str,
    pub trust: TrustStore,
    /// Releases must carry a trusted signature ([`signed`]); otherwise they
    /// are admitted by the registry's hashes, as the shipped app does.
    pub signed: bool,
}
/// This build's Store and pins.
pub fn source() -> Result<Option<Source>> {
    Ok(Some(Source {
        origin: origin(),
        trust: pinned()?,
        signed: signed(),
    }))
}

/// Downloads the chosen release from `source`, verifies it against its pins
/// or the registry and the request, and installs.
pub fn install_from(
    source: &Source,
    kernel: &dyn StoreAuthority,
    profile: &Path,
    namespace: &str,
    request: &Request,
) -> Result<Installed> {
    let release_id = request.release;
    if !uuid(release_id) {
        return Err(Error::Invalid("Store release id"));
    }
    let (origin, trust) = (source.origin, &source.trust);
    open_here(origin)?;
    let base = origin.trim_end_matches('/');
    if !source.signed {
        return install_registered(origin, kernel, profile, namespace, request);
    }
    let envelope = net::get_within(
        origin,
        &format!("{base}/v1/store/releases/{release_id}/signature?api={STORE_API}"),
        MAX_ENVELOPE,
        30,
    ).map_err(unreachable_store)?;
    if envelope.status != 200 {
        return Err(Error::Host(
            "This release has no signed envelope, so it can't be verified.".into(),
        ));
    }
    let signed: SignedRelease = serde_json::from_slice(&envelope.body)
        .map_err(|_| Error::Invalid("Store signed envelope"))?;
    let archive = fetch_archive(origin, release_id)?;
    let verified = pm_store_host::artifact::verify(
        &signed,
        &archive,
        trust,
        pm_store_host::artifact::Limits::default(),
    )
    .map_err(refusal)?;
    commit(Some(origin), kernel, profile, namespace, request, &verified)
}
/// Installs exactly `release` of `extension`, which someone else has: nobody
/// was asked here, so it is granted nothing.
pub fn install_release(
    source: &Source,
    kernel: &dyn StoreAuthority,
    profile: &Path,
    namespace: &str,
    repo: &str,
    extension: &str,
    release: &str,
) -> Result<Installed> {
    if !uuid(release) {
        return Err(Error::Invalid("Store release id"));
    }
    let version = text(&release_record(source.origin, release)?, "version");
    let request = Request {
        release,
        repo,
        extension,
        version: &version,
        declared: None,
        approved: &[],
    };
    install_from(source, kernel, profile, namespace, &request)
}
/// Release ids are UUIDs; nothing else is ever put in a Store path.
fn uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}
fn mismatch() -> Error {
    Error::Host("This release isn't the one the Store page offered, so it wasn't installed.".into())
}
fn text(v: &serde_json::Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_owned()
}
fn read(response: pm_runtime_v8::FetchResponse) -> Result<serde_json::Value> {
    match response.status {
        200 => serde_json::from_slice(&response.body)
            .map_err(|_| Error::Invalid("Store release record")),
        404 | 410 => Err(Error::Host(
            "This release isn't on the Store any more.".into(),
        )),
        _ => Err(Error::Host(
            "Can't reach the Store. Check your connection and try again.".into(),
        )),
    }
}
/// What a release's listing is called and where it is, `handle/slug`.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub name: String,
    pub coordinate: String,
}
/// Blocking.
pub fn listed(release: &str) -> Result<Listed> {
    if !uuid(release) {
        return Err(Error::Invalid("Store release id"));
    }
    let record = release_record(origin(), release)?;
    Ok(Listed {
        name: text(&record["manifest"], "name"),
        coordinate: format!("{}/{}", text(&record, "handle"), text(&record, "slug")),
    })
}
/// The registry's record of a release: its repository, version, commit,
/// tree and archive hashes, and the manifest's id.
fn release_record(origin: &'static str, release: &str) -> Result<serde_json::Value> {
    open_here(origin)?;
    let base = origin.trim_end_matches('/');
    read(net::get_within(
        origin,
        &format!("{base}/v1/store/releases/{release}?api={STORE_API}"),
        1 << 20,
        30,
    ).map_err(unreachable_store)?)
}
/// A release's archive as the Store sends it; the caller checks it.
fn fetch_archive(origin: &'static str, release: &str) -> Result<Vec<u8>> {
    open_here(origin)?;
    let base = origin.trim_end_matches('/');
    let archive = net::get_within(
        origin,
        &format!("{base}/v1/store/releases/{release}/tar?api={STORE_API}"),
        MAX_ARCHIVE,
        120,
    )
    .map_err(unreachable_store)?;
    if archive.status != 200 {
        return Err(Error::Host("The release archive is unavailable.".into()));
    }
    Ok(archive.body)
}
/// A release's files read from its archive, for a Store that doesn't send
/// git objects: held to the registry's record of the release (archive hash,
/// tree and manifest id) as installing it is. Only its files are read, so
/// nothing is claimed about who published it.
pub fn archived_files(
    origin: &'static str,
    release: &str,
) -> Result<std::collections::BTreeMap<String, Vec<u8>>> {
    use pm_store_host::{
        artifact::{Limits, RegistryRelease},
        identity::ExtensionId,
    };
    if !uuid(release) {
        return Err(Error::Invalid("Store release id"));
    }
    let record = release_record(origin, release)?;
    let registry = RegistryRelease {
        release_id: release.to_owned(),
        extension: ExtensionId::new(text(&record["manifest"], "id")).map_err(|_| mismatch())?,
        publisher: "store".into(),
        tar_sha256: text(&record, "tarSha256"),
        tree_sha: text(&record, "treeSha"),
    };
    let archive = fetch_archive(origin, release)?;
    let verified = pm_store_host::artifact::admit_registry(&registry, &archive, Limits::default())
        .map_err(refusal)?;
    Ok(verified.files().clone())
}
/// A release's git objects as the Store sends them (`None`: this Store
/// doesn't serve them).
fn fetch_objects(origin: &'static str, release: &str) -> Result<Option<Vec<u8>>> {
    open_here(origin)?;
    let base = origin.trim_end_matches('/');
    let response = net::get_within(
        origin,
        &format!("{base}/v1/store/releases/{release}/objects?api={STORE_API}"),
        MAX_ARCHIVE,
        120,
    ).map_err(unreachable_store)?;
    match response.status {
        200 => Ok(Some(response.body)),
        404 => Ok(None),
        _ => Err(Error::Host("The release is unavailable.".into())),
    }
}
/// The objects read and checked: whole, and the commit and tree the
/// registry recorded.
fn release_objects(frames: &[u8], record: &serde_json::Value) -> Result<pm_ext_history::Release> {
    let release = pm_ext_history::Release::parse(frames).map_err(|e| Error::Host(e.0))?;
    if release.imported.commit.to_string() != text(record, "commitSha")
        || release.imported.tree.to_string() != text(record, "treeSha")
    {
        return Err(mismatch());
    }
    Ok(release)
}

/// The shipped app's install of a release the Store does not sign: the
/// registry's record of it (the person's repository, extension and version),
/// its owner's publisher id, then its git objects, admitted by the record's
/// commit and tree ([`pm_store_host::artifact::admit_tree`]).
fn install_registered(
    origin: &'static str,
    kernel: &dyn StoreAuthority,
    profile: &Path,
    namespace: &str,
    request: &Request,
) -> Result<Installed> {
    use pm_store_host::{
        artifact::{Limits, RegistryRelease},
        identity::ExtensionId,
    };
    let base = origin.trim_end_matches('/');
    let release = release_record(origin, request.release)?;
    if text(&release, "id") != request.release
        || text(&release, "repoId") != request.repo
        || text(&release, "version") != request.version
    {
        return Err(mismatch());
    }
    // The folder is named by the id the registry recorded from the manifest
    // at publish (a page names its repository's slug, which may differ).
    let extension = text(&release["manifest"], "id");
    let request = &Request {
        extension: &extension,
        ..*request
    };
    // Permissions are decided per publisher: the repository owner's.
    let versions = read(net::send(
        pm_runtime_v8::FetchRequest {
            url: format!("{base}/v1/store/versions?api={STORE_API}"),
            method: "POST".into(),
            headers: vec![("content-type".into(), "application/json".into())],
            body: json!({"items":[{"repoId":request.repo,"releaseId":request.release}]})
                .to_string()
                .into_bytes(),
            max_response_bytes: 1 << 20,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(30),
        },
        net::Reach::Origin(origin),
    ).map_err(unreachable_store)?)?;
    let owner = &versions["items"][0];
    if text(owner, "repoId") != request.repo || text(owner, "state") != "ok" {
        return Err(mismatch());
    }
    let record = RegistryRelease {
        release_id: request.release.to_owned(),
        extension: ExtensionId::new(request.extension).map_err(|_| mismatch())?,
        publisher: text(owner, "ownerPublisherId"),
        tar_sha256: text(&release, "tarSha256"),
        tree_sha: text(&release, "treeSha"),
    };
    let Some(frames) = fetch_objects(origin, request.release)? else {
        // Until the Store's `/objects` route has shipped (then this goes):
        // the archive, as before; the background pass links it later.
        let archive = fetch_archive(origin, request.release)?;
        let verified = pm_store_host::artifact::admit_registry(&record, &archive, Limits::default())
            .map_err(refusal)?;
        if verified.manifest().version != request.version {
            return Err(mismatch());
        }
        let installed = commit(Some(origin), kernel, profile, namespace, request, &verified);
        return remember_publisher(profile, request.extension, owner, installed);
    };
    let objects = release_objects(&frames, &release)?;
    let files = objects
        .files()
        .map_err(|e| Error::Host(e.0))?
        .into_iter()
        .map(|(path, file)| (path, file.data))
        .collect();
    let verified =
        pm_store_host::artifact::admit_tree(&record, files, Limits::default()).map_err(refusal)?;
    if verified.manifest().version != request.version {
        return Err(mismatch());
    }
    let installed = commit_git(
        origin, kernel, profile, namespace, request, &verified, &objects,
    );
    remember_publisher(profile, request.extension, owner, installed)
}
/// Who the person installed it from, as the Store names them (`@handle`),
/// for Settings › Extensions. Best effort: the install stands without it.
fn remember_publisher<T>(profile: &Path, id: &str, owner: &serde_json::Value, installed: Result<T>) -> Result<T> {
    let handle = text(owner, "handle");
    if installed.is_ok() && !handle.is_empty() {
        let _ = crate::provenance::change(profile, |record| {
            record[id]["publisherHandle"] = json!(handle);
        });
    }
    installed
}

/// Ties an extension whose history doesn't know its Store release yet to
/// that release: a Store install made before installs came through Git (or
/// while the Store couldn't send a release's objects), its release named by
/// the folder's marker; or an extension this Mac published, its release and
/// commit named by `published`. The release's objects are fetched and
/// checked, the history is linked to them ("Linked to the Store"), and the
/// release is named (the Store's newest only ever moves forward). A history
/// that already holds the release changes nothing, even when it knows a
/// Store release already. The folder is only read. False when there's
/// nothing to do; an error (offline, a damaged download) changes nothing, to
/// try again.
pub fn link_release(
    origin: &'static str,
    profile: &Path,
    id: &str,
    published: Option<(&str, &str, &str)>,
) -> Result<bool> {
    let history = History::new(profile);
    let held = history.lock().map_err(failed)?;
    link_held(origin, profile, id, published, &held)
}
fn link_held(
    origin: &'static str,
    profile: &Path,
    id: &str,
    published: Option<(&str, &str, &str)>,
    held: &pm_ext_history::Lock,
) -> Result<bool> {
    let folder = profile.join("extensions").join(id);
    if !crate::manifest::extension_id(id)
        || !fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir())
    {
        return Ok(false);
    }
    let marker = crate::store_host::marker(&folder);
    let (repo, release, commit) = match (&marker, published) {
        (Some(marker), _) => (text(marker, "repoId"), text(marker, "releaseId"), None),
        (None, Some((repo, release, commit))) => {
            (repo.to_owned(), release.to_owned(), Some(commit))
        }
        (None, None) => return Ok(false),
    };
    if !uuid(&release) {
        return Ok(false);
    }
    let history = History::new(profile);
    let key = pm_ext_history::key(&folder, id);
    let head = history.head(&key).map_err(failed)?.map(|v| v.id);
    let holds = |commit: ObjectId| -> bool {
        head.is_some_and(|head| history.contains(&key, head, commit).unwrap_or(false))
    };
    // Known already, by its commit or by the folder's version's tag.
    let known = match commit {
        Some(commit) => ObjectId::from_hex(commit.as_bytes()).ok(),
        None => fs::read(folder.join("manifest.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .and_then(|manifest| {
                history
                    .tag(&key, manifest["version"].as_str()?)
                    .ok()
                    .flatten()
            }),
    };
    if known.is_some_and(holds) {
        return Ok(false);
    }
    let record = release_record(origin, &release)?;
    if text(&record, "repoId") != repo || commit.is_some_and(|c| c != text(&record, "commitSha")) {
        return Err(mismatch());
    }
    let version = text(&record, "version");
    if let Ok(commit) = ObjectId::from_hex(text(&record, "commitSha").as_bytes())
        && holds(commit)
    {
        history.set_tag(&key, &version, commit).map_err(failed)?;
        history.set_remote_head(&key, commit).map_err(failed)?;
        return Ok(false);
    }
    let frames = fetch_objects(origin, &release)?
        .ok_or_else(|| Error::Host("The Store can't send this release yet.".into()))?;
    let objects = release_objects(&frames, &record)?;
    let commit = objects.imported.commit;
    history
        .import_release(held, &key, &objects)
        .map_err(failed)?;
    // Edits in the folder are the person's: recorded as theirs before the
    // link, which then adds only the Store's release. With no history yet,
    // the only version the link makes is the folder's difference from the
    // release, which is those edits.
    let (author, message) = if head.is_some() {
        history
            .record(&key, &folder, &Author::person(None), "Edited on this Mac")
            .map_err(failed)?;
        (Author::app(), "Linked to the Store")
    } else {
        (Author::person(None), "Edited on this Mac")
    };
    history
        .link(held, &key, &folder, commit, &author, message)
        .map_err(failed)?;
    history.set_tag(&key, &version, commit).map_err(failed)?;
    history.set_remote_head(&key, commit).map_err(failed)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    /// Failures read as sentences a person can act on: what the file system,
    /// History or the Store's checks said goes to the log, never the window.
    #[test]
    fn failures_read_as_sentences_and_their_details_stay_in_the_log() {
        use super::{Error, ext_write, host, refusal, said};
        let os = std::io::Error::other("Operation not permitted (os error 1): /Users/someone/x");
        assert_eq!(said(host(os), "Try again."), ext_write::FILES_UNCHANGED);
        let full = refusal(pm_store_host::Error::Io("No space left on device (os error 28)".into()));
        assert_eq!(
            said(full, "Try again."),
            "The release couldn't be saved on this Mac, so it wasn't installed. Try again."
        );
        assert_eq!(said(Error::Closed, "Try again."), "Try again.");
        let history: pm_ext_history::Error = std::io::Error::other("Permission denied (os error 13)").into();
        assert!(!history.0.contains("os error"), "{}", history.0);
    }
    /// A development or lane build never resolves the production cloud: no
    /// fixture means the offline loopback; only a plain release build of the
    /// product reaches it.
    #[test]
    fn a_lane_or_development_build_never_resolves_the_production_origin() {
        use super::{ORIGIN, OFFLINE_ORIGIN, choose_origin};
        assert_eq!(choose_origin(None, true, false), OFFLINE_ORIGIN);
        // PM_CLOUD_ORIGIN: a local stack on this Mac, in a build that may use one.
        use super::local_cloud_from;
        assert_eq!(
            local_cloud_from(true, Some("http://127.0.0.1:8787")).as_deref(),
            Some("http://127.0.0.1:8787")
        );
        assert_eq!(local_cloud_from(false, Some("http://127.0.0.1:8787")), None);
        for elsewhere in [
            ORIGIN,
            "http://evil.example:8787",
            "http://127.0.0.1",
            "http://127.0.0.1:8787/v2",
            "http://u@127.0.0.1:8787",
        ] {
            assert_eq!(local_cloud_from(true, Some(elsewhere)), None, "{elsewhere}");
        }
        assert_eq!(choose_origin(None, false, true), OFFLINE_ORIGIN);
        assert_eq!(choose_origin(None, true, true), OFFLINE_ORIGIN);
        assert_eq!(choose_origin(Some("http://127.0.0.1:4100/"), true, true), "http://127.0.0.1:4100/");
        assert_eq!(choose_origin(None, false, false), ORIGIN);
        // This test binary is a development build.
        assert_ne!(super::origin(), ORIGIN);
        let host = url::Url::parse(super::origin()).unwrap();
        assert_eq!(host.host_str(), Some("127.0.0.1"));
    }

    use super::*;
    #[test]
    fn a_build_without_keys_installs_by_the_registry_hashes() {
        assert!(!super::signed());
        assert!(!source().unwrap().unwrap().signed);
    }
    fn request<'a>(release: &'a str, version: &'a str) -> Request<'a> {
        Request {
            release,
            repo: "repo",
            extension: "synthetic-store",
            version,
            declared: Some(&[]),
            approved: &[],
        }
    }
    use ed25519_dalek::{Signer, SigningKey};
    use pm_kernel::{Kernel, KernelConfig};
    use pm_store_host::{
        artifact::{FileSeal, ReleaseStatement},
        identity::ExtensionId,
    };
    use sha2::{Digest, Sha256};
    use std::{collections::BTreeMap, sync::Mutex};
    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        for (name, bytes) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, name, *bytes).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }
    #[test]
    fn a_verified_release_is_committed_and_found_like_any_install_but_unpinned_keys_fail() {
        let manifest = json!({"id":"synthetic-store","name":"Synthetic","version":"1.0.0","apiVersion":3,"permissions":[]}).to_string();
        let source = b"export default function(){}";
        let files: [(&str, &[u8]); 2] =
            [("manifest.json", manifest.as_bytes()), ("index.ts", source)];
        let bytes = archive(&files);
        let key = SigningKey::from_bytes(&[7; 32]);
        let statement = ReleaseStatement {
            format: 1,
            key_id: "synthetic-key".into(),
            publisher: "synthetic-publisher".into(),
            extension: ExtensionId::new("synthetic-store").unwrap(),
            release_id: "synthetic-release".into(),
            archive_sha256: format!("{:x}", Sha256::digest(&bytes)),
            files: files
                .iter()
                .map(|(name, data)| {
                    (
                        (*name).to_owned(),
                        FileSeal {
                            sha256: format!("{:x}", Sha256::digest(data)),
                            bytes: data.len() as u64,
                        },
                    )
                })
                .collect::<BTreeMap<_, _>>(),
        };
        let signature = key.sign(&statement.signing_bytes().unwrap()).to_vec();
        let release = SignedRelease {
            statement,
            signature,
        };
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().canonicalize().unwrap();
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        let unpinned = install_verified(
            &kernel,
            &profile,
            "synthetic",
            &request("synthetic-release", "1.0.0"),
            &release,
            &bytes,
            &TrustStore::default(),
        );
        assert!(unpinned.is_err());
        assert!(!profile.join("extensions/synthetic-store").exists());
        let mut trust = TrustStore::default();
        trust
            .trust(
                "synthetic-publisher".into(),
                "synthetic-key".into(),
                key.verifying_key(),
            )
            .unwrap();
        let id = install_verified(
            &kernel,
            &profile,
            "synthetic",
            &request("synthetic-release", "1.0.0"),
            &release,
            &bytes,
            &trust,
        )
        .unwrap();
        assert_eq!(id, "synthetic-store");
        let found = crate::discovery::scan(&[profile.join("extensions")]);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].store.as_ref().unwrap()["releaseId"],
            "synthetic-release"
        );
    }
    fn signed_by(
        publisher: &str,
        key_id: &str,
        seed: [u8; 32],
        version: &str,
        release: &str,
        source: &[u8],
    ) -> (SignedRelease, Vec<u8>) {
        let manifest = json!({"id":"synthetic-store","name":"Synthetic","version":version,"apiVersion":3,"permissions":[]}).to_string();
        let files: [(&str, &[u8]); 2] =
            [("manifest.json", manifest.as_bytes()), ("index.ts", source)];
        let bytes = archive(&files);
        let statement = ReleaseStatement {
            format: 1,
            key_id: key_id.into(),
            publisher: publisher.into(),
            extension: ExtensionId::new("synthetic-store").unwrap(),
            release_id: release.into(),
            archive_sha256: format!("{:x}", Sha256::digest(&bytes)),
            files: files
                .iter()
                .map(|(name, data)| {
                    let seal = FileSeal {
                        sha256: format!("{:x}", Sha256::digest(data)),
                        bytes: data.len() as u64,
                    };
                    ((*name).to_owned(), seal)
                })
                .collect(),
        };
        let signature = SigningKey::from_bytes(&seed)
            .sign(&statement.signing_bytes().unwrap())
            .to_vec();
        (
            SignedRelease {
                statement,
                signature,
            },
            bytes,
        )
    }
    fn signed(version: &str, release: &str, source: &[u8]) -> (SignedRelease, Vec<u8>) {
        signed_by("synthetic-publisher", "synthetic-key", [7; 32], version, release, source)
    }
    #[test]
    fn an_update_archives_the_folder_it_replaces_and_uninstall_archives_without_deleting() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().canonicalize().unwrap();
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        let mut trust = TrustStore::default();
        let key = SigningKey::from_bytes(&[7; 32]).verifying_key();
        trust
            .trust("synthetic-publisher".into(), "synthetic-key".into(), key)
            .unwrap();
        let (first, bytes) = signed("1.0.0", "release-one", b"export default 1");
        install_verified(
            &kernel,
            &profile,
            "synthetic",
            &request("release-one", "1.0.0"),
            &first,
            &bytes,
            &trust,
        )
        .unwrap();
        let folder = profile.join("extensions/synthetic-store");
        // A person's file on this Mac survives the update: kept in the folder
        // (it merges with the release) and in the archive.
        fs::write(folder.join("notes.txt"), "mine").unwrap();
        let (second, bytes) = signed("1.1.0", "release-two", b"export default 2");
        install_verified(
            &kernel,
            &profile,
            "synthetic",
            &request("release-two", "1.1.0"),
            &second,
            &bytes,
            &trust,
        )
        .unwrap();
        assert_eq!(
            fs::read(folder.join("index.ts")).unwrap(),
            b"export default 2"
        );
        assert_eq!(fs::read(folder.join("notes.txt")).unwrap(), b"mine");
        let archived: Vec<_> = fs::read_dir(profile.join("extensions/.archive"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        assert_eq!(archived.len(), 1);
        assert_eq!(fs::read(archived[0].join("notes.txt")).unwrap(), b"mine");
        let state = kernel.lock().unwrap().state().clone();
        assert_eq!(state.extensions["synthetic-store"].version, "1.1.0");
        // Uninstall: only Store installs, and nothing is deleted.
        fs::create_dir_all(profile.join("extensions/local-one")).unwrap();
        assert!(uninstall(&kernel, &profile, "local-one").is_err());
        assert!(uninstall(&kernel, &profile, "../escape").is_err());
        uninstall(&kernel, &profile, "synthetic-store").unwrap();
        assert!(!folder.exists());
        assert_eq!(
            fs::read_dir(profile.join("extensions/.archive"))
                .unwrap()
                .count(),
            2
        );
        assert!(crate::discovery::scan(&[profile.join("extensions")]).is_empty());
        let state = kernel.lock().unwrap().state().clone();
        assert!(!state.extensions["synthetic-store"].installed);
        // Reinstalling after an uninstall reactivates the same identity.
        install_verified(
            &kernel,
            &profile,
            "synthetic",
            &request("release-two", "1.1.0"),
            &second,
            &bytes,
            &trust,
        )
        .unwrap();
        assert!(folder.join("index.ts").exists());
    }
    /// Deleting a Store extension that was off ends that choice: installing
    /// it again starts on, as a fresh install does. Its history and saved
    /// values stay.
    #[test]
    fn a_delete_starts_clean_so_a_reinstall_comes_back_on() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().canonicalize().unwrap();
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        let mut trust = TrustStore::default();
        let key = SigningKey::from_bytes(&[7; 32]).verifying_key();
        trust
            .trust("synthetic-publisher".into(), "synthetic-key".into(), key)
            .unwrap();
        let (release, bytes) = signed("1.0.0", "release-one", b"export default 1");
        let install = || {
            install_verified(
                &kernel,
                &profile,
                "synthetic",
                &request("release-one", "1.0.0"),
                &release,
                &bytes,
                &trust,
            )
            .unwrap()
        };
        install();
        let id = "synthetic-store";
        let entry = || kernel.state().extensions[id].clone();
        // Off, with a value it saved.
        let mut off = entry().switched(false);
        let saved = pm_model::json::parse(r#"{"k":1}"#).unwrap();
        off.source
            .as_object_mut()
            .unwrap()
            .insert("storeRuntimeStorageV1", saved);
        kernel
            .transact(pm_kernel::state::StateTransaction {
                expected_revision: None,
                ops: vec![pm_kernel::state::StateOp::Extension(off)],
            })
            .unwrap();
        assert!(!entry().enabled);
        let history = pm_ext_history::History::new(&profile);
        let key = pm_ext_history::key(&profile.join("extensions").join(id), id);
        uninstall(&kernel, &profile, id).unwrap();
        let deleted = entry();
        assert!(!deleted.installed);
        assert!(deleted.enabled, "the off choice outlived the delete");
        assert!(deleted.source.get("storeRuntimeStorageV1").is_some());
        assert_eq!(history.head(&key).unwrap().unwrap().message, "Deleted");
        install();
        let back = entry();
        assert!(back.installed && back.enabled, "a reinstall came back off");
        assert!(history.log(&key, 10).unwrap().len() > 2);
    }
    #[test]
    fn store_releases_and_deletion_are_recorded_after_they_happen() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().canonicalize().unwrap();
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        let mut trust = TrustStore::default();
        let key = SigningKey::from_bytes(&[7; 32]).verifying_key();
        trust
            .trust("synthetic-publisher".into(), "synthetic-key".into(), key)
            .unwrap();
        let (first, bytes) = signed("1.0.0", "release-one", b"export default 1");
        install_verified(
            &kernel,
            &profile,
            "synthetic",
            &request("release-one", "1.0.0"),
            &first,
            &bytes,
            &trust,
        )
        .unwrap();
        let folder = profile.join("extensions/synthetic-store");
        fs::write(folder.join("notes.txt"), "mine").unwrap();
        let (second, bytes) = signed("1.1.0", "release-two", b"export default 2");
        install_verified(
            &kernel,
            &profile,
            "synthetic",
            &request("release-two", "1.1.0"),
            &second,
            &bytes,
            &trust,
        )
        .unwrap();
        let history = pm_ext_history::History::new(&profile);
        let key = pm_ext_history::key(&folder, "synthetic-store");
        assert!(key.starts_with("store-"), "{key}");
        let log = history.log(&key, 10).unwrap();
        let who: Vec<_> = log.iter().map(|v| v.author.as_str()).collect();
        assert_eq!(who, ["Powermove Store", "You", "Powermove Store"]);
        assert_eq!(log[0].trailer("Version"), Some("1.1.0"));
        assert_eq!(
            history.files(&key, log[1].tree).unwrap()["notes.txt"].data,
            b"mine"
        );
        uninstall(&kernel, &profile, "synthetic-store").unwrap();
        let head = history.head(&key).unwrap().unwrap();
        assert_eq!(
            (head.author.as_str(), head.message.as_str()),
            ("You", "Deleted")
        );
        assert!(history.files(&key, head.tree).unwrap().is_empty());
    }
    /// A Store whose releases are git commits (kept in a scratch history, as
    /// the cloud keeps them), its registry answering on loopback.
    mod git {
        use super::*;
        use pm_ext_history::{Author, History, ObjectId};
        use std::{
            io::{Read, Write},
            sync::{Arc, atomic::AtomicBool, atomic::Ordering},
        };
        pub const REPO: &str = "5a1c0000-0000-4000-8000-000000000001";
        pub const ONE: &str = "5a1c0000-0000-4000-8000-0000000000a1";
        pub const TWO: &str = "5a1c0000-0000-4000-8000-0000000000a2";
        pub const THREE: &str = "5a1c0000-0000-4000-8000-0000000000a3";
        const SERVER: &str = "store~synthetic-store";
        pub struct Served {
            pub record: serde_json::Value,
            pub frames: Vec<u8>,
            tar: Vec<u8>,
        }
        pub struct Store {
            pub dir: tempfile::TempDir,
            server: History,
            pub releases: Arc<Mutex<BTreeMap<String, Served>>>,
            /// Whether `/objects` is served (a Store before that route answers 404).
            pub objects: Arc<AtomicBool>,
            pub origin: &'static str,
        }
        fn loose(repo: &std::path::Path, id: ObjectId) -> (ObjectId, Vec<u8>) {
            let hex = id.to_string();
            (
                id,
                fs::read(repo.join("objects").join(&hex[..2]).join(&hex[2..])).unwrap(),
            )
        }
        impl Store {
            pub fn new() -> Self {
                let dir = tempfile::tempdir().unwrap();
                let releases: Arc<Mutex<BTreeMap<String, Served>>> = Arc::default();
                let objects = Arc::new(AtomicBool::new(true));
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let origin: &'static str = Box::leak(
                    format!(
                        "http://127.0.0.1:{}/",
                        listener.local_addr().unwrap().port()
                    )
                    .into_boxed_str(),
                );
                let (served, routed) = (releases.clone(), objects.clone());
                std::thread::spawn(move || {
                    for mut stream in listener.incoming().flatten() {
                        let mut data = Vec::new();
                        let mut buffer = [0; 8192];
                        while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                            let n = stream.read(&mut buffer).unwrap_or(0);
                            if n == 0 {
                                break;
                            }
                            data.extend_from_slice(&buffer[..n]);
                        }
                        let head = String::from_utf8_lossy(&data).into_owned();
                        // Every request names the app's extension API; one that doesn't finds nothing.
                        let target = head.split(' ').nth(1).unwrap_or_default();
                        let path = target.strip_suffix("?api=4").unwrap_or_default().to_owned();
                        let releases = served.lock().unwrap();
                        let release = |id: &str| releases.get(id);
                        let reply: Option<Vec<u8>> = match path.strip_prefix("/v1/store/") {
                            Some("versions") => Some(
                                json!({"items":[{"repoId":REPO,"state":"ok","ownerPublisherId":"synthetic-publisher"}]})
                                    .to_string()
                                    .into_bytes(),
                            ),
                            Some(rest) => {
                                let rest = rest.strip_prefix("releases/").unwrap_or_default();
                                match rest.split_once('/') {
                                    None => release(rest).map(|r| r.record.to_string().into_bytes()),
                                    Some((id, "objects")) if routed.load(Ordering::SeqCst) => {
                                        release(id).map(|r| r.frames.clone())
                                    }
                                    Some((id, "tar")) => release(id).map(|r| r.tar.clone()),
                                    _ => None,
                                }
                            }
                            None => None,
                        };
                        let (status, body) = match reply {
                            Some(body) => ("200 OK", body),
                            None => ("404 Not Found", br#"{"error":"not_found"}"#.to_vec()),
                        };
                        let _ = stream.write_all(
                            format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
                                .as_bytes(),
                        );
                        let _ = stream.write_all(&body);
                        // Closed before the other side is done, it is reset.
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                        std::thread::spawn(move || std::io::copy(&mut stream, &mut std::io::sink()));
                    }
                });
                let server = History::new(&dir.path().join("store"));
                Self {
                    dir,
                    server,
                    releases,
                    objects,
                    origin,
                }
            }
            /// Publishes `files` (and a manifest of `version`) as release `id`,
            /// after the releases before it. Returns its commit.
            pub fn publish(&self, id: &str, version: &str, files: &[(&str, &str)]) -> ObjectId {
                self.publish_asking(id, version, files, &[])
            }
            /// [`Store::publish`] with a manifest asking for `permissions`.
            pub fn publish_asking(
                &self,
                id: &str,
                version: &str,
                files: &[(&str, &str)],
                permissions: &[&str],
            ) -> ObjectId {
                let folder = self.dir.path().join("published");
                let _ = fs::remove_dir_all(&folder);
                fs::create_dir_all(&folder).unwrap();
                let manifest = json!({"id":"synthetic-store","name":"Synthetic","version":version,"apiVersion":3,"permissions":permissions}).to_string();
                let mut all = vec![("manifest.json".to_owned(), manifest.into_bytes())];
                all.extend(
                    files
                        .iter()
                        .map(|(p, d)| (p.to_string(), d.as_bytes().to_vec())),
                );
                for (path, data) in &all {
                    let path = folder.join(path);
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(path, data).unwrap();
                }
                self.server
                    .record(
                        SERVER,
                        &folder,
                        &Author::store(),
                        &format!("synthetic/synthetic-store {version}"),
                    )
                    .unwrap();
                let head = self.server.head(SERVER).unwrap().unwrap();
                let repo = self.server.root().join(SERVER);
                let mut objects = vec![loose(&repo, head.id)];
                fn walk(
                    repo: &std::path::Path,
                    tree: ObjectId,
                    out: &mut Vec<(ObjectId, Vec<u8>)>,
                ) {
                    out.push(loose(repo, tree));
                    let raw = loose(repo, tree).1;
                    let mut body = Vec::new();
                    flate2::read::ZlibDecoder::new(raw.as_slice())
                        .read_to_end(&mut body)
                        .unwrap();
                    let body = &body[body.iter().position(|b| *b == 0).unwrap() + 1..];
                    let mut rest = body;
                    while !rest.is_empty() {
                        let space = rest.iter().position(|b| *b == b' ').unwrap();
                        let nul = rest.iter().position(|b| *b == 0).unwrap();
                        let id = ObjectId::from_bytes_or_panic(&rest[nul + 1..nul + 21]);
                        if &rest[..space] == b"40000" {
                            walk(repo, id, out);
                        } else {
                            out.push(loose(repo, id));
                        }
                        rest = &rest[nul + 21..];
                    }
                }
                walk(&repo, head.tree, &mut objects);
                let mut frames = Vec::new();
                for (id, data) in &objects {
                    frames.extend_from_slice(id.as_bytes());
                    frames.extend_from_slice(&(data.len() as u32).to_be_bytes());
                    frames.extend_from_slice(data);
                }
                let refs: Vec<(&str, &[u8])> = all
                    .iter()
                    .map(|(p, d)| (p.as_str(), d.as_slice()))
                    .collect();
                let tar = archive(&refs);
                let record = json!({"id":id,"repoId":REPO,"version":version,
                    "commitSha":head.id.to_string(),"treeSha":head.tree.to_string(),
                    "tarSha256":format!("{:x}", Sha256::digest(&tar)),
                    "manifest":{"id":"synthetic-store"}});
                self.releases.lock().unwrap().insert(
                    id.to_owned(),
                    Served {
                        record,
                        frames,
                        tar,
                    },
                );
                head.id
            }
            pub fn source(&self) -> Source {
                Source {
                    origin: self.origin,
                    trust: TrustStore::default(),
                    signed: false,
                }
            }
        }
    }
    fn install_git(
        store: &git::Store,
        kernel: &dyn StoreAuthority,
        profile: &Path,
        release: &str,
        version: &str,
    ) -> Result<Installed> {
        install_showing(store, kernel, profile, release, version, Some(&[]))
    }
    /// [`install_git`] from a page that showed `permissions`.
    fn install_showing(
        store: &git::Store,
        kernel: &dyn StoreAuthority,
        profile: &Path,
        release: &str,
        version: &str,
        permissions: Option<&[String]>,
    ) -> Result<Installed> {
        install_from(
            &store.source(),
            kernel,
            profile,
            "synthetic",
            &Request {
                release,
                repo: git::REPO,
                extension: "synthetic-store",
                version,
                declared: permissions,
                approved: permissions.unwrap_or_default(),
            },
        )
    }
    const V1: [(&str, &str); 2] = [
        ("index.ts", "export default 1\n"),
        ("lib/util.ts", "one\ntwo\nthree\nfour\nfive\n"),
    ];
    /// The folder's files and their modification times.
    fn fingerprint(folder: &Path) -> BTreeMap<String, (Vec<u8>, std::time::SystemTime)> {
        let mut out = BTreeMap::new();
        for entry in fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                for (name, v) in fingerprint(&path) {
                    out.insert(format!("{}/{name}", entry.file_name().to_string_lossy()), v);
                }
            } else {
                let modified = fs::metadata(&path).unwrap().modified().unwrap();
                out.insert(
                    entry.file_name().to_string_lossy().into_owned(),
                    (fs::read(&path).unwrap(), modified),
                );
            }
        }
        out
    }
    #[test]
    fn an_install_makes_the_stores_release_the_newest_version_and_names_it() {
        let store = git::Store::new();
        let commit = store.publish(git::ONE, "1.0.0", &V1);
        let profile = store.dir.path().join("profile");
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        let installed = install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
        assert_eq!(installed.edits, Edits::None);
        let folder = profile.join("extensions/synthetic-store");
        assert_eq!(
            fs::read_to_string(folder.join("lib/util.ts")).unwrap(),
            V1[1].1
        );
        assert_eq!(
            crate::store_host::marker(&folder).unwrap()["releaseId"],
            git::ONE
        );
        let history = pm_ext_history::History::new(&profile);
        let key = pm_ext_history::key(&folder, "synthetic-store");
        assert_eq!(key, pm_ext_history::store_key(git::REPO, "synthetic-store"));
        assert_eq!(history.head(&key).unwrap().unwrap().id, commit);
        assert_eq!(history.tag(&key, "1.0.0").unwrap(), Some(commit));
        assert_eq!(history.remote_head(&key).unwrap(), Some(commit));
        // The kernel's record is the shipped app's, without an archive kept.
        let state = kernel.lock().unwrap().state().clone();
        assert_eq!(state.extensions["synthetic-store"].version, "1.0.0");
        assert!(
            fs::read_dir(profile.join("store-artifacts/objects"))
                .map_or(true, |mut d| d.next().is_none())
        );
        // The recorder sees nothing to record: the folder is the release.
        assert_eq!(
            history
                .record(&key, &folder, &pm_ext_history::Author::person(None), "x")
                .unwrap(),
            None
        );
    }
    #[test]
    fn an_update_without_edits_moves_on_to_the_new_release() {
        let store = git::Store::new();
        let one = store.publish(git::ONE, "1.0.0", &V1);
        let two = store.publish(
            git::TWO,
            "1.1.0",
            &[("index.ts", "export default 2\n"), V1[1]],
        );
        let profile = store.dir.path().join("profile");
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
        let installed = install_git(&store, &kernel, &profile, git::TWO, "1.1.0").unwrap();
        assert_eq!(installed.edits, Edits::None);
        let folder = profile.join("extensions/synthetic-store");
        assert_eq!(
            fs::read_to_string(folder.join("index.ts")).unwrap(),
            "export default 2\n"
        );
        let history = pm_ext_history::History::new(&profile);
        let key = pm_ext_history::key(&folder, "synthetic-store");
        let head = history.head(&key).unwrap().unwrap();
        assert_eq!((head.id, head.parent), (two, Some(one)));
        assert_eq!(history.tag(&key, "1.1.0").unwrap(), Some(two));
        assert_eq!(history.remote_head(&key).unwrap(), Some(two));
    }
    /// Final review 17: when History lacks the release the folder was
    /// installed as, an update never merges against another version's
    /// files: the kernel's record says whether the folder is still that
    /// release, and edits stay a version back.
    #[test]
    fn a_missing_base_never_borrows_another_versions_files() {
        let store = git::Store::new();
        store.publish(git::ONE, "1.0.0", &V1);
        store.publish(git::TWO, "1.1.0", &[("index.ts", "export default 2\n"), V1[1]]);
        store.publish(git::THREE, "1.2.0", &[("index.ts", "export default 3\n"), V1[1]]);
        let profile = store.dir.path().join("profile");
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        let one = install_git(&store, &kernel, &profile, git::ONE, "1.0.0");
        one.unwrap();
        install_git(&store, &kernel, &profile, git::TWO, "1.1.0").unwrap();
        let history = pm_ext_history::History::new(&profile);
        let key = pm_ext_history::store_key(git::REPO, "synthetic-store");
        let first = history.tag(&key, "1.0.0").unwrap().unwrap();
        // 1.1.0 came without its tag, the Store's newest stayed 1.0.0, and
        // 1.1.0 can't be fetched again.
        store.releases.lock().unwrap().remove(git::TWO);
        let repo = history.root().join(&key);
        let _ = fs::remove_file(repo.join("refs/tags/1.1.0"));
        let _ = fs::remove_file(repo.join("packed-refs"));
        fs::write(repo.join("refs/remotes/store/main"), format!("{first}\n")).unwrap();
        assert!(history.tag(&key, "1.1.0").unwrap().is_none());
        let folder = profile.join("extensions/synthetic-store");
        fs::write(folder.join("lib/util.ts"), "mine\n").unwrap();
        let installed = install_git(&store, &kernel, &profile, git::THREE, "1.2.0").unwrap();
        assert!(matches!(installed.edits, Edits::Clashed(ref files) if files.contains(&"lib/util.ts".to_owned())), "{installed:?}");
        assert_eq!(fs::read_to_string(folder.join("index.ts")).unwrap(), "export default 3\n");
        let log = history.log(&key, 3).unwrap();
        let edited = history.files(&key, log[1].tree).unwrap();
        assert_eq!(edited["lib/util.ts"].data, b"mine\n");
    }
    #[test]
    /// Final review 12: a save that lands while an update is staged is
    /// in the folder or History after it, never only in the archive; the
    /// last save before a delete is a version; a file History leaves out
    /// that the release replaces is reported.
    fn saves_during_an_update_or_before_a_delete_stay_reachable() {
        let store = git::Store::new();
        store.publish(git::ONE, "1.0.0", &V1);
        store.publish(git::TWO, "1.1.0", &[("index.ts", "export default 2\n"), V1[1]]);
        let profile = store.dir.path().join("profile");
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        store.publish(git::THREE, "1.2.0", &[("index.ts", "export default 3\n"), V1[1]]);
        install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
        let folder = profile.join("extensions/synthetic-store");
        let saved = folder.join("notes.txt");
        let late = saved.clone();
        between::set(move || fs::write(late, "saved while updating").unwrap());
        let installed = install_git(&store, &kernel, &profile, git::TWO, "1.1.0").unwrap();
        assert_eq!(installed.edits, Edits::Kept);
        assert_eq!(fs::read_to_string(&saved).unwrap(), "saved while updating");
        // A link History leaves out, at a path the next release ships.
        fs::remove_file(folder.join("index.ts")).unwrap();
        std::os::unix::fs::symlink("/dev/null", folder.join("index.ts")).unwrap();
        let installed = install_git(&store, &kernel, &profile, git::THREE, "1.2.0").unwrap();
        assert_eq!(installed.set_aside, vec!["index.ts".to_owned()]);
        // Saved, then deleted at once: the save is the version before.
        fs::write(&saved, "last words").unwrap();
        uninstall(&kernel, &profile, "synthetic-store").unwrap();
        let history = pm_ext_history::History::new(&profile);
        let key = pm_ext_history::store_key(git::REPO, "synthetic-store");
        let log = history.log(&key, 2).unwrap();
        assert_eq!(log[0].message, "Deleted");
        let before = history.files(&key, log[1].tree).unwrap();
        assert_eq!(before["notes.txt"].data, b"last words");
    }
    #[test]
    fn an_update_keeps_edits_that_dont_clash_with_the_release() {
        let store = git::Store::new();
        store.publish(git::ONE, "1.0.0", &V1);
        let two = store.publish(
            git::TWO,
            "1.1.0",
            &[("index.ts", "export default 2\n"), V1[1]],
        );
        let profile = store.dir.path().join("profile");
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
        let folder = profile.join("extensions/synthetic-store");
        fs::write(folder.join("lib/util.ts"), "one\ntwo\nTHREE\nfour\nfive\n").unwrap();
        fs::write(folder.join("notes.txt"), "mine").unwrap();
        let installed = install_git(&store, &kernel, &profile, git::TWO, "1.1.0").unwrap();
        assert_eq!(installed.edits, Edits::Kept);
        assert_eq!(
            fs::read_to_string(folder.join("index.ts")).unwrap(),
            "export default 2\n"
        );
        assert_eq!(
            fs::read_to_string(folder.join("lib/util.ts")).unwrap(),
            "one\ntwo\nTHREE\nfour\nfive\n"
        );
        assert_eq!(fs::read(folder.join("notes.txt")).unwrap(), b"mine");
        assert!(crate::store_host::marker(&folder).unwrap()["releaseId"] == git::TWO);
        let history = pm_ext_history::History::new(&profile);
        let key = pm_ext_history::key(&folder, "synthetic-store");
        let head = history.head(&key).unwrap().unwrap();
        assert!(
            head.message
                .starts_with("Updated to 1.1.0, kept your edits")
        );
        assert_eq!(head.trailer("Version"), Some("1.1.0"));
        let edit = history.version(&key, head.parent.unwrap()).unwrap();
        assert_eq!(edit.message, "Edited on this Mac");
        assert_eq!(history.merge_base(&key, head.id, two).unwrap(), Some(two));
        // Nothing to record: History's newest version is the folder.
        assert_eq!(
            history
                .record(&key, &folder, &pm_ext_history::Author::person(None), "x")
                .unwrap(),
            None
        );
        // The folder replaced is in the archive, as before.
        assert_eq!(
            fs::read_dir(profile.join("extensions/.archive"))
                .unwrap()
                .count(),
            1
        );
    }
    #[test]
    fn a_clashing_edit_installs_the_release_and_stays_one_version_back() {
        let store = git::Store::new();
        store.publish(git::ONE, "1.0.0", &V1);
        store.publish(
            git::TWO,
            "1.1.0",
            &[("index.ts", "export default 2\n"), V1[1]],
        );
        let profile = store.dir.path().join("profile");
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
        let folder = profile.join("extensions/synthetic-store");
        fs::write(folder.join("index.ts"), "export default 'mine'\n").unwrap();
        let installed = install_git(&store, &kernel, &profile, git::TWO, "1.1.0").unwrap();
        assert_eq!(installed.edits, Edits::Clashed(vec!["index.ts".into()]));
        assert_eq!(
            fs::read_to_string(folder.join("index.ts")).unwrap(),
            "export default 2\n"
        );
        let history = pm_ext_history::History::new(&profile);
        let key = pm_ext_history::key(&folder, "synthetic-store");
        let head = history.head(&key).unwrap().unwrap();
        assert!(
            head.message
                .starts_with("Updated to 1.1.0; your edits to index.ts"),
            "{}",
            head.message
        );
        let before = history.version(&key, head.parent.unwrap()).unwrap();
        assert_eq!(
            history.files(&key, before.tree).unwrap()["index.ts"].data,
            b"export default 'mine'\n"
        );
        let state = kernel.lock().unwrap().state().clone();
        assert_eq!(state.extensions["synthetic-store"].version, "1.1.0");
    }
    #[test]
    fn without_the_objects_route_the_archive_installs_and_the_release_links_later() {
        use std::sync::atomic::Ordering;
        let store = git::Store::new();
        let commit = store.publish(git::ONE, "1.0.0", &V1);
        store.objects.store(false, Ordering::SeqCst);
        let profile = store.dir.path().join("profile");
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        let installed = install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
        assert_eq!(installed.edits, Edits::None);
        let folder = profile.join("extensions/synthetic-store");
        assert_eq!(
            fs::read_to_string(folder.join("index.ts")).unwrap(),
            V1[0].1
        );
        let history = pm_ext_history::History::new(&profile);
        let key = pm_ext_history::key(&folder, "synthetic-store");
        assert_eq!(history.remote_head(&key).unwrap(), None);
        // Still not served: nothing changes, to try again later.
        let head = history.head(&key).unwrap().unwrap().id;
        assert!(link_release(store.origin, &profile, "synthetic-store", None).is_err());
        assert_eq!(history.head(&key).unwrap().unwrap().id, head);
        // Edited meanwhile: the edits stay the person's, and the link adds
        // only the Store's release.
        fs::write(folder.join("notes.txt"), "mine").unwrap();
        store.objects.store(true, Ordering::SeqCst);
        assert!(link_release(store.origin, &profile, "synthetic-store", None).unwrap());
        assert_eq!(history.remote_head(&key).unwrap(), Some(commit));
        assert_eq!(history.tag(&key, "1.0.0").unwrap(), Some(commit));
        let head = history.head(&key).unwrap().unwrap();
        assert_eq!(
            history.merge_base(&key, head.id, commit).unwrap(),
            Some(commit)
        );
        assert_eq!(
            (head.author.as_str(), head.message.as_str()),
            ("Powermove", "Linked to the Store")
        );
        let edited = history.version(&key, head.parent.unwrap()).unwrap();
        assert_eq!(
            (edited.author.as_str(), edited.message.as_str()),
            ("You", "Edited on this Mac")
        );
        assert_eq!(edited.tree, head.tree);
        assert_eq!(
            history.files(&key, edited.tree).unwrap()["notes.txt"].data,
            b"mine"
        );
        assert!(!link_release(store.origin, &profile, "synthetic-store", None).unwrap());
    }
    #[test]
    fn migration_links_an_old_install_without_touching_its_folder() {
        let store = git::Store::new();
        let commit = store.publish(git::ONE, "1.0.0", &V1);
        let profile = store.dir.path().join("profile");
        // A folder an older app installed (and the person edited), with no
        // history of its Store release.
        let folder = profile.join("extensions/synthetic-store");
        fs::create_dir_all(folder.join("lib")).unwrap();
        for (path, data) in V1 {
            fs::write(folder.join(path), data).unwrap();
        }
        fs::write(
            folder.join("manifest.json"),
            json!({"id":"synthetic-store","name":"Synthetic","version":"1.0.0","apiVersion":3,"permissions":[]}).to_string(),
        )
        .unwrap();
        fs::write(folder.join("notes.txt"), "mine").unwrap();
        fs::write(
            folder.join(STORE_MARKER),
            json!({"repoId":git::REPO,"releaseId":git::ONE}).to_string(),
        )
        .unwrap();
        let before = fingerprint(&folder);
        // Offline: nothing changes, not even a history.
        assert!(link_release(OFFLINE_ORIGIN, &profile, "synthetic-store", None).is_err());
        assert!(
            !profile
                .join("extension-history")
                .join(pm_ext_history::store_key(git::REPO, "synthetic-store"))
                .exists()
        );
        assert!(link_release(store.origin, &profile, "synthetic-store", None).unwrap());
        assert_eq!(fingerprint(&folder), before);
        let history = pm_ext_history::History::new(&profile);
        let key = pm_ext_history::key(&folder, "synthetic-store");
        // The folder's difference from the release is the person's edits.
        let head = history.head(&key).unwrap().unwrap();
        assert_eq!(head.message, "Edited on this Mac");
        assert_eq!(head.author, "You");
        assert_eq!(head.parent, Some(commit));
        assert_eq!(
            history.files(&key, head.tree).unwrap()["notes.txt"].data,
            b"mine"
        );
        assert_eq!(history.remote_head(&key).unwrap(), Some(commit));
        assert_eq!(history.tag(&key, "1.0.0").unwrap(), Some(commit));
    }
    #[test]
    fn damaged_or_other_objects_refuse_the_install_and_change_nothing() {
        let store = git::Store::new();
        let one = store.publish(git::ONE, "1.0.0", &V1);
        store.publish(
            git::TWO,
            "1.1.0",
            &[("index.ts", "export default 2\n"), V1[1]],
        );
        let profile = store.dir.path().join("profile");
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
        let folder = profile.join("extensions/synthetic-store");
        let before = fingerprint(&folder);
        let history = pm_ext_history::History::new(&profile);
        let key = pm_ext_history::key(&folder, "synthetic-store");
        let good = store.releases.lock().unwrap()[git::TWO].frames.clone();
        let mut tampered = good.clone();
        let last = tampered.len() - 1;
        tampered[last - 8] ^= 1;
        let other = store.releases.lock().unwrap()[git::ONE].frames.clone();
        for frames in [tampered, other, good[..good.len() - 3].to_vec()] {
            store
                .releases
                .lock()
                .unwrap()
                .get_mut(git::TWO)
                .unwrap()
                .frames = frames;
            assert!(install_git(&store, &kernel, &profile, git::TWO, "1.1.0").is_err());
            assert_eq!(fingerprint(&folder), before);
            assert_eq!(history.head(&key).unwrap().unwrap().id, one);
            assert_eq!(history.remote_head(&key).unwrap(), Some(one));
            assert!(!profile.join("extensions/.archive").exists());
            let state = kernel.lock().unwrap().state().clone();
            assert_eq!(state.extensions["synthetic-store"].version, "1.0.0");
        }
    }
    #[test]
    fn installs_refuse_a_release_id_that_is_not_a_uuid() {
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        let source = Source {
            origin: "http://127.0.0.1:9/",
            trust: TrustStore::default(),
            signed: true,
        };
        let error = install_from(
            &source,
            &kernel,
            Path::new("/nonexistent"),
            "native",
            &request("../x", "1.0.0"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("release id"));
    }
    #[test]
    fn a_valid_envelope_for_another_choice_or_an_older_version_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().canonicalize().unwrap();
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        let mut trust = TrustStore::default();
        let key = SigningKey::from_bytes(&[7; 32]).verifying_key();
        trust
            .trust("synthetic-publisher".into(), "synthetic-key".into(), key)
            .unwrap();
        let install = |request: &Request, release: &(SignedRelease, Vec<u8>)| {
            install_verified(
                &kernel,
                &profile,
                "synthetic",
                request,
                &release.0,
                &release.1,
                &trust,
            )
            .map_err(|e| match e {
                Error::Host(message) => message,
                other => panic!("{other:?}"),
            })
        };
        let old = signed("1.0.0", "release-one", b"export default 1");
        let new = signed("1.1.0", "release-two", b"export default 2");
        let offered = "This release isn't the one the Store page offered, so it wasn't installed.";
        // The page offered release two; the Store answered with release one's
        // envelope, or one for another extension, or another version.
        for request in [
            request("release-two", "1.1.0"),
            Request {
                extension: "other-extension",
                ..request("release-one", "1.0.0")
            },
            request("release-one", "1.1.0"),
        ] {
            assert_eq!(install(&request, &old).unwrap_err(), offered);
        }
        assert!(!profile.join("extensions/synthetic-store").exists());
        install(&request("release-two", "1.1.0"), &new).unwrap();
        // Replaying the older (validly signed) release can't downgrade, and the
        // same version isn't an update.
        let older = install(&request("release-one", "1.0.0"), &old).unwrap_err();
        assert_eq!(
            older,
            "1.1.0 is installed, and this release (1.0.0) isn't newer, so it wasn't installed."
        );
        assert!(install(&request("release-two", "1.1.0"), &new).is_err());
        let folder = profile.join("extensions/synthetic-store");
        assert_eq!(
            fs::read(folder.join("index.ts")).unwrap(),
            b"export default 2"
        );
        assert!(!profile.join("extensions/.archive").exists());
    }
    #[test]
    fn switching_to_another_publisher_sharing_manifest_id_with_lower_version_succeeds() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().canonicalize().unwrap();
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        let mut trust = TrustStore::default();
        trust
            .trust(
                "fork-publisher".into(),
                "fork-key".into(),
                SigningKey::from_bytes(&[11; 32]).verifying_key(),
            )
            .unwrap();
        trust
            .trust(
                "origin-publisher".into(),
                "origin-key".into(),
                SigningKey::from_bytes(&[12; 32]).verifying_key(),
            )
            .unwrap();
        let fork = signed_by(
            "fork-publisher",
            "fork-key",
            [11; 32],
            "2.0.8",
            "fork-release",
            b"export default 'fork'",
        );
        let origin = signed_by(
            "origin-publisher",
            "origin-key",
            [12; 32],
            "2.0.1",
            "origin-release",
            b"export default 'origin'",
        );
        let fork_req = Request {
            release: "fork-release",
            repo: "fork-repo",
            extension: "synthetic-store",
            version: "2.0.8",
            declared: Some(&[]),
            approved: &[],
        };
        let origin_req = Request {
            release: "origin-release",
            repo: "origin-repo",
            extension: "synthetic-store",
            version: "2.0.1",
            declared: Some(&[]),
            approved: &[],
        };
        install_verified(
            &kernel,
            &profile,
            "synthetic",
            &fork_req,
            &fork.0,
            &fork.1,
            &trust,
        )
        .unwrap();
        // Installing the upstream extension (2.0.1) while a higher-version fork
        // (2.0.8) from another publisher is active must succeed.
        install_verified(
            &kernel,
            &profile,
            "synthetic",
            &origin_req,
            &origin.0,
            &origin.1,
            &trust,
        )
        .unwrap();
        let folder = profile.join("extensions/synthetic-store");
        assert_eq!(
            fs::read(folder.join("index.ts")).unwrap(),
            b"export default 'origin'"
        );
        assert_eq!(
            crate::store_host::marker(&folder).unwrap()["repoId"],
            "origin-repo"
        );
        // After uninstalling origin, installing fork again must also succeed.
        uninstall(&kernel, &profile, "synthetic-store").unwrap();
        install_verified(
            &kernel,
            &profile,
            "synthetic",
            &fork_req,
            &fork.0,
            &fork.1,
            &trust,
        )
        .unwrap();
        assert_eq!(
            fs::read(folder.join("index.ts")).unwrap(),
            b"export default 'fork'"
        );
        // Removing the folder on disk must allow reinstalling the same version.
        fs::remove_dir_all(&folder).unwrap();
        install_verified(
            &kernel,
            &profile,
            "synthetic",
            &fork_req,
            &fork.0,
            &fork.1,
            &trust,
        )
        .unwrap();
        assert_eq!(
            fs::read(folder.join("index.ts")).unwrap(),
            b"export default 'fork'"
        );
    }
    #[test]
    fn deleting_a_custom_extension_archives_its_folder_and_refuses_the_rest() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().canonicalize().unwrap();
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        let folder = profile.join("extensions/my-glow");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("manifest.json"), "{}").unwrap();
        super::archive(&kernel, &profile, "my-glow").unwrap();
        assert!(!folder.exists());
        let archived: Vec<_> = fs::read_dir(profile.join("extensions/.archive"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(archived.len(), 1);
        assert!(archived[0].path().join("manifest.json").is_file());
        assert!(super::archive(&kernel, &profile, "my-glow").is_err());
        assert!(super::archive(&kernel, &profile, "../escape").is_err());
    }
    #[test]
    fn installing_over_a_local_extension_explains_it_is_installed_locally() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().canonicalize().unwrap();
        let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
        let mut trust = TrustStore::default();
        let key = SigningKey::from_bytes(&[7; 32]).verifying_key();
        trust
            .trust("synthetic-publisher".into(), "synthetic-key".into(), key)
            .unwrap();
        let (release, bytes) = signed("2.0.8", "release-two", b"export default 'store'");

        // Case 1: local folder on disk (without .powermove-store.json) and registered in kernel.
        let folder = profile.join("extensions/synthetic-store");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("index.ts"), b"export default 'local'").unwrap();
        kernel
            .lock()
            .unwrap()
            .state_transaction(pm_kernel::state::StateTransaction {
                ops: vec![pm_kernel::state::StateOp::Extension(
                    pm_kernel::state::ExtensionEntry {
                        id: "synthetic-store".into(),
                        installed: true,
                        enabled: true,
                        version: "2.0.1".into(),
                        source: pm_model::json::parse(r#"{"hostRecord":{"trust":"local"}}"#)
                            .unwrap(),
                    },
                )],
                ..Default::default()
            })
            .unwrap();

        let err = install_verified(
            &kernel,
            &profile,
            "synthetic",
            &request("release-two", "2.0.8"),
            &release,
            &bytes,
            &trust,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("already installed locally"),
            "expected local-install explanation, got: {err}"
        );
        assert!(
            !err.contains("Another change"),
            "must not report generic concurrency conflict: {err}"
        );
        assert_eq!(
            fs::read(folder.join("index.ts")).unwrap(),
            b"export default 'local'"
        );
        assert!(!profile.join("extensions/.archive").exists());

        // Case 2: local folder on disk even before kernel discovery registers it.
        let kernel_fresh = Mutex::new(Kernel::new(KernelConfig::default()));
        let err_disk = install_verified(
            &kernel_fresh,
            &profile,
            "synthetic",
            &request("release-two", "2.0.8"),
            &release,
            &bytes,
            &trust,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err_disk.contains("already installed locally"),
            "expected local-install explanation for disk folder, got: {err_disk}"
        );
        assert_eq!(
            fs::read(folder.join("index.ts")).unwrap(),
            b"export default 'local'"
        );
    }
    /// The Mac install, update and history audit: one test per finding.
    mod audit {
        use super::*;
        use crate::ext_write::{KILLED, crash};
        use pm_store_host::install::StoreKernel;
        use std::sync::atomic::{AtomicBool, Ordering};

        /// A signed release (how every update arrives in a release build)
        /// meets edits made on this Mac as one that came as git objects
        /// does: edits that fit are kept, and ones that clash are said and
        /// stay one version back in History.
        #[test]
        fn a_signed_update_keeps_edits_that_fit_and_says_where_clashing_ones_are() {
            let root = tempfile::tempdir().unwrap();
            let profile = root.path().canonicalize().unwrap();
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            let mut trust = TrustStore::default();
            let key = SigningKey::from_bytes(&[7; 32]).verifying_key();
            trust
                .trust("synthetic-publisher".into(), "synthetic-key".into(), key)
                .unwrap();
            let install = |version: &str, release: &str, source: &[u8]| {
                let (signed, bytes) = signed(version, release, source);
                let verified = pm_store_host::artifact::verify(
                    &signed,
                    &bytes,
                    &trust,
                    pm_store_host::artifact::Limits::default(),
                )
                .unwrap();
                commit(
                    None,
                    &kernel,
                    &profile,
                    "synthetic",
                    &request(release, version),
                    &verified,
                )
                .unwrap()
            };
            let index = || fs::read_to_string(folder(&profile).join("index.ts")).unwrap();
            install("1.0.0", "release-one", b"1\n2\n3\n4\n5\n");
            fs::write(folder(&profile).join("index.ts"), "one\n2\n3\n4\n5\n").unwrap();
            fs::write(folder(&profile).join("notes.txt"), "mine").unwrap();
            let kept = install("1.1.0", "release-two", b"1\n2\n3\n4\nfive\n");
            assert_eq!(kept.edits, Edits::Kept);
            assert_eq!(index(), "one\n2\n3\n4\nfive\n");
            assert!(folder(&profile).join("notes.txt").is_file());

            fs::write(folder(&profile).join("index.ts"), "one\n2\n3\n4\nFIVE\n").unwrap();
            let clashed = install("1.2.0", "release-three", b"1\n2\n3\n4\n5!\n");
            assert_eq!(clashed.edits, Edits::Clashed(vec!["index.ts".into()]));
            assert_eq!(index(), "1\n2\n3\n4\n5!\n");
            let history = History::new(&profile);
            let key = pm_ext_history::store_key("repo", ID);
            let log = history.log(&key, 10).unwrap();
            let before = history.files(&key, log[1].tree).unwrap();
            assert_eq!(before["index.ts"].data, b"one\n2\n3\n4\nFIVE\n");
            // Each release is named by its version, apart from the Store's
            // own commits (which can still be linked and tagged).
            assert!(history.release(&key, "1.2.0").unwrap().is_some());
            assert_eq!(history.tag(&key, "1.2.0").unwrap(), None);
            assert_eq!(history.remote_head(&key).unwrap(), None);
        }

        const ID: &str = "synthetic-store";
        fn folder(profile: &Path) -> PathBuf {
            profile.join("extensions").join(ID)
        }
        fn kernel_version(kernel: &dyn StoreAuthority) -> String {
            kernel.state().extensions[ID].version.clone()
        }
        fn marker_release(profile: &Path) -> String {
            text(
                &crate::store_host::marker(&folder(profile)).unwrap(),
                "releaseId",
            )
        }
        fn launch(profile: &Path, kernel: &dyn StoreAuthority) {
            let history = History::new(profile);
            let held = history.lock().unwrap();
            let _ = crate::ext_write::recover(&history, &held, Some(kernel), None);
        }
        fn journals(profile: &Path) -> usize {
            fs::read_dir(profile.join("extension-history/.journal")).map_or(0, |d| d.count())
        }
        /// Nothing but the extension and the archive: no staging left behind.
        fn only_live_folders(profile: &Path) {
            let names: BTreeSet<String> = fs::read_dir(profile.join("extensions"))
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n != ".archive")
                .collect();
            assert!(names.iter().all(|n| n == ID), "{names:?}");
        }
        fn shown(permissions: &[&str]) -> Vec<String> {
            permissions.iter().map(|p| p.to_string()).collect()
        }
        /// A kernel that refuses every write while `refuse` is set.
        struct Refusing {
            kernel: Mutex<Kernel>,
            refuse: AtomicBool,
        }
        impl StoreAuthority for Refusing {
            fn state(&self) -> std::sync::Arc<pm_kernel::state::StateSnapshot> {
                self.kernel.state()
            }
            fn transact(
                &self,
                tx: pm_kernel::state::StateTransaction,
            ) -> std::result::Result<(), String> {
                if self.refuse.load(Ordering::SeqCst) {
                    return Err("refused".into());
                }
                self.kernel.transact(tx)
            }
            fn project(&self, project: &str) -> Option<(u64, pm_model::Value)> {
                self.kernel.project(project)
            }
        }
        fn two_releases() -> git::Store {
            let store = git::Store::new();
            store.publish(git::ONE, "1.0.0", &V1);
            store.publish(
                git::TWO,
                "1.1.0",
                &[("index.ts", "export default 2\n"), V1[1]],
            );
            store
        }

        /// Item 3: killed after the folders traded places, after the swap,
        /// or after the kernel took the release: the next launch finishes or
        /// undoes it, the folder and the kernel agree, a folder is always in
        /// place, and a retry succeeds.
        #[test]
        fn an_update_killed_at_any_step_settles_on_launch_with_folder_and_kernel_agreeing() {
            for (step, counts) in [
                ("exchanged", false),
                ("swapped", false),
                ("committed", true),
            ] {
                let store = two_releases();
                let profile = store.dir.path().join("profile");
                let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
                install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
                crash::at(Some(step));
                let error = install_git(&store, &kernel, &profile, git::TWO, "1.1.0");
                crash::at(None);
                assert_eq!(
                    error.unwrap_err().to_string(),
                    Error::Host(KILLED.into()).to_string()
                );
                assert!(folder(&profile).join("manifest.json").is_file(), "{step}");
                assert_eq!(journals(&profile), 1, "{step}");
                launch(&profile, &kernel);
                assert_eq!(journals(&profile), 0, "{step}");
                only_live_folders(&profile);
                let (release, version) = if counts {
                    (git::TWO, "1.1.0")
                } else {
                    (git::ONE, "1.0.0")
                };
                assert_eq!(marker_release(&profile), release, "{step}");
                assert_eq!(kernel_version(&kernel), version, "{step}");
                if !counts {
                    install_git(&store, &kernel, &profile, git::TWO, "1.1.0").unwrap();
                    assert_eq!(marker_release(&profile), git::TWO);
                }
                let history = History::new(&profile);
                let key = pm_ext_history::store_key(git::REPO, "synthetic-store");
                assert_eq!(
                    history.tag(&key, "1.1.0").unwrap(),
                    history.remote_head(&key).unwrap()
                );
                assert_eq!(
                    history
                        .record(&key, &folder(&profile), &Author::person(None), "x")
                        .unwrap(),
                    None,
                    "{step}: History's newest version is the folder"
                );
            }
        }
        /// An agent publishing, Store updates and Restore, all at once on one
        /// extension: nobody's version is lost, whoever reads the folder
        /// finds it whole, and folder, kernel and History agree at the end.
        #[test]
        fn an_agent_a_store_update_and_a_restore_racing_lose_nothing() {
            use crate::agent_publishing_tests::Host;
            use crate::ext_write::{self, After, Version, Who};
            use pm_mcp::extensions::{prepare, publish};
            const TURNS: usize = 8;
            let store = two_releases();
            store.publish(git::THREE, "1.2.0", &[("index.ts", "export default 3\n"), V1[1]]);
            let profile = store.dir.path().join("profile");
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
            let key = pm_ext_history::store_key(git::REPO, ID);
            let live = folder(&profile);
            let done = AtomicBool::new(false);
            let agent = || {
                let host = Host::new(&profile);
                for turn in 0..TURNS {
                    let run = format!("run-{turn}");
                    // A newer version refuses the run; the agent starts again
                    // from it.
                    (0..200)
                        .find(|_| {
                            let staging = profile.join("stage");
                            let stage = prepare(&host, &staging, "p", &run).unwrap();
                            std::thread::yield_now();
                            fs::write(staging.join(ID).join(format!("agent-{turn}")), &run).unwrap();
                            let change = json!({"id":ID,"action":"updated","summary":run});
                            match publish(&host, &stage, &[change], "Claude") {
                                Ok(_) => true,
                                Err(error) => {
                                    assert!(error.message.starts_with("Newer changes"), "{error:?}");
                                    false
                                }
                            }
                        })
                        .expect("the agent gets its turn");
                }
            };
            // `extension_history::restore`, back to the first release.
            let restore = |turn: usize| {
                let history = History::new(&profile);
                let held = history.lock().unwrap();
                history.record(&key, &live, &Author::person(None), "Edited on this Mac").unwrap();
                let chosen = history.tag(&key, "1.0.0").unwrap().unwrap();
                let fill = |staged: &Path| {
                    history.write_tree(&key, chosen, staged).unwrap();
                    let marker = pm_ext_history::STORE_MARKER;
                    fs::copy(live.join(marker), staged.join(marker)).map(drop)
                };
                let after = After {
                    key: key.clone(),
                    version: Some(Version::Folder {
                        who: Who::Person,
                        message: format!("Restored {turn}"),
                        always: true,
                    }),
                    ..After::default()
                };
                let write = ext_write::stage(
                    &history,
                    &held,
                    &profile.join("extensions"),
                    ID,
                    ext_write::Commit::Swap,
                    Some(&fill),
                    Some(after),
                )
                .unwrap();
                let finished = write.complete(&held, |_| Ok(())).unwrap();
                assert_eq!(finished, ext_write::Finished::Recorded);
            };
            std::thread::scope(|scope| {
                let reader = scope.spawn(|| {
                    while !done.load(Ordering::SeqCst) {
                        assert!(live.join("manifest.json").is_file());
                        assert!(live.join("lib/util.ts").is_file());
                    }
                });
                let writers = [
                    scope.spawn(agent),
                    scope.spawn(|| {
                        install_git(&store, &kernel, &profile, git::TWO, "1.1.0").unwrap();
                        install_git(&store, &kernel, &profile, git::THREE, "1.2.0").unwrap();
                    }),
                    scope.spawn(|| (0..TURNS).for_each(restore)),
                ];
                let ended: Vec<_> = writers.into_iter().map(|w| w.join()).collect();
                done.store(true, Ordering::SeqCst);
                reader.join().unwrap();
                assert!(ended.iter().all(|w| w.is_ok()), "{ended:?}");
            });
            let history = History::new(&profile);
            let log = history.log(&key, 200).unwrap();
            for turn in 0..TURNS {
                let run = format!("run-{turn}");
                let version = log.iter().find(|v| v.trailer("Change-Set") == Some(&run));
                let files = history.files(&key, version.unwrap().tree).unwrap();
                assert_eq!(files[&format!("agent-{turn}")].data, run.as_bytes());
                assert!(log.iter().any(|v| v.message == format!("Restored {turn}")));
            }
            for version in ["1.1.0", "1.2.0"] {
                let release = history.tag(&key, version).unwrap().unwrap();
                assert!(history.contains(&key, log[0].id, release).unwrap(), "{version}");
            }
            assert_eq!(marker_release(&profile), git::THREE);
            assert_eq!(kernel_version(&kernel), "1.2.0");
            let edited = history.record(&key, &live, &Author::person(None), "x").unwrap();
            assert_eq!(edited, None, "History's newest version is the folder");
            assert_eq!(journals(&profile), 0);
            only_live_folders(&profile);
        }
        /// Item 3: when the kernel refuses, the folder goes back as it was,
        /// and a retry succeeds; an uninstall the kernel refuses keeps the
        /// folder.
        #[test]
        fn a_refused_kernel_write_puts_the_folder_back_and_a_retry_succeeds() {
            let store = two_releases();
            let profile = store.dir.path().join("profile");
            let kernel = Refusing {
                kernel: Mutex::new(Kernel::new(KernelConfig::default())),
                refuse: AtomicBool::new(false),
            };
            install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
            fs::write(folder(&profile).join("notes.txt"), "mine").unwrap();
            let before = fingerprint(&folder(&profile));
            kernel.refuse.store(true, Ordering::SeqCst);
            assert!(install_git(&store, &kernel, &profile, git::TWO, "1.1.0").is_err());
            assert_eq!(fingerprint(&folder(&profile)), before);
            assert_eq!(kernel_version(&kernel), "1.0.0");
            assert!(uninstall(&kernel, &profile, ID).is_err());
            assert_eq!(fingerprint(&folder(&profile)), before);
            assert!(kernel.state().extensions[ID].installed);
            only_live_folders(&profile);
            assert_eq!(journals(&profile), 0);
            kernel.refuse.store(false, Ordering::SeqCst);
            assert_eq!(
                install_git(&store, &kernel, &profile, git::TWO, "1.1.0")
                    .unwrap()
                    .edits,
                Edits::Kept
            );
            assert_eq!(kernel_version(&kernel), "1.1.0");
            uninstall(&kernel, &profile, "synthetic-store").unwrap();
            assert!(!folder(&profile).exists());
            assert!(!kernel.state().extensions[ID].installed);
        }
        /// Item 3: an uninstall killed after the folder left, or after the
        /// kernel took it, settles on launch.
        #[test]
        fn an_uninstall_killed_midway_settles_on_launch() {
            for (step, gone) in [("swapped", false), ("committed", true)] {
                let store = two_releases();
                let profile = store.dir.path().join("profile");
                let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
                install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
                crash::at(Some(step));
                assert!(uninstall(&kernel, &profile, ID).is_err());
                crash::at(None);
                launch(&profile, &kernel);
                assert_eq!(folder(&profile).exists(), !gone, "{step}");
                assert_eq!(kernel.state().extensions[ID].installed, !gone, "{step}");
                assert_eq!(journals(&profile), 0);
            }
        }
        /// Item 3: the code a Store extension starts with is the release the
        /// kernel admitted.
        #[test]
        fn a_folder_that_isnt_the_admitted_release_doesnt_start() {
            let store = two_releases();
            let profile = store.dir.path().join("profile");
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
            let found = crate::discovery::scan(&[profile.join("extensions")]).remove(0);
            let marker = found.store.clone().unwrap();
            crate::store_host::adopt_folder(&kernel, "synthetic", &found, "", &marker).unwrap();
            let other = json!({"repoId": git::REPO, "releaseId": git::TWO});
            let error = crate::store_host::adopt_folder(&kernel, "synthetic", &found, "", &other)
                .unwrap_err();
            assert!(error.to_string().contains("aren't the release"), "{error}");
        }
        /// Item 2: access the page didn't show is never granted: the update
        /// is refused and nothing changes, and with the page's list it is
        /// granted exactly that.
        #[test]
        fn an_update_asking_for_access_its_page_didnt_show_is_refused() {
            let store = git::Store::new();
            store.publish(git::ONE, "1.0.0", &V1);
            store.publish_asking(git::TWO, "1.1.0", &V1, &["clipboard"]);
            let profile = store.dir.path().join("profile");
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
            let before = fingerprint(&folder(&profile));
            for page in [None, Some(shown(&[])), Some(shown(&["network"]))] {
                let error = install_showing(
                    &store,
                    &kernel,
                    &profile,
                    git::TWO,
                    "1.1.0",
                    page.as_deref(),
                )
                .unwrap_err()
                .to_string();
                let said = if page.is_none() { "use the clipboard" } else { "other access" };
                assert!(error.contains(said), "{error}");
                assert_eq!(fingerprint(&folder(&profile)), before);
                assert_eq!(kernel_version(&kernel), "1.0.0");
            }
            // More shown than the release declares isn't what it asks either.
            let more = shown(&["clipboard", "network"]);
            assert!(install_showing(&store, &kernel, &profile, git::TWO, "1.1.0", Some(&more)).is_err());
            let page = shown(&["clipboard"]);
            install_showing(&store, &kernel, &profile, git::TWO, "1.1.0", Some(&page)).unwrap();
            let state = KernelStoreAdapter::new(&kernel)
                .load(&pm_store_host::identity::ExtensionId::new(ID).unwrap())
                .unwrap()
                .unwrap();
            assert_eq!(
                state.permissions.keys().copied().collect::<Vec<_>>(),
                [Permission::Clipboard]
            );
        }
        /// Item 6: files History leaves out (`.git`, `node_modules`, very
        /// large files) stay in the folder through an update.
        #[test]
        fn an_update_keeps_the_files_history_leaves_out() {
            let store = two_releases();
            let profile = store.dir.path().join("profile");
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
            let live = folder(&profile);
            fs::create_dir_all(live.join(".git")).unwrap();
            fs::write(live.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
            fs::create_dir_all(live.join("node_modules/x")).unwrap();
            fs::write(live.join("node_modules/x/index.js"), "x").unwrap();
            fs::File::create(live.join("big.bin"))
                .unwrap()
                .set_len(33 * 1024 * 1024)
                .unwrap();
            let installed = install_git(&store, &kernel, &profile, git::TWO, "1.1.0").unwrap();
            assert_eq!(installed.edits, Edits::None);
            assert_eq!(
                fs::read_to_string(live.join("index.ts")).unwrap(),
                "export default 2\n"
            );
            assert_eq!(
                fs::read(live.join(".git/HEAD")).unwrap(),
                b"ref: refs/heads/main\n"
            );
            assert_eq!(
                fs::read(live.join("node_modules/x/index.js")).unwrap(),
                b"x"
            );
            assert_eq!(
                fs::metadata(live.join("big.bin")).unwrap().len(),
                33 * 1024 * 1024
            );
        }
        /// Item 7: when the edits can't be saved to History first, the
        /// update changes nothing.
        #[test]
        fn an_update_stops_when_edits_cant_be_saved_to_history_first() {
            let store = two_releases();
            let profile = store.dir.path().join("profile");
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
            fs::write(folder(&profile).join("lib/util.ts"), "mine\n").unwrap();
            let before = fingerprint(&folder(&profile));
            let stuck = profile
                .join("extension-history")
                .join(pm_ext_history::store_key(git::REPO, ID))
                .join("refs/heads/main.lock");
            // A folder there isn't a lock a crash left, which is cleared.
            fs::create_dir(&stuck).unwrap();
            let error = install_git(&store, &kernel, &profile, git::TWO, "1.1.0").unwrap_err();
            assert!(
                error.to_string().contains("couldn't be saved to History"),
                "{error}"
            );
            assert_eq!(fingerprint(&folder(&profile)), before);
            assert_eq!(kernel_version(&kernel), "1.0.0");
            fs::remove_dir(stuck).unwrap();
            install_git(&store, &kernel, &profile, git::TWO, "1.1.0").unwrap();
            assert_eq!(
                fs::read_to_string(folder(&profile).join("lib/util.ts")).unwrap(),
                "mine\n"
            );
        }
        /// Item 9: an install the shipped app made, whose host record came
        /// before any Store record (disabled here), gets its Store record and
        /// updates.
        #[test]
        fn a_shipped_app_install_with_only_a_host_record_updates() {
            let store = two_releases();
            let profile = store.dir.path().join("profile");
            let live = folder(&profile);
            fs::create_dir_all(live.join("lib")).unwrap();
            for (path, data) in V1 {
                fs::write(live.join(path), data).unwrap();
            }
            fs::write(
                live.join("manifest.json"),
                json!({"id":ID,"name":"Synthetic","version":"1.0.0","apiVersion":3,"permissions":[]}).to_string(),
            )
            .unwrap();
            fs::write(
                live.join(STORE_MARKER),
                json!({"repoId":git::REPO,"releaseId":git::ONE}).to_string(),
            )
            .unwrap();
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            kernel
                .transact(pm_kernel::state::StateTransaction {
                    ops: vec![pm_kernel::state::StateOp::Extension(
                        pm_kernel::state::ExtensionEntry {
                            id: ID.into(),
                            installed: true,
                            enabled: false,
                            version: "1.0.0".into(),
                            // What the shipped app's install saved.
                            source: pm_model::json::parse(
                                r#"{"hostRecord":{"trust":"store"},"storeRuntimeStorageV1":{"seen":true}}"#,
                            )
                            .unwrap(),
                        },
                    )],
                    ..Default::default()
                })
                .unwrap();
            claim_legacy_installs(&kernel, &profile, "synthetic");
            assert!(
                kernel.state().extensions[ID]
                    .source
                    .get(crate::store_kernel::SLOT)
                    .is_some()
            );
            install_git(&store, &kernel, &profile, git::TWO, "1.1.0").unwrap();
            assert_eq!(kernel_version(&kernel), "1.1.0");
            assert_eq!(marker_release(&profile), git::TWO);
            // Final review 14: its owner's release of the same listing
            // carries on with what it saved.
            let source = &kernel.state().extensions[ID].source;
            assert_eq!(
                source.get("storeRuntimeStorageV1").and_then(|s| s.get("seen")),
                Some(&pm_model::Value::Bool(true))
            );
        }
        /// Item 15: versions compare by number, as the registry allows them.
        #[test]
        fn a_version_with_leading_zeros_updates() {
            let store = git::Store::new();
            store.publish(git::ONE, "01.0.0", &V1);
            store.publish(
                git::TWO,
                "1.10.0",
                &[("index.ts", "export default 2\n"), V1[1]],
            );
            store.publish(git::THREE, "1.9.0", &V1);
            let profile = store.dir.path().join("profile");
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            install_git(&store, &kernel, &profile, git::ONE, "01.0.0").unwrap();
            install_git(&store, &kernel, &profile, git::TWO, "1.10.0").unwrap();
            assert!(install_git(&store, &kernel, &profile, git::THREE, "1.9.0").is_err());
            assert_eq!(kernel_version(&kernel), "1.10.0");
        }
        /// Item 13: a release installed from the archive is linked before
        /// the next update even though History knows an older release, so
        /// an untouched extension updates without a false clash.
        #[test]
        fn a_release_installed_from_the_archive_is_the_next_updates_starting_point() {
            let store = two_releases();
            store.publish(
                git::THREE,
                "1.2.0",
                &[
                    ("index.ts", "export default 2\n"),
                    ("lib/util.ts", "three\n"),
                ],
            );
            let profile = store.dir.path().join("profile");
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
            store.objects.store(false, Ordering::SeqCst);
            install_git(&store, &kernel, &profile, git::TWO, "1.1.0").unwrap();
            store.objects.store(true, Ordering::SeqCst);
            let installed = install_git(&store, &kernel, &profile, git::THREE, "1.2.0").unwrap();
            assert_eq!(installed.edits, Edits::None);
            assert_eq!(
                fs::read_to_string(folder(&profile).join("lib/util.ts")).unwrap(),
                "three\n"
            );
            let history = History::new(&profile);
            let key = pm_ext_history::store_key(git::REPO, "synthetic-store");
            let three = history.tag(&key, "1.2.0").unwrap().unwrap();
            assert_eq!(history.remote_head(&key).unwrap(), Some(three));
            assert!(history.tag(&key, "1.1.0").unwrap().is_some());
        }
        /// Item 1: full access and saved data belong to one publisher's
        /// code: another publisher's release under the same id gets
        /// neither. Saved data comes back with the first publisher; full
        /// access ends with the install it was given to.
        #[test]
        fn trust_and_saved_data_stay_with_their_publisher() {
            let root = tempfile::tempdir().unwrap();
            let profile = root.path().canonicalize().unwrap();
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            let mut trust = TrustStore::default();
            for (publisher, key, seed) in [
                ("publisher-a", "key-a", [7; 32]),
                ("publisher-b", "key-b", [8; 32]),
            ] {
                trust
                    .trust(
                        publisher.into(),
                        key.into(),
                        SigningKey::from_bytes(&seed).verifying_key(),
                    )
                    .unwrap();
            }
            let trust_of = || {
                let found = crate::discovery::scan(&[profile.join("extensions")]).remove(0);
                full_access(&kernel, &found)
            };
            let (a, bytes_a) = signed_by(
                "publisher-a",
                "key-a",
                [7; 32],
                "1.0.0",
                "release-a",
                b"export default 'a'",
            );
            install_verified(
                &kernel,
                &profile,
                "synthetic",
                &request("release-a", "1.0.0"),
                &a,
                &bytes_a,
                &trust,
            )
            .unwrap();
            // A release that doesn't ask for full access can't be given it.
            assert!(allow_full_access(&kernel, &profile, "synthetic", ID, "release-a").is_err());
            assert!(!trust_of());
            // Data publisher A's code saved.
            let mut entry = kernel.state().extensions[ID].clone();
            if let Some(source) = entry.source.as_object_mut() {
                source.insert(
                    "storeRuntimeStorageV1",
                    pm_model::json::parse(r#"{"k":"a"}"#).unwrap(),
                );
            }
            kernel
                .transact(pm_kernel::state::StateTransaction {
                    ops: vec![pm_kernel::state::StateOp::Extension(entry)],
                    ..Default::default()
                })
                .unwrap();
            uninstall(&kernel, &profile, "synthetic-store").unwrap();
            let (b, bytes_b) = signed_by(
                "publisher-b",
                "key-b",
                [8; 32],
                "1.0.0",
                "release-b",
                b"export default 'b'",
            );
            install_verified(
                &kernel,
                &profile,
                "synthetic",
                &request("release-b", "1.0.0"),
                &b,
                &bytes_b,
                &trust,
            )
            .unwrap();
            assert!(!trust_of());
            let storage = |kernel: &Mutex<Kernel>| {
                kernel.state().extensions[ID]
                    .source
                    .get("storeRuntimeStorageV1")
                    .map(pm_model::json::to_canonical_string)
            };
            assert_eq!(storage(&kernel), None);
            uninstall(&kernel, &profile, "synthetic-store").unwrap();
            let (a2, bytes_a2) = signed_by(
                "publisher-a",
                "key-a",
                [7; 32],
                "1.0.1",
                "release-a2",
                b"export default 'a2'",
            );
            install_verified(
                &kernel,
                &profile,
                "synthetic",
                &request("release-a2", "1.0.1"),
                &a2,
                &bytes_a2,
                &trust,
            )
            .unwrap();
            assert!(!trust_of());
            assert_eq!(storage(&kernel).as_deref(), Some(r#"{"k":"a"}"#));
        }
        fn archived_with(profile: &Path, file: &str) -> usize {
            fs::read_dir(profile.join("extensions/.archive"))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().join(file).is_file())
                .count()
        }
        /// Final review 4: a write undone after its folder went live keeps
        /// any save made in that folder (in the archive); an untouched one
        /// is removed. On a first install too. When the folder it replaced
        /// is gone, nothing is removed and the write waits for recovery.
        #[test]
        fn undoing_a_write_never_deletes_a_save_made_in_the_live_folder() {
            for edited in [true, false] {
                let store = two_releases();
                let profile = store.dir.path().join("profile");
                let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
                // A first install, killed once its folder is live.
                crash::at(Some("swapped"));
                assert!(install_git(&store, &kernel, &profile, git::ONE, "1.0.0").is_err());
                crash::at(None);
                if edited {
                    fs::write(folder(&profile).join("saved.ts"), "first").unwrap();
                }
                launch(&profile, &kernel);
                assert!(!folder(&profile).exists());
                assert_eq!(archived_with(&profile, "saved.ts"), usize::from(edited));
                // An update, killed the same way.
                install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
                crash::at(Some("swapped"));
                assert!(install_git(&store, &kernel, &profile, git::TWO, "1.1.0").is_err());
                crash::at(None);
                if edited {
                    fs::write(folder(&profile).join("saved.ts"), "second").unwrap();
                }
                launch(&profile, &kernel);
                assert_eq!(marker_release(&profile), git::ONE);
                assert!(!folder(&profile).join("saved.ts").exists());
                assert_eq!(archived_with(&profile, "saved.ts"), 2 * usize::from(edited));
                assert_eq!(journals(&profile), 0);
            }
            // The folder it replaced went missing: the live one stays.
            let store = two_releases();
            let profile = store.dir.path().join("profile");
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
            crash::at(Some("swapped"));
            assert!(install_git(&store, &kernel, &profile, git::TWO, "1.1.0").is_err());
            crash::at(None);
            fs::remove_dir_all(profile.join("extensions/.archive")).unwrap();
            let history = History::new(&profile);
            let held = history.lock().unwrap();
            let left = crate::ext_write::recover(&history, &held, Some(&kernel), None);
            assert_eq!(left, [ID]);
            drop(held);
            assert_eq!(marker_release(&profile), git::TWO);
            assert_eq!(journals(&profile), 1);
        }
        /// Final review 16: once the kernel took a release, a failure to
        /// write its history doesn't undo it: the install stands, says so,
        /// and the next launch finishes the history.
        #[test]
        fn a_history_failure_after_admission_keeps_the_install_and_finishes_on_launch() {
            let store = two_releases();
            let profile = store.dir.path().join("profile");
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
            crash::at(Some("history"));
            let installed = install_git(&store, &kernel, &profile, git::TWO, "1.1.0");
            crash::at(None);
            assert!(installed.unwrap().history_pending);
            assert_eq!(marker_release(&profile), git::TWO);
            assert_eq!(kernel_version(&kernel), "1.1.0");
            assert_eq!(journals(&profile), 1);
            let key = pm_ext_history::store_key(git::REPO, "synthetic-store");
            let history = History::new(&profile);
            assert_eq!(history.tag(&key, "1.1.0").unwrap(), None);
            launch(&profile, &kernel);
            assert_eq!(journals(&profile), 0);
            assert!(history.tag(&key, "1.1.0").unwrap().is_some());
            assert_eq!(
                history.record(&key, &folder(&profile), &Author::person(None), "x").unwrap(),
                None,
                "History's newest version is the folder"
            );
        }
        /// Final review 1: full access saved before it was bound to a
        /// release is never passed to what is installed now: dropped, so it
        /// asks again. Settings saved before they were tied still are.
        #[test]
        fn old_unbound_full_access_is_dropped_not_inherited() {
            let root = tempfile::tempdir().unwrap();
            let profile = root.path();
            fs::create_dir_all(folder(profile)).unwrap();
            fs::write(
                folder(profile).join(STORE_MARKER),
                json!({"repoId":"repo-a","releaseId":"r","publisher":"publisher-a"}).to_string(),
            )
            .unwrap();
            fs::write(
                profile.join("extensions-provenance.json"),
                json!({ID:{"trusted":true},"gone-one":{"trustedPublisher":"p","envKey":"local:1"}})
                    .to_string(),
            )
            .unwrap();
            crate::provenance::migrate(profile);
            let record = crate::provenance::read(profile);
            assert_eq!(record[ID], json!({"valuesPublisher":"publisher-a"}));
            assert_eq!(record["gone-one"], json!({"envKey":"local:1"}));
        }
        fn decision(kernel: &dyn StoreAuthority, permission: Permission) -> Option<pm_store_host::permission::PermissionDecision> {
            use pm_store_host::install::StoreKernel;
            KernelStoreAdapter::new(kernel)
                .load(&ExtensionId::new(ID).unwrap())
                .unwrap()
                .and_then(|state| state.permissions.get(&permission).cloned())
        }
        fn trusted(kernel: &dyn StoreAuthority, profile: &Path) -> bool {
            let found = crate::discovery::scan(&[profile.join("extensions")]).remove(0);
            full_access(kernel, &found)
        }
        /// Final review 1: full access is allowed for one release, in the
        /// write that activates it. An update that doesn't ask for it ends
        /// it, and the next release that asks for it asks again (Update All
        /// can't take it); after an uninstall, reinstalling asks again.
        #[test]
        fn full_access_holds_for_the_release_it_was_allowed_for_only() {
            let store = git::Store::new();
            store.publish_asking(git::ONE, "1.0.0", &V1, &["full-access"]);
            store.publish(git::TWO, "1.1.0", &V1);
            store.publish_asking(git::THREE, "1.2.0", &V1, &["full-access"]);
            let profile = store.dir.path().join("profile");
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            let asked = shown(&["full-access"]);
            // Shown on the page but not allowed: nothing installs.
            let refused = install_from(&store.source(), &kernel, &profile, "synthetic", &Request {
                release: git::ONE, repo: git::REPO, extension: ID, version: "1.0.0",
                declared: Some(&asked), approved: &[],
            });
            assert!(refused.unwrap_err().to_string().contains("full access"));
            assert!(!folder(&profile).exists());
            install_showing(&store, &kernel, &profile, git::ONE, "1.0.0", Some(&asked)).unwrap();
            assert!(trusted(&kernel, &profile));
            let allowed = decision(&kernel, Permission::FullAccess).unwrap();
            assert_eq!(allowed.release.as_deref(), Some(git::ONE));
            // 1.1.0 doesn't ask for it: its approval ends with that update.
            install_git(&store, &kernel, &profile, git::TWO, "1.1.0").unwrap();
            assert!(!trusted(&kernel, &profile));
            assert_eq!(decision(&kernel, Permission::FullAccess), None);
            // 1.2.0 asks again: an update with no approval is refused.
            let again = install_git(&store, &kernel, &profile, git::THREE, "1.2.0");
            assert!(again.is_err());
            assert_eq!(marker_release(&profile), git::TWO);
            install_showing(&store, &kernel, &profile, git::THREE, "1.2.0", Some(&asked)).unwrap();
            assert!(trusted(&kernel, &profile));
            // Uninstalling ends it in the same write; reinstalling asks.
            uninstall(&kernel, &profile, "synthetic-store").unwrap();
            assert_eq!(decision(&kernel, Permission::FullAccess), None);
            assert!(install_git(&store, &kernel, &profile, git::THREE, "1.2.0").is_err());
        }
        /// Final review 2: what an update asks is this Mac's record of the
        /// person's decisions, never the folder's manifest; a Deny stays.
        #[test]
        fn an_update_asks_by_recorded_decisions_and_keeps_denials() {
            let store = git::Store::new();
            store.publish(git::ONE, "1.0.0", &V1);
            store.publish_asking(git::TWO, "1.1.0", &V1, &["clipboard", "network"]);
            let profile = store.dir.path().join("profile");
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            install_git(&store, &kernel, &profile, git::ONE, "1.0.0").unwrap();
            // An edit here lists clipboard: nothing was decided about it.
            let manifest = folder(&profile).join("manifest.json");
            let mut edited: serde_json::Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
            edited["permissions"] = json!(["clipboard"]);
            fs::write(&manifest, edited.to_string()).unwrap();
            let found = crate::discovery::scan(&[profile.join("extensions")]).remove(0);
            assert_eq!(decided(&kernel, &found), Some(vec![]));
            // Declared on the page, but only network approved: refused.
            let both = shown(&["clipboard", "network"]);
            let refused = install_from(&store.source(), &kernel, &profile, "synthetic", &Request {
                release: git::TWO, repo: git::REPO, extension: ID, version: "1.1.0",
                declared: Some(&both), approved: &shown(&["network"]),
            });
            assert!(refused.unwrap_err().to_string().contains("clipboard"));
            // Clipboard denied before: it isn't asked, and stays denied.
            {
                use pm_store_host::{install::StoreKernel, permission::{Decision, PermissionDecision}};
                let mut adapter = KernelStoreAdapter::new(&kernel);
                let id = ExtensionId::new(ID).unwrap();
                let mut state = adapter.load(&id).unwrap().unwrap();
                let publisher = state.active.as_ref().unwrap().publisher.clone();
                state.permissions.insert(Permission::Clipboard, PermissionDecision {
                    publisher, decision: Decision::Deny, release: None,
                });
                let expected = state.revision;
                state.revision += 1;
                adapter.compare_exchange(&id, Some(expected), &state).unwrap();
            }
            install_from(&store.source(), &kernel, &profile, "synthetic", &Request {
                release: git::TWO, repo: git::REPO, extension: ID, version: "1.1.0",
                declared: Some(&both), approved: &shown(&["network"]),
            }).unwrap();
            use pm_store_host::permission::Decision;
            assert_eq!(decision(&kernel, Permission::Clipboard).unwrap().decision, Decision::Deny);
            assert_eq!(decision(&kernel, Permission::Network).unwrap().decision, Decision::Allow);
            let found = crate::discovery::scan(&[profile.join("extensions")]).remove(0);
            assert_eq!(decided(&kernel, &found), Some(shown(&["network", "clipboard"])));
        }
        /// Final review 6: what runs in a release's place (a version restored
        /// from History, an edit) holds only what its files declare; access
        /// they'd add waits for the person; full access asks again.
        #[test]
        fn files_running_in_a_releases_place_hold_what_they_declare_and_ask_for_more() {
            use pm_store_host::permission::{Admission, request};
            let store = git::Store::new();
            store.publish_asking(git::ONE, "1.0.0", &V1, &["network"]);
            store.publish_asking(git::TWO, "1.1.0", &V1, &["clipboard", "network"]);
            let profile = store.dir.path().join("profile");
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            let both = shown(&["clipboard", "network"]);
            install_showing(&store, &kernel, &profile, git::ONE, "1.0.0", Some(&shown(&["network"]))).unwrap();
            install_showing(&store, &kernel, &profile, git::TWO, "1.1.0", Some(&both)).unwrap();
            let id = ExtensionId::new(ID).unwrap();
            let admits = |p| request(&KernelStoreAdapter::new(&kernel), &id, p).unwrap();
            assert_eq!(admits(Permission::Clipboard), Admission::Granted);
            let manifest = folder(&profile).join("manifest.json");
            let write = |permissions: &[&str]| {
                let mut edited: serde_json::Value =
                    serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
                edited["permissions"] = json!(permissions);
                fs::write(&manifest, edited.to_string()).unwrap();
                fs::read(&manifest).unwrap()
            };
            let start = |graph: &str| {
                let found = crate::discovery::scan(&[profile.join("extensions")]).remove(0);
                let marker = found.store.clone().unwrap();
                crate::store_host::adopt_folder(&kernel, "synthetic", &found, graph, &marker)
            };
            // The earlier version restored: it declares network only.
            write(&["network"]);
            start("restored").unwrap();
            assert_eq!(admits(Permission::Clipboard), Admission::Denied);
            assert_eq!(admits(Permission::Network), Admission::Granted);
            // An edit asking to import files: not started until allowed.
            let more = write(&["network", "assets"]);
            assert!(start("edited").unwrap_err().to_string().contains("import files"));
            assert_eq!(restore_asks(&kernel, ID, &more), shown(&["assets"]));
            allow_restored(&kernel, ID, &more, &shown(&["assets"])).unwrap();
            start("edited").unwrap();
            assert_eq!(admits(Permission::Assets), Admission::Granted);
            // Full access is never carried over to other files: asked again.
            write(&["network", "full-access"]);
            start("trusted").unwrap();
            let found = crate::discovery::scan(&[profile.join("extensions")]).remove(0);
            assert!(!full_access(&kernel, &found));
            allow_full_access(&kernel, &profile, "synthetic", ID, git::TWO).unwrap();
            assert!(full_access(&kernel, &found));
            // The release's own files back: the release's grants again.
            write(&["clipboard", "network"]);
            start("release").unwrap();
            assert_eq!(admits(Permission::Clipboard), Admission::Granted);
            assert!(!full_access(&kernel, &found));
        }
        /// Final review 10: consent counts with the activation and removal
        /// with the uninstall: killed right after the kernel took either,
        /// the next launch has the approval, or none to reuse.
        #[test]
        fn a_crash_after_the_kernel_write_never_splits_consent_from_it() {
            let store = git::Store::new();
            store.publish_asking(git::ONE, "1.0.0", &V1, &["network", "full-access"]);
            let profile = store.dir.path().join("profile");
            let kernel = Mutex::new(Kernel::new(KernelConfig::default()));
            let asked = shown(&["network", "full-access"]);
            crash::at(Some("committed"));
            let killed = install_showing(&store, &kernel, &profile, git::ONE, "1.0.0", Some(&asked));
            crash::at(None);
            assert!(killed.is_err());
            launch(&profile, &kernel);
            assert_eq!(marker_release(&profile), git::ONE);
            assert!(trusted(&kernel, &profile));
            assert!(decision(&kernel, Permission::Network).is_some());
            crash::at(Some("committed"));
            assert!(uninstall(&kernel, &profile, ID).is_err());
            crash::at(None);
            launch(&profile, &kernel);
            assert!(!folder(&profile).exists());
            assert_eq!(decision(&kernel, Permission::FullAccess), None);
            assert!(install_git(&store, &kernel, &profile, git::ONE, "1.0.0").is_err());
        }
    }
}

/// Run in a release test build (`cargo test --release`): a shipped release
/// never runs on a local development cloud, whatever `PM_CLOUD_ORIGIN` says.
#[cfg(all(test, not(debug_assertions), not(feature = "dev-cloud-origin")))]
mod shipped {
    #[test]
    fn a_shipped_release_never_uses_a_local_cloud() {
        assert!(!super::LOCAL_CLOUD);
        assert_eq!(
            super::local_cloud_from(super::LOCAL_CLOUD, Some("http://127.0.0.1:8787")),
            None
        );
    }
}
