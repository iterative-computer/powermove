//! Publishing an extension from this Mac to the Store (S079–S082; v1.2.0
//! main/cloud/publish.ts). The folder is opened once (a linked folder is
//! refused, and every read is relative to that held directory, so swapping
//! the folder or a link inside it can't redirect a read) and its bytes are
//! frozen when the sheet opens: the checks, the confirmation's snapshot and
//! the upload all use those bytes, and the folder isn't read again. Secrets
//! block, waived random strings carry their reasons, undeclared permissions
//! refuse, and an extension must start the way a Store install runs it:
//! confined, in a throwaway host (`trial_confined`). Upload is the registry's git protocol: ask which
//! objects it lacks, send them as loose objects, then put the release.
//! Worker threads only.
use crate::cloud::Http;
use pm_services::surfaces::{
    publish_tree::{self, Input, Kind},
    publishing::{Draft, Finding, Plan, SandboxState},
};
use serde_json::{Value, json};
use std::{ffi::CString, fs::File, io::Read, os::fd::AsRawFd, path::Path};

/// What a publish needs after `prepare`, held on the worker side.
pub struct Prepared {
    pub plan: Plan,
    handle: String,
    publisher_id: String,
    /// The extension's folder, opened once without following links.
    root: File,
    /// Its files as `prepare` read and checked them: what publishes.
    inputs: Vec<Input>,
    /// The repository and its latest commit, when updating a listing.
    existing: Option<(String, Option<String>)>,
    /// The Store release a fork started from, on its first publish: the
    /// new listing's first commit descends from it, and its manifest names
    /// it in `forkedFrom`.
    origin: Option<Origin>,
    /// What every release of this listing names in `forkedFrom`.
    forked_from: Option<String>,
    /// The folder is another publisher's install, published as the
    /// person's fork: it stays the working copy of what it was installed
    /// from (it updates from there), so the fork's version and lineage go
    /// only into what uploads, never into its manifest.
    fork: bool,
    /// The folder's files as read, as a tree: what it holds after publishing.
    folder_tree: String,
    /// Why it didn't start in the sandbox, in plain words.
    pub sandbox_problem: Option<String>,
}
/// How the publish check starts an extension's files: confined, as a
/// Store install runs (`pm_compat_runner::host::trial_confined`).
pub type Trial<'a> = &'a dyn Fn(&str, &[(String, Vec<u8>)]) -> Result<(), String>;
/// The check as the app runs it.
pub fn trial(id: &str, files: &[(String, Vec<u8>)]) -> Result<(), String> {
    let within = std::time::Duration::from_secs(20);
    pm_compat_runner::host::trial_confined(id, files, within, &|kernel, host, record| {
        mount_trial(kernel, host, record, within).map(drop)
    })
}
/// A v4 surface starts in a throwaway panel host, confined as the app
/// mounts a Store install: its `activate` runs, and what it registered or a
/// throw is the answer.
pub(crate) fn mount_trial(
    kernel: &pm_kernel::KernelHandle,
    host: &pm_compat_runner::host::ExtensionHost,
    record: &Value,
    within: std::time::Duration,
) -> Result<Vec<pm_protocol::definitions::DefinitionSnapshot>, String> {
    use pm_compat_runner::host::plain_error;
    let couldnt = "Powermove couldn’t try it in the sandbox. Try again.";
    let id = record["id"].as_str().unwrap_or_default();
    let panels =
        pm_builtins::Builtins::new(kernel.clone(), "trial", || {}).map_err(|_| couldnt.to_owned())?;
    panels.confine_store(host.store_admission());
    let ticket = panels
        .mount_extension(id, &record["graph"], None)
        .map_err(|error| plain_error(&format!("{error:?}")))?;
    let deadline = std::time::Instant::now() + within;
    let result = loop {
        if let Some(result) = ticket.try_take() {
            let started = result.map_err(|error| plain_error(&format!("{error:?}")));
            break started.and_then(|_| crate::extension_authoring::registered(&kernel.state()));
        }
        if std::time::Instant::now() >= deadline {
            break Err("It didn’t finish starting in the sandbox.".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    panels.unmount_extension(id);
    result
}
/// The Store release a fork started from.
struct Origin {
    release: String,
    commit: String,
    /// `handle/id@version`, as the published manifest's `forkedFrom`.
    forked_from: String,
}
/// The frozen release a confirmation names.
pub struct Frozen {
    pub coordinate: String,
    /// The listing's name, as people see it.
    pub name: String,
    pub version: String,
    pub tree_sha: String,
    pub files: usize,
    pub bytes: usize,
    objects: Vec<publish_tree::Object>,
    commit_sha: String,
    body: Value,
    local_manifest: Option<(Vec<u8>, Vec<u8>)>,
}
impl Frozen {
    /// `Publish My Glow 1.2.0?`, then what goes live, in plain words.
    pub fn confirmation(&self) -> (String, String) {
        (
            format!("Publish {} {}?", self.name, self.version),
            format!(
                "Anyone on the Store can install this version. It has {} {}, {}.",
                self.files,
                if self.files == 1 { "file" } else { "files" },
                size_text(self.bytes)
            ),
        )
    }
}
fn size_text(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} bytes")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.)
    } else {
        format!("{:.1} MB", bytes as f64 / 1024. / 1024.)
    }
}

const UNREADABLE: &str = "Powermove couldn’t read this extension’s folder.";
fn name(text: &str) -> std::io::Result<CString> {
    CString::new(text).map_err(|_| std::io::ErrorKind::InvalidInput.into())
}
/// `name` in the directory `dir`, never through a link.
fn open_at(dir: &File, name: &CString, flags: i32) -> std::io::Result<File> {
    use std::os::fd::FromRawFd;
    // SAFETY: `name` is NUL-terminated; a returned descriptor is owned here.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o644 as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}
/// `<profile>/extensions/<id>`, held open. A link in its place is refused.
fn open_folder(profile: &Path, id: &str) -> Result<File, String> {
    let extensions = File::open(profile.join("extensions")).map_err(|_| UNREADABLE)?;
    let folder = open_at(
        &extensions,
        &name(id).map_err(|_| UNREADABLE)?,
        libc::O_RDONLY | libc::O_DIRECTORY,
    );
    match folder {
        Ok(folder) => Ok(folder),
        // Only for the sentence: the open above already refused it.
        Err(_)
            if std::fs::symlink_metadata(profile.join("extensions").join(id))
                .is_ok_and(|m| m.file_type().is_symlink()) =>
        {
            Err("This extension’s folder is a link. Only a real folder can be published.".into())
        }
        Err(_) => Err(UNREADABLE.into()),
    }
}
/// An entry's type without following it, when the directory didn't say.
fn kind_at(dir: &File, entry: &CString) -> u8 {
    // SAFETY: `stat` is plain data filled by the call.
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    let found = unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            entry.as_ptr(),
            &mut stat,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    match stat.st_mode & libc::S_IFMT {
        _ if found != 0 => libc::DT_UNKNOWN,
        libc::S_IFDIR => libc::DT_DIR,
        libc::S_IFREG => libc::DT_REG,
        _ => libc::DT_LNK,
    }
}
/// The names in an open directory.
fn names(dir: &File) -> std::io::Result<Vec<(String, u8)>> {
    // SAFETY: fdopendir owns the duplicate and closedir releases it.
    let fd = unsafe { libc::dup(dir.as_raw_fd()) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() {
        let e = std::io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(e);
    }
    unsafe { libc::rewinddir(stream) };
    let mut out = Vec::new();
    loop {
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            break;
        }
        let entry = unsafe { &*entry };
        let text = unsafe { std::ffi::CStr::from_ptr(entry.d_name.as_ptr()) };
        out.push((text.to_string_lossy().into_owned(), entry.d_type));
    }
    unsafe { libc::closedir(stream) };
    Ok(out)
}
/// Every regular file under the held folder (links, dot names and
/// `node_modules` are skipped; nothing is reached through a link).
fn read_folder(root: &File) -> Result<Vec<Input>, String> {
    fn walk(
        dir: &File,
        prefix: &str,
        out: &mut Vec<Input>,
        total: &mut usize,
    ) -> std::io::Result<()> {
        for (entry, kind) in names(dir)? {
            if entry.starts_with('.') || entry == "node_modules" || kind == libc::DT_LNK {
                continue;
            }
            let path = format!("{prefix}{entry}");
            let c = name(&entry)?;
            let kind = if kind == libc::DT_UNKNOWN {
                kind_at(dir, &c)
            } else {
                kind
            };
            if kind == libc::DT_DIR {
                walk(
                    &open_at(dir, &c, libc::O_RDONLY | libc::O_DIRECTORY)?,
                    &format!("{path}/"),
                    out,
                    total,
                )?;
            } else if kind == libc::DT_REG {
                // Opened without following a link, then checked by its
                // descriptor: a file swapped for a link or a folder fails.
                let file = open_at(dir, &c, libc::O_RDONLY | libc::O_NONBLOCK)?;
                if !file.metadata()?.is_file() {
                    return Err(std::io::ErrorKind::InvalidInput.into());
                }
                let mut bytes = Vec::new();
                file.take((publish_tree::MAX_FILE_BYTES + 1) as u64)
                    .read_to_end(&mut bytes)?;
                *total += bytes.len();
                if bytes.len() > publish_tree::MAX_FILE_BYTES
                    || *total > publish_tree::MAX_TREE_BYTES
                    || out.len() == publish_tree::MAX_FILES
                {
                    let problem = if bytes.len() > publish_tree::MAX_FILE_BYTES {
                        publish_tree::SnapshotProblem::FileTooLarge
                    } else if out.len() == publish_tree::MAX_FILES {
                        publish_tree::SnapshotProblem::TooManyFiles
                    } else {
                        publish_tree::SnapshotProblem::TreeTooLarge
                    };
                    return Err(std::io::Error::other(problem.text(&path)));
                }
                out.push(Input { path, bytes });
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, "", &mut out, &mut 0).map_err(|error| {
        if error.kind() == std::io::ErrorKind::Other {
            error.to_string()
        } else {
            UNREADABLE.into()
        }
    })?;
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}
/// What blocks a publish of exactly these files: unwaived secrets (with the
/// random-looking values that carry a reason), and undeclared permissions.
struct Checks {
    blocked: Vec<Value>,
    permissions: Vec<Value>,
    dynamic: Vec<String>,
    waivable: Vec<Finding>,
    reasons: Vec<(String, String)>,
}
fn check(inputs: &[Input], manifest: &Value) -> Checks {
    let texts: Vec<(String, String)> = inputs
        .iter()
        .filter_map(|i| Some((i.path.clone(), String::from_utf8(i.bytes.clone()).ok()?)))
        .collect();
    let secrets: Vec<_> = inputs
        .iter()
        .flat_map(|input| publish_tree::scan_file(&input.path, &input.bytes))
        .collect();
    let waivable = |f: &&publish_tree::Finding| !f.is_key();
    Checks {
        blocked: secrets
            .iter()
            .filter(|f| f.waived.is_none() && !waivable(f))
            .map(|f| json!({"path":f.path,"line":f.line,"kind":f.kind}))
            .collect(),
        permissions: publish_tree::permission_findings(&texts, manifest)
            .into_iter()
            .map(|(path, line, needs, text)| json!({"path":path,"line":line,"needs":needs,"text":text}))
            .collect(),
        dynamic: publish_tree::dynamic_imports(&texts)
            .into_iter()
            .map(|(path, line)| format!("{path}:{line}"))
            .collect(),
        waivable: secrets
            .iter()
            .filter(waivable)
            .map(|f| Finding { path: f.path.clone(), line: f.line })
            .collect(),
        reasons: secrets
            .iter()
            .filter_map(|f| Some((format!("{}:{}", f.path, f.line), f.waived.clone()?)))
            .collect(),
    }
}
fn manifest_of(inputs: &[Input]) -> Option<Value> {
    inputs
        .iter()
        .find(|i| i.path == "manifest.json")
        .and_then(|i| serde_json::from_slice(&i.bytes).ok())
}
pub(crate) fn provenance(profile: &Path) -> Value {
    pm_compat_runner::provenance::read(profile)
}
use pm_compat_runner::provenance::change as change_provenance;

fn bump(version: &str) -> String {
    let mut parts: Vec<u64> = version.split('.').filter_map(|p| p.parse().ok()).collect();
    if parts.len() != 3 {
        return "1.0.0".into();
    }
    parts[2] += 1;
    format!("{}.{}.{}", parts[0], parts[1], parts[2])
}

/// Reads the folder, the account and the Store's page for this extension,
/// and starts it confined with `trial`.
/// Publishing while signed out: the Store shows it with a Sign In button.
pub const SIGN_IN: &str = "Sign in to publish.";
const UNREACHABLE: &str = "Can’t reach the Store. Check your connection and try again.";
/// Why the account couldn't be read: signed out (or the session was
/// refused) asks to sign in; the Store not answering says so, never
/// "Sign in" to someone who is signed in.
fn account_error(error: pm_services::ServiceError) -> String {
    use pm_services::ServiceErrorCode as Code;
    match error.code {
        Code::PermissionDenied => SIGN_IN.to_owned(),
        // The session couldn't be read on this Mac.
        Code::Unavailable if error.to_string() == "keychain" => SIGN_IN.to_owned(),
        _ => UNREACHABLE.to_owned(),
    }
}
pub fn prepare(
    http: &mut Http,
    profile: &Path,
    id: &str,
    trial: Trial,
) -> Result<Prepared, String> {
    if !pm_compat_runner::manifest::extension_id(id) {
        return Err("That extension isn’t on this Mac.".into());
    }
    let root = open_folder(profile, id)?;
    let inputs = read_folder(&root)?;
    // The Store's install marker is a dot file, so it isn't among the inputs.
    let marker = read_marker(&root);
    let me = http
        .call("GET", "/v1/me", None, true)
        .map_err(account_error)?;
    let (Some(handle), Some(publisher_id)) = (
        me["publisher"]["handle"].as_str(),
        me["publisher"]["id"].as_str(),
    ) else {
        return Err("Choose a handle in Settings › Accounts before you publish.".into());
    };
    let manifest = manifest_of(&inputs)
        .ok_or("This extension’s manifest.json isn’t valid JSON. Fix it and try again.")?;
    if manifest["id"] != id {
        return Err(format!(
            "manifest.json says its id is “{}”, but its folder is “{id}”. Make them match.",
            manifest["id"].as_str().unwrap_or("")
        ));
    }
    // An install of someone else's listing, edited here, publishes as the
    // person's own listing that records where it started (a fork). The
    // folder still updates from the original (an update merges with these
    // edits through History) and publishes its next versions to theirs.
    let forked = marker
        .as_ref()
        .filter(|marker| marker["publisher"].as_str() != Some(publisher_id));
    let record = &provenance(profile)[id]["published"];
    // Every release this app could publish over, apiVersion 4 ones too, read
    // as their owner: withdrawn ones and the listing's head included.
    let api = pm_services::store::EXTENSION_API;
    let detail = match http.call("GET", &format!("/v1/store/x/{handle}/{id}?api={api}"), None, true) {
        Ok(detail) => Some(detail),
        Err(e) if e.code == pm_services::ServiceErrorCode::NotFound => None,
        Err(_) => return Err("Can’t reach the Store. Check your connection and try again.".into()),
    };
    let existing = detail.as_ref().map(|d| existing_repo(d, record));
    let last_version = detail
        .as_ref()
        .and_then(|d| {
            d["latest"]["version"]
                .as_str()
                .or_else(|| d["releases"][0]["version"].as_str())
        })
        .map(str::to_owned);
    let snapshot = publish_tree::snapshot(&inputs).map_err(|(p, path)| p.text(&path))?;
    let origin = match (&detail, forked) {
        (Some(_), _) => None,
        (None, Some(marker)) => Some(installed_origin(http, marker, &snapshot.tree_sha)?),
        (None, None) => store_origin(http, &manifest)?,
    };
    let forked_from = match (&detail, &origin) {
        (Some(detail), _) => lineage(detail),
        (None, Some(origin)) => Some(origin.forked_from.clone()),
        (None, None) => None,
    };
    let checks = check(&inputs, &manifest);
    let full_access = manifest["permissions"]
        .as_array()
        .is_some_and(|p| p.iter().any(|p| p == "full-access"));
    let sandbox_problem = if full_access {
        None
    } else {
        let files: Vec<(String, Vec<u8>)> = inputs
            .iter()
            .map(|input| (input.path.clone(), input.bytes.clone()))
            .collect();
        trial(id, &files).err()
    };
    let plan = Plan {
        local_id: id.into(),
        coordinate: format!("{handle}/{id}"),
        suggested_version: match detail.as_ref().and_then(highest_version) {
            Some(highest) => bump(&highest),
            None => manifest["version"].as_str().unwrap_or("1.0.0").to_owned(),
        },
        last_version,
        withdrawn: detail.as_ref().map(withdrawn).unwrap_or_default(),
        first_publish: detail.is_none(),
        listing: if let Some(detail) = &detail {
            json!({"name":detail["name"],"tagline":detail["tagline"],"category":detail["category"],
                "about":detail["about"],"licence":detail["licence"]})
        } else {
            let description = manifest["description"].as_str().unwrap_or("");
            let tagline: String = description
                .chars()
                .scan(0, |count, ch| {
                    *count += ch.len_utf16();
                    (*count <= 160).then_some(ch)
                })
                .collect();
            json!({"name":manifest["name"],"tagline":tagline,"category":category(&manifest),"about":description})
        },
        blocked_findings: checks.blocked,
        permission_findings: checks.permissions,
        dynamic_imports: checks.dynamic,
        waivable_findings: checks.waivable,
        sandbox: if full_access {
            SandboxState::FullAccess
        } else if sandbox_problem.is_none() {
            SandboxState::Passed
        } else {
            SandboxState::Failed
        },
    };
    Ok(Prepared {
        plan,
        handle: handle.into(),
        publisher_id: publisher_id.into(),
        root,
        inputs,
        existing,
        origin,
        forked_from,
        fork: forked.is_some(),
        folder_tree: snapshot.tree_sha,
        sandbox_problem,
    })
}
/// The release a listing's lineage names, as `forkedFrom` writes it.
fn lineage(detail: &Value) -> Option<String> {
    let from = &detail["forkedFrom"];
    Some(format!(
        "{}/{}@{}",
        from["handle"].as_str()?,
        from["slug"].as_str()?,
        from["version"].as_str()?
    ))
}
/// The highest version a listing ever published, withdrawn ones too: no
/// later release may reuse or go under it.
fn highest_version(detail: &Value) -> Option<String> {
    detail["releases"]
        .as_array()
        .into_iter()
        .flatten()
        .chain([&detail["latest"]])
        .filter_map(|release| release["version"].as_str())
        .fold(None, |highest: Option<&str>, version| match highest {
            Some(h) if !pm_compat_runner::store_install::newer(version, h) => Some(h),
            _ => Some(version),
        })
        .map(str::to_owned)
}
/// The versions a listing published and withdrew.
fn withdrawn(detail: &Value) -> Vec<String> {
    detail["releases"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|release| !release["yankedAt"].is_null())
        .filter_map(|release| release["version"].as_str().map(str::to_owned))
        .collect()
}
fn read_marker(root: &File) -> Option<Value> {
    let file = open_at(
        root,
        &name(pm_compat_runner::store_host::STORE_MARKER).ok()?,
        libc::O_RDONLY | libc::O_NONBLOCK,
    )
    .ok()?;
    serde_json::from_reader::<_, Value>(file.take(64 * 1024)).ok()
}
/// The Store release an installed folder came from: a fork's first commit
/// descends from it. Unedited, there's nothing to share.
fn installed_origin(http: &mut Http, marker: &Value, tree_sha: &str) -> Result<Origin, String> {
    let release = marker["releaseId"]
        .as_str()
        .filter(|release| uuid_like(release))
        .ok_or("This extension’s Store record can’t be read.")?;
    let api = pm_services::store::EXTENSION_API;
    let record = http
        .call("GET", &format!("/v1/store/releases/{release}?api={api}"), None, false)
        .map_err(|e| match e.code {
            pm_services::ServiceErrorCode::NotFound => {
                "The version this started from isn’t on the Store anymore.".to_owned()
            }
            _ => "Can’t reach the Store. Check your connection and try again.".to_owned(),
        })?;
    if record["treeSha"].as_str() == Some(tree_sha) {
        return Err(format!(
            "This is {} {} as its maker published it. Change it first, then publish your version.",
            record["manifest"]["name"].as_str().unwrap_or("the extension"),
            record["version"].as_str().unwrap_or_default()
        ));
    }
    let unreadable = "The version this started from can’t be read.";
    let field = |key: &str| record[key].as_str().ok_or(unreadable);
    Ok(Origin {
        release: release.to_owned(),
        commit: field("commitSha")?.to_owned(),
        forked_from: format!("{}/{}@{}", field("handle")?, field("slug")?, field("version")?),
    })
}
fn uuid_like(s: &str) -> bool {
    s.len() == 36 && s.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
}
/// The Store release a manifest's `forkedFrom` (`handle/id@version`) names.
/// `None` for an extension that isn't a Store fork.
fn store_origin(http: &mut Http, manifest: &Value) -> Result<Option<Origin>, String> {
    let forked_from = manifest["forkedFrom"].as_str().unwrap_or_default();
    let Some((origin, version)) = Some(forked_from)
        .and_then(|from| from.rsplit_once('@'))
        .filter(|(_, version)| pm_compat_runner::store_install::release_version(version).is_some())
    else {
        return Ok(None);
    };
    let Some((handle, slug)) = origin.split_once('/') else {
        return Ok(None);
    };
    let named = |s: &str| {
        s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    if !named(handle) || !named(slug) {
        return Ok(None);
    }
    let missing = || {
        format!(
            "This extension started from {handle}/{slug} {version}, which isn’t on the Store. Fix forkedFrom in manifest.json and try again."
        )
    };
    let api = pm_services::store::EXTENSION_API;
    let detail = http
        .call(
            "GET",
            &format!("/v1/store/x/{handle}/{slug}?api={api}"),
            None,
            false,
        )
        .map_err(|e| match e.code {
            pm_services::ServiceErrorCode::NotFound => missing(),
            _ => "Can’t reach the Store. Check your connection and try again.".into(),
        })?;
    detail["releases"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|release| release["version"] == version)
        .and_then(|release| {
            Some(Origin {
                release: release["id"].as_str()?.to_owned(),
                commit: release["commitSha"].as_str()?.to_owned(),
                forked_from: forked_from.to_owned(),
            })
        })
        .map(Some)
        .ok_or_else(missing)
}
pub(crate) fn local_tree_changed(profile: &Path, id: &str, published_tree: &str) -> bool {
    open_folder(profile, id)
        .and_then(|root| read_folder(&root))
        .and_then(|inputs| {
            publish_tree::snapshot(&inputs).map_err(|(problem, path)| problem.text(&path))
        })
        .map_or(true, |snapshot| snapshot.tree_sha != published_tree)
}

/// Admit a folder through the same bounded snapshot rules as publishing.
pub(crate) fn import_folder(profile: &Path, selected: &Path) -> Result<String, String> {
    use std::os::unix::ffi::OsStrExt;
    let parent = selected.parent().ok_or(UNREADABLE)?;
    let folder = selected.file_name().ok_or(UNREADABLE)?;
    let parent = File::open(parent).map_err(|_| UNREADABLE)?;
    let root = open_at(
        &parent,
        &CString::new(folder.as_bytes()).map_err(|_| UNREADABLE)?,
        libc::O_RDONLY | libc::O_DIRECTORY,
    )
    .map_err(|_| UNREADABLE)?;
    if open_at(
        &root,
        &name(pm_compat_runner::store_host::STORE_MARKER).map_err(|_| UNREADABLE)?,
        libc::O_RDONLY,
    )
    .is_ok()
    {
        return Err("Only extensions made on this Mac can be published.".into());
    }
    let inputs = read_folder(&root)?;
    let manifest = manifest_of(&inputs).ok_or("This folder needs a valid manifest.json.")?;
    let manifest = pm_compat_runner::manifest::parse(&manifest)?;
    let id = manifest["id"]
        .as_str()
        .ok_or("The extension needs an id in manifest.json.")?;
    publish_tree::snapshot(&inputs).map_err(|(problem, path)| problem.text(&path))?;
    let added = pm_compat_runner::ext_write::add(profile, id, &|staged| {
        for input in &inputs {
            let path = staged.join(&input.path);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, &input.bytes)?;
        }
        Ok(())
    });
    if !added.map_err(|_| UNREADABLE)? {
        return Err("An extension with that id is already on this Mac.".into());
    }
    pm_compat_runner::host::rescan_all();
    Ok(manifest["name"].as_str().unwrap_or(id).to_owned())
}

/// A first listing's category, from what the manifest contributes.
pub(crate) fn category(manifest: &Value) -> &'static str {
    let contributes = &manifest["contributes"];
    [
        "effects",
        "transitions",
        "layers",
        "themes",
        "panels",
        "tools",
    ]
    .into_iter()
    .find(|kind| {
        contributes.get(*kind).is_some()
            || contributes
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(*kind)))
    })
    // The Store files a whole-window interface under panels.
    .unwrap_or(if pm_mcp::extensions::is_window_manifest(manifest) { "panels" } else { "commands" })
}
/// Waivers carry the reason the code gives (`// powermove-secret-ok: …`).
pub fn draft_reasons(prepared: &Prepared, draft: &mut Draft) {
    let manifest = manifest_of(&prepared.inputs).unwrap_or_default();
    draft
        .reasons
        .extend(check(&prepared.inputs, &manifest).reasons);
}
/// The release to upload for a validated form: the files `prepare` read,
/// with the form's version in manifest.json, checked again as they upload.
pub fn freeze(prepared: &Prepared, form: &Value, now: u64) -> Result<Frozen, String> {
    let version = form["version"].as_str().unwrap_or_default().to_owned();
    let mut inputs: Vec<Input> = prepared
        .inputs
        .iter()
        .map(|i| Input {
            path: i.path.clone(),
            bytes: i.bytes.clone(),
        })
        .collect();
    // A fork's releases name where it started. Its folder keeps what it
    // was installed from in its manifest: only what uploads says so.
    let forked_from = prepared.forked_from.as_deref();
    let mut local_manifest = None;
    if let Some(input) = inputs.iter_mut().find(|i| i.path == "manifest.json") {
        let mut raw: Value = serde_json::from_slice(&input.bytes)
            .map_err(|_| "manifest.json isn’t valid JSON. Fix it and try again.")?;
        let names_origin = forked_from.is_none_or(|from| raw["forkedFrom"] == from);
        if raw["version"] != version.as_str() || !names_origin {
            raw["version"] = json!(version);
            if let Some(from) = forked_from {
                raw["forkedFrom"] = json!(from);
            }
            let text = publish_tree::manifest_text(&raw).into_bytes();
            if !prepared.fork {
                local_manifest = Some((input.bytes.clone(), text.clone()));
            }
            input.bytes = text;
        }
    }
    let manifest = manifest_of(&inputs).unwrap_or_default();
    let checks = check(&inputs, &manifest);
    let mut plan = prepared.plan.clone();
    plan.blocked_findings = checks.blocked;
    plan.permission_findings = checks.permissions;
    plan.dynamic_imports = checks.dynamic;
    if let Some(problem) = plan_problem(&plan) {
        return Err(problem);
    }
    let snap = publish_tree::snapshot(&inputs).map_err(|(p, path)| p.text(&path))?;
    let coordinate = prepared.plan.coordinate.clone();
    let parent = match &prepared.existing {
        Some(existing) => existing.1.as_deref(),
        None => prepared.origin.as_ref().map(|origin| origin.commit.as_str()),
    };
    let commit = publish_tree::encode_commit(
        &snap.tree_sha,
        parent,
        &prepared.handle,
        now,
        &format!("{coordinate} {version}"),
    );
    let commit_sha = publish_tree::hash_object(Kind::Commit, &commit);
    let mut objects = snap.objects;
    objects.push(publish_tree::Object {
        sha: commit_sha.clone(),
        kind: Kind::Commit,
        body: commit,
    });
    let mut body = form.clone();
    body["commitSha"] = json!(commit_sha);
    if let Some(origin) = prepared
        .origin
        .as_ref()
        .filter(|_| prepared.existing.is_none())
    {
        body["originReleaseId"] = json!(origin.release);
    }
    if !prepared.plan.first_publish {
        let plan = &prepared.plan.listing;
        body["listing"] = json!({
            "name": plan["name"], "tagline": plan["tagline"], "category": plan["category"],
            "licence": plan["licence"].as_str().unwrap_or("MIT"),
        });
        if let Some(about) = plan["about"].as_str() {
            body["listing"]["about"] = json!(about);
        }
    }
    let name = body["listing"]["name"]
        .as_str()
        .or_else(|| prepared.plan.listing["name"].as_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(prepared.plan.local_id.as_str())
        .trim()
        .to_owned();
    Ok(Frozen {
        coordinate,
        name,
        version,
        tree_sha: snap.tree_sha,
        files: snap.files.len(),
        bytes: snap.total_bytes,
        objects,
        commit_sha,
        body,
        local_manifest,
    })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    Uploading(Option<(usize, usize)>),
    Publishing,
}

/// Uploads what the registry lacks, puts the release (again once if its
/// objects were collected meanwhile), and records it on this Mac.
#[cfg(test)]
pub fn upload(
    http: &mut Http,
    profile: &Path,
    prepared: &Prepared,
    frozen: Frozen,
) -> Result<String, String> {
    upload_with_progress(http, profile, prepared, frozen, |_| {})
}

pub(crate) fn upload_with_progress(
    http: &mut Http,
    profile: &Path,
    prepared: &Prepared,
    frozen: Frozen,
    mut progress: impl FnMut(Progress),
) -> Result<String, String> {
    let offline = |_| "Can’t reach the Store. Check your connection and try again.".to_owned();
    let mut release = None;
    for attempt in 0..2 {
        progress(Progress::Uploading(None));
        let shas: Vec<&str> = frozen.objects.iter().map(|o| o.sha.as_str()).collect();
        let mut missing = std::collections::BTreeSet::new();
        for chunk in shas.chunks(1000) {
            let mut body = json!({ "shas": chunk });
            if let Some((repo, ..)) = &prepared.existing {
                body["repoId"] = json!(repo);
            }
            let answer = http
                .call("POST", "/v1/objects/missing", Some(body), true)
                .map_err(offline)?;
            for sha in answer["missing"].as_array().into_iter().flatten() {
                missing.extend(sha.as_str().map(str::to_owned));
            }
        }
        let blobs: std::collections::HashSet<&str> = frozen
            .objects
            .iter()
            .filter(|object| object.kind == Kind::Blob && missing.contains(&object.sha))
            .map(|object| object.sha.as_str())
            .collect();
        let mut uploaded = 0;
        if !blobs.is_empty() {
            progress(Progress::Uploading(Some((uploaded, blobs.len()))));
        }
        let parts: Vec<(String, Vec<u8>)> = frozen
            .objects
            .iter()
            .filter(|o| missing.contains(&o.sha))
            .map(|o| (o.sha.clone(), publish_tree::encode_loose(o.kind, &o.body)))
            .collect();
        for batch in batches(parts) {
            let answer = http.multipart("/v1/objects", &batch).map_err(offline)?;
            if let Some(code) = answer["rejected"][0]["code"].as_str() {
                return Err(format!(
                    "The Store refused one of the files ({code}). Try again."
                ));
            }
            let before = uploaded;
            uploaded += batch
                .iter()
                .filter(|(sha, _)| blobs.contains(sha.as_str()))
                .count();
            if uploaded != before {
                progress(Progress::Uploading(Some((uploaded, blobs.len()))));
            }
        }
        let path = format!(
            "/v1/repos/{}/{}/releases",
            prepared.handle, prepared.plan.local_id
        );
        progress(Progress::Publishing);
        match http.call("PUT", &path, Some(frozen.body.clone()), true) {
            Ok(answer) => {
                release = Some(answer);
                break;
            }
            Err(e)
                if attempt == 0
                    && matches!(
                        e.to_string().as_str(),
                        "api:object_missing" | "api:commit_missing"
                    ) => {}
            Err(e) => return Err(explain(&e.to_string())),
        }
    }
    let release = release.ok_or("The Store didn’t take the release. Try again.")?;
    let release_id = release["release"]["id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let repo = release["repo"]["repoId"].as_str().unwrap_or_default().to_owned();
    // The folder's files as they are after this: what changes since show
    // against (a fork's folder kept its own manifest).
    let folder_tree = if prepared.fork {
        &prepared.folder_tree
    } else {
        &frozen.tree_sha
    };
    let _ = change_provenance(profile, |record| {
        record[&prepared.plan.local_id]["published"] = json!({
            "repoId": repo, "releaseId": release_id,
            "version": frozen.version, "commitSha": frozen.commit_sha,
            "ownerPublisherId": prepared.publisher_id, "coordinate": frozen.coordinate,
            "publishedTreeSha": folder_tree
        });
    });
    // Under the lock every write to an extension folder holds: the
    // published version goes back into manifest.json, unless it was edited
    // meanwhile (an edit wins), and History links the release.
    let history = pm_ext_history::History::new(profile);
    let held = history.lock();
    let kept = match frozen.local_manifest {
        Some((before, after)) => write_back_manifest(&prepared.root, &before, &after).1,
        None => vec![],
    };
    if let Ok(held) = &held {
        keep_saves(&history, held, profile, &prepared.plan.local_id, &kept);
        link_published(
            &history,
            held,
            profile,
            &prepared.plan.local_id,
            &frozen.objects,
            &frozen.version,
            prepared.fork.then_some(repo.as_str()),
        );
    }
    Ok(format!("Published {} {}.", frozen.name, frozen.version))
}
/// A publish is a push: the release's objects (built here) join the
/// extension's history as its listing's newest release and its version, and
/// the history is linked to it, so later updates and publishes share it. A
/// fork's (`fork`: its listing) are named apart from the releases of the
/// listing its folder was installed from, which its updates merge against.
/// Best effort, as every recording is: the release is already on the Store.
fn link_published(
    history: &pm_ext_history::History,
    held: &pm_ext_history::Lock,
    profile: &Path,
    id: &str,
    objects: &[publish_tree::Object],
    version: &str,
    fork: Option<&str>,
) {
    use pm_ext_history::{Author, ObjectId};
    pm_ext_history::quietly(|| -> pm_ext_history::Result<()> {
        let mut frames = Vec::new();
        for object in objects {
            let sha = ObjectId::from_hex(object.sha.as_bytes())
                .map_err(|e| pm_ext_history::Error(e.to_string()))?;
            let loose = publish_tree::encode_loose(object.kind, &object.body);
            frames.extend_from_slice(sha.as_bytes());
            frames.extend_from_slice(&(loose.len() as u32).to_be_bytes());
            frames.extend_from_slice(&loose);
        }
        let folder = profile.join("extensions").join(id);
        let key = pm_ext_history::key(&folder, id);
        let commit = history.import(held, &key, &frames)?.commit;
        let message = format!("Published {version} to the Store");
        history.link(held, &key, &folder, commit, &Author::person(None), &message)?;
        if let Some(repo) = fork {
            return history.set_published(&key, repo, version, commit);
        }
        history.set_tag(&key, version, commit)?;
        history.set_remote_head(&key, commit).map(drop)
    });
}
/// Saves a write-back displaced (`write_back_manifest`) become versions in
/// History, in the order they were made, so none is lost.
fn keep_saves(
    history: &pm_ext_history::History,
    _held: &pm_ext_history::Lock,
    profile: &Path,
    id: &str,
    saves: &[Vec<u8>],
) {
    let folder = profile.join("extensions").join(id);
    let key = pm_ext_history::key(&folder, id);
    for save in saves {
        pm_ext_history::quietly(|| -> pm_ext_history::Result<()> {
            let mut files = pm_ext_history::read_folder(&folder)?;
            files.insert(
                "manifest.json".into(),
                pm_ext_history::File { data: save.clone(), executable: false },
            );
            let tree = history.store(&key, &folder, &files)?;
            history
                .commit(&key, &folder, tree, &pm_ext_history::Author::person(None), "Saved on this Mac", false)
                .map(drop)
        });
    }
}
/// manifest.json in the held folder becomes `after` only if it still reads
/// `before` when it is replaced: the new file, written under a name of its
/// own, trades places with it in one step. If what it replaced isn't
/// `before` (saved meanwhile) they trade back, so the save wins; if another
/// save landed on `after` in between, that newer save stays in place. Every
/// save displaced on the way is returned, never unlinked: the caller keeps
/// it in History. True when `after` is in place.
fn write_back_manifest(root: &File, before: &[u8], after: &[u8]) -> (bool, Vec<Vec<u8>>) {
    use std::io::Write;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let (Ok(target), Ok(temporary)) = (
        name("manifest.json"),
        name(&format!(
            ".manifest.json.publish-{}-{nanos}",
            std::process::id()
        )),
    ) else {
        return (false, vec![]);
    };
    let read = |file: &CString| {
        let mut bytes = Vec::new();
        open_at(root, file, libc::O_RDONLY | libc::O_NONBLOCK)
            .and_then(|mut f| f.read_to_end(&mut bytes))
            .map(|_| bytes)
    };
    if read(&target).ok().as_deref() != Some(before) {
        return (false, vec![]);
    }
    let written = open_at(
        root,
        &temporary,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
    )
    .and_then(|mut f| f.write_all(after).and_then(|()| f.sync_all()));
    #[cfg(target_os = "macos")]
    use libc::{RENAME_SWAP as SWAP, renameatx_np as rename_at};
    #[cfg(not(target_os = "macos"))]
    use libc::{RENAME_EXCHANGE as SWAP, renameat2 as rename_at};
    // SAFETY: names are NUL-terminated; both are relative to the held folder.
    let swap = || unsafe {
        rename_at(
            root.as_raw_fd(),
            temporary.as_ptr(),
            root.as_raw_fd(),
            target.as_ptr(),
            SWAP,
        ) == 0
    };
    // SAFETY: as above.
    let remove = || unsafe { libc::unlinkat(root.as_raw_fd(), temporary.as_ptr(), 0) };
    between("checked");
    if written.is_err() || !swap() {
        remove();
        return (false, vec![]);
    }
    let ours = |bytes: &[u8]| bytes == before || bytes == after;
    let displaced = read(&temporary).unwrap_or_default();
    if displaced == before {
        remove();
        return (true, vec![]);
    }
    // Saved meanwhile: the save goes back in place.
    between("swapped");
    let mut kept = Vec::new();
    if swap() {
        let second = read(&temporary).unwrap_or_default();
        if !ours(&second) {
            // A newer save landed on `after`: it stays in place, and the
            // one before it is kept.
            kept.push(displaced.clone());
            if swap() {
                let last = read(&temporary).unwrap_or_default();
                if !ours(&last) && last != displaced {
                    kept.push(last);
                }
            }
        }
    } else if !ours(&displaced) {
        kept.push(displaced);
    }
    remove();
    (false, kept)
}
// Where a test lands a save in the middle of a write-back.
#[cfg(test)]
thread_local!(static BETWEEN: std::cell::RefCell<Option<Box<dyn FnMut(&str)>>> = const { std::cell::RefCell::new(None) });
fn between(_step: &str) {
    #[cfg(test)]
    BETWEEN.with(|hook| {
        if let Some(hook) = hook.borrow_mut().as_mut() {
            hook(_step)
        }
    });
}
/// At most 64 parts and 24 MB per request (the registry's upload envelope).
fn batches(parts: Vec<(String, Vec<u8>)>) -> Vec<Vec<(String, Vec<u8>)>> {
    let mut out: Vec<Vec<(String, Vec<u8>)>> = Vec::new();
    let mut size = 0;
    for part in parts {
        if out
            .last()
            .is_none_or(|b| b.len() >= 64 || size + part.1.len() > 24 * 1024 * 1024)
        {
            out.push(Vec::new());
            size = 0;
        }
        size += part.1.len();
        out.last_mut().unwrap().push(part);
    }
    out
}
/// A refusal from the registry, as one sentence.
pub fn explain(code: &str) -> String {
    match code {
        "api:version_exists" => {
            "That version was used before on the Store, and may have been withdrawn since. Choose a higher version.".into()
        }
        "api:scan_blocked" => {
            "The Store found what looks like a secret in the files. Remove it and try again.".into()
        }
        "api:permission_undeclared" => {
            "The code uses a permission manifest.json doesn’t declare.".into()
        }
        "api:not_owner" | "api:handle_taken" => {
            "Someone else owns this extension on the Store.".into()
        }
        "api:rate_limited" => "Too many requests. Wait a moment and try again.".into(),
        "api:client_too_old" => {
            "This version of Powermove is too old for the Store. Update Powermove and try again."
                .into()
        }
        "network" => "Can’t reach the Store. Check your connection and try again.".into(),
        _ => "The Store didn’t take the release. Try again.".into(),
    }
}
/// The first sentence a plan's problems need the person to fix.
pub fn plan_problem(plan: &Plan) -> Option<String> {
    if let Some(finding) = plan.blocked_findings.first() {
        let path = finding["path"].as_str().unwrap_or("");
        let kind = finding["kind"].as_str().unwrap_or("");
        return Some(match finding["line"].as_u64() {
            // In the file's name, or in a file that has no lines.
            None | Some(0) => format!("{path} holds what looks like a secret ({kind}). Remove it before publishing."),
            Some(line) => format!("{path}:{line} looks like a secret ({kind}). Remove it before publishing."),
        });
    }
    if let Some(finding) = plan.permission_findings.first() {
        return finding["text"].as_str().map(str::to_owned);
    }
    if !matches!(plan.sandbox, SandboxState::Passed | SandboxState::FullAccess) {
        return Some("It doesn’t start in the sandbox yet. Fix it, then publish.".into());
    }
    None
}

/// Decodes a picture (a photo upright and in sRGB), center-crops to a square, scales to at most
/// 256x256 (shrinking further if needed to fit the 256 KB Store limit), and
/// returns base64-encoded PNG bytes validated by `publishing::check_icon`.
pub fn prepare_icon_png(bytes: &[u8]) -> Result<String, String> {
    use base64::Engine as _;
    use image::{ImageFormat, imageops::FilterType};
    use std::io::Cursor;

    let decoded = pm_compat_runner::picture(bytes)
        .and_then(|(w, h, pixels)| image::RgbaImage::from_raw(w, h, pixels))
        .map(image::DynamicImage::ImageRgba8)
        .ok_or("Choose a PNG or JPEG image for the icon.")?;
    let (w, h) = (decoded.width(), decoded.height());
    if w == 0 || h == 0 {
        return Err("That image is empty. Choose another icon.".to_owned());
    }
    let side = w.min(h);
    let square = if w == h {
        decoded
    } else {
        decoded.crop_imm((w - side) / 2, (h - side) / 2, side, side)
    };
    let mut png = Vec::new();
    for target in [256u32, 192, 128, 96] {
        let candidate = if square.width() > target {
            square.resize_exact(target, target, FilterType::Lanczos3)
        } else {
            square.clone()
        };
        png.clear();
        candidate
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .map_err(|_| "Powermove couldn’t encode that icon as PNG.".to_owned())?;
        if pm_services::surfaces::publishing::check_icon(&png).is_ok() {
            return Ok(base64::engine::general_purpose::STANDARD.encode(&png));
        }
    }
    Err("That icon is too large (256 KB limit). Choose a simpler image.".to_owned())
}

/// Picks up an optional `icon.png` from a local extension's files for first publish.
pub fn default_icon_png(prepared: &Prepared) -> Option<String> {
    let input = prepared.inputs.iter().find(|i| i.path == "icon.png")?;
    prepare_icon_png(&input.bytes).ok()
}

/// Updates the Store icon for an existing listing (`PATCH /v1/repos/:handle/:slug`).
pub fn update_icon(
    http: &mut Http,
    coordinate: Option<&str>,
    local_id: &str,
    bytes: &[u8],
) -> Result<String, String> {
    let icon_png = prepare_icon_png(bytes)?;
    let (handle, slug) = match coordinate.and_then(|c| c.split_once('/')) {
        Some((h, s)) if !h.is_empty() && !s.is_empty() => (h.to_owned(), s.to_owned()),
        _ => {
            let me = http
                .call("GET", "/v1/me", None, true)
                .map_err(account_error)?;
            let Some(handle) = me["publisher"]["handle"].as_str() else {
                return Err(
                    "Choose a handle in Settings › Accounts before updating an icon.".into(),
                );
            };
            (handle.to_owned(), local_id.to_owned())
        }
    };
    let path = format!("/v1/repos/{handle}/{slug}");
    match http.call("PATCH", &path, Some(json!({ "iconPng": icon_png })), true) {
        Ok(_) => Ok("The Store icon is updated.".to_owned()),
        Err(e) => Err(match e.to_string().as_str() {
            "api:not_found" => "This extension isn’t on the Store yet.".into(),
            "api:unauthorized" => SIGN_IN.to_owned(),
            other => explain(other),
        }),
    }
}

/// The repo a release goes to, and its parent commit: the `head` the Store tells the owner (`main`, which a yank
/// leaves in place). A Store from before `head` names the latest release's commit instead; failing both, this Mac's
/// record of its last publish.
fn existing_repo(detail: &Value, record: &Value) -> (String, Option<String>) {
    let latest = detail["latest"]["id"].as_str().unwrap_or_default();
    let commit = detail["head"]
        .as_str()
        .or_else(|| {
            detail["releases"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|r| r["id"] == latest)
                .and_then(|r| r["commitSha"].as_str())
        })
        .or(record["commitSha"].as_str())
        .map(str::to_owned);
    (detail["repoId"].as_str().unwrap_or_default().to_owned(), commit)
}

/// Publishing, the Store's reads and the installer read a version by one rule.
/// A v4 extension only compiles in the compat host: the check mounts its
/// surface confined, so one whose `activate` throws fails with its reason.
#[test]
fn the_publish_check_starts_a_v4_extension_and_says_why_it_failed() {
    let files = |activate: &str| {
        vec![
            (
                "manifest.json".to_owned(),
                br#"{"id":"synthetic-v4-trial","name":"Trial","version":"1.0.0","apiVersion":4,"entry":"index.tsx","contributes":["panels"],"permissions":[]}"#
                    .to_vec(),
            ),
            (
                "index.tsx".to_owned(),
                format!("export function activate(){{{activate}}}\nexport function view(){{return <text>Trial</text>;}}")
                    .into_bytes(),
            ),
        ]
    };
    assert_eq!(trial("synthetic-v4-trial", &files("")), Ok(()));
    assert_eq!(
        trial("synthetic-v4-trial", &files("throw new Error('Open a project first.')")),
        Err("Open a project first.".into())
    );
}
#[test]
fn every_release_version_is_read_by_one_rule() {
    for version in [
        "1.0.0",
        "01.0.0",
        "0.0.0",
        "999999.1.2",
        "1000000.0.0",
        "1.0",
        "1.0.0.0",
        "1.0.0-beta",
        "",
        "1..0",
        "a.b.c",
        "+1.0.0",
        " 1.0.0",
        "1.0.0 ",
        "１.0.0",
    ] {
        assert_eq!(
            pm_services::surfaces::publishing::release_version(version),
            pm_compat_runner::store_install::release_version(version),
            "{version:?}"
        );
    }
}

/// The manifest written back after a publish never replaces a save.
#[cfg(test)]
mod write_back_tests {
    use super::*;
    fn folder() -> (tempfile::TempDir, File) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("manifest.json"), b"before").unwrap();
        let root = File::open(dir.path()).unwrap();
        (dir, root)
    }
    fn leftovers(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n != "manifest.json")
            .collect()
    }
    #[test]
    fn an_unchanged_manifest_takes_the_published_version() {
        let (dir, root) = folder();
        assert_eq!(write_back_manifest(&root, b"before", b"after"), (true, vec![]));
        assert_eq!(
            std::fs::read(dir.path().join("manifest.json")).unwrap(),
            b"after"
        );
        assert!(leftovers(dir.path()).is_empty());
    }
    #[test]
    fn a_saved_manifest_wins() {
        let (dir, root) = folder();
        std::fs::write(dir.path().join("manifest.json"), b"saved").unwrap();
        assert_eq!(write_back_manifest(&root, b"before", b"after"), (false, vec![]));
        assert_eq!(
            std::fs::read(dir.path().join("manifest.json")).unwrap(),
            b"saved"
        );
        assert!(leftovers(dir.path()).is_empty());
    }
    /// Two writes at once each use a name of their own; one wins.
    #[test]
    fn writes_at_once_never_share_a_temporary_file() {
        let (dir, root) = folder();
        let root2 = root.try_clone().unwrap();
        let other = std::thread::spawn(move || write_back_manifest(&root2, b"before", b"other").0);
        let mine = write_back_manifest(&root, b"before", b"mine").0;
        let theirs = other.join().unwrap();
        let now = std::fs::read(dir.path().join("manifest.json")).unwrap();
        assert!(mine || theirs);
        assert!(now == b"mine" || now == b"other");
        assert!(leftovers(dir.path()).is_empty());
    }
    /// Final review 15: a save just before the write-back's swap, then
    /// another before its swap back: the newest stays in place and the
    /// first is returned to be kept, never unlinked.
    #[test]
    fn two_saves_across_the_swaps_both_survive() {
        let (dir, root) = folder();
        let manifest = dir.path().join("manifest.json");
        let hooked = manifest.clone();
        BETWEEN.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |step: &str| {
                let save: &[u8] = if step == "checked" { b"first save" } else { b"second save" };
                std::fs::write(&hooked, save).unwrap();
            }))
        });
        let (written, kept) = write_back_manifest(&root, b"before", b"after");
        BETWEEN.with(|hook| *hook.borrow_mut() = None);
        assert!(!written);
        assert_eq!(std::fs::read(&manifest).unwrap(), b"second save");
        assert_eq!(kept, [b"first save".to_vec()]);
        assert!(leftovers(dir.path()).is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::prepare_icon_png;
    use base64::Engine as _;
    use image::{ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;

    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let img = RgbaImage::from_fn(w, h, |x, y| {
            Rgba([(x % 256) as u8, (y % 256) as u8, 180, 255])
        });
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn prepare_icon_crops_and_resizes_to_valid_square_png() {
        let encoded = prepare_icon_png(&png_bytes(600, 400)).unwrap();
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        assert!(pm_services::surfaces::publishing::check_icon(&decoded).is_ok());
        let img = image::load_from_memory(&decoded).unwrap();
        assert_eq!((img.width(), img.height()), (256, 256));
    }

    /// A phone's photo says which way up it is rather than turning its pixels.
    #[test]
    fn a_sideways_photo_is_stored_upright() {
        let mut jpeg = Vec::new();
        // Red over blue once turned a quarter clockwise (orientation 6).
        image::RgbImage::from_fn(64, 64, |x, _| {
            image::Rgb(if x < 32 { [220, 20, 20] } else { [20, 20, 220] })
        })
        .write_to(&mut Cursor::new(&mut jpeg), ImageFormat::Jpeg)
        .unwrap();
        let exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let mut photo = jpeg[..2].to_vec();
        photo.extend([0xff, 0xe1, 0, exif.len() as u8 + 2]);
        photo.extend(exif);
        photo.extend(&jpeg[2..]);
        let png = base64::engine::general_purpose::STANDARD
            .decode(prepare_icon_png(&photo).unwrap())
            .unwrap();
        let upright = image::load_from_memory(&png).unwrap().to_rgb8();
        assert!(upright.get_pixel(32, 8)[0] > 150, "red on top");
        assert!(upright.get_pixel(32, 56)[2] > 150, "blue below");
    }

    #[test]
    fn prepare_icon_rejects_non_image_bytes() {
        assert!(prepare_icon_png(b"not an image").is_err());
    }

    #[test]
    fn store_publish_kind_follows_the_manifest_contributions() {
        use serde_json::json;
        assert_eq!(
            super::category(&json!({"contributes": ["panels", "effects"]})),
            "effects"
        );
        assert_eq!(
            super::category(&json!({"contributes": {"themes": []}})),
            "themes"
        );
        assert_eq!(super::category(&json!({})), "commands");
    }

    #[test]
    fn store_publish_goes_on_the_head_after_the_newest_release_is_yanked() {
        use serde_json::json;
        let (one, two) = ("a".repeat(40), "b".repeat(40));
        // 1.0.0 then 1.0.1, and 1.0.1 yanked: latest is 1.0.0, but main still points at 1.0.1.
        let detail = json!({"repoId":"repo","latest":{"id":"r1"},"head":two,
            "releases":[{"id":"r2","commitSha":two},{"id":"r1","commitSha":one}]});
        assert_eq!(
            super::existing_repo(&detail, &json!({})),
            ("repo".into(), Some(two.clone()))
        );
        let mut older = detail.clone();
        older.as_object_mut().unwrap().remove("head");
        assert_eq!(super::existing_repo(&older, &json!({})).1, Some(one));
        // The installer names the same extension API as every other Store request.
        assert_eq!(
            pm_compat_runner::store_install::STORE_API,
            pm_services::store::EXTENSION_API
        );
    }

    #[test]
    fn store_folder_import_refuses_replacing_an_existing_extension() {
        let profile = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let manifest = r#"{"id":"spectrum","name":"Spectrum","version":"1.0.0","apiVersion":3}"#;
        std::fs::write(source.path().join("manifest.json"), manifest).unwrap();
        std::fs::write(
            source.path().join("index.ts"),
            "export default function() {}",
        )
        .unwrap();

        assert_eq!(
            super::import_folder(profile.path(), source.path()).unwrap(),
            "Spectrum"
        );
        assert!(
            super::import_folder(profile.path(), source.path())
                .unwrap_err()
                .contains("already")
        );
        assert_eq!(
            std::fs::read_to_string(profile.path().join("extensions/spectrum/manifest.json"))
                .unwrap(),
            manifest
        );
    }

    #[test]
    fn store_draft_is_local_to_the_extension_and_can_be_restored() {
        let root = tempfile::tempdir().unwrap();
        let saved = super::SavedDraft {
            draft: super::Draft {
                notes: "New colours".into(),
                ..Default::default()
            },
            last_version: Some("1.0.0".into()),
        };
        super::save_draft(root.path(), "spectrum", &saved).unwrap();
        let restored = super::read_draft(root.path(), "spectrum").unwrap();
        assert_eq!(restored.last_version, saved.last_version);
        assert_eq!(restored.draft.notes, saved.draft.notes);
        assert!(super::read_draft(root.path(), "different").is_none());
        super::remove_draft(root.path(), "spectrum");
        assert!(super::read_draft(root.path(), "spectrum").is_none());
    }
}

/// Local drafts belong to this profile and follow the release they describe.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct SavedDraft {
    pub draft: Draft,
    pub last_version: Option<String>,
}

fn draft_path(profile: &Path, id: &str) -> Option<std::path::PathBuf> {
    pm_compat_runner::manifest::extension_id(id)
        .then(|| profile.join("store-drafts").join(format!("{id}.json")))
}

pub(crate) fn read_draft(profile: &Path, id: &str) -> Option<SavedDraft> {
    serde_json::from_slice(&std::fs::read(draft_path(profile, id)?).ok()?).ok()
}

pub(crate) fn save_draft(profile: &Path, id: &str, draft: &SavedDraft) -> std::io::Result<()> {
    use std::io::Write as _;
    let path = draft_path(profile, id).ok_or(std::io::ErrorKind::InvalidInput)?;
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut file, draft)?;
    file.flush()?;
    file.persist(path)?;
    Ok(())
}

pub(crate) fn remove_draft(profile: &Path, id: &str) {
    if let Some(path) = draft_path(profile, id) {
        let _ = std::fs::remove_file(path);
    }
}

impl Prepared {
    pub(crate) fn file_count(&self) -> usize {
        self.inputs.len()
    }

    pub(crate) fn source_line(&self, path: &str, line: u32) -> Option<String> {
        let input = self.inputs.iter().find(|file| file.path == path)?;
        let text = std::str::from_utf8(&input.bytes).ok()?;
        Some(
            text.lines()
                .nth(line.checked_sub(1)? as usize)?
                .trim()
                .chars()
                .take(200)
                .collect(),
        )
    }

    pub(crate) fn permissions(&self) -> Vec<String> {
        manifest_of(&self.inputs)
            .and_then(|manifest| {
                Some(
                    manifest["permissions"]
                        .as_array()?
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                )
            })
            .unwrap_or_default()
    }
}

pub(crate) fn edit_listing(
    http: &mut Http,
    coordinate: &str,
    listing: Value,
) -> Result<(), String> {
    http.call(
        "PATCH",
        &format!("/v1/repos/{coordinate}"),
        Some(json!({"listing": listing})),
        true,
    )
    .map(|_| ())
    .map_err(|error| explain(&error.to_string()))
}

/// Saves what someone changed on their public profile
/// (`PATCH /v1/me/profile`); what `fields` leaves out stays. Returns who
/// they are now.
pub(crate) fn save_profile(http: &mut Http, fields: Value) -> Result<Value, String> {
    match http.call("PATCH", "/v1/me/profile", Some(fields), true) {
        Ok(mut reply) => {
            let mut person = reply["publisher"].take();
            // Its whole address, as every picture's from the Store is kept.
            let picture = person["avatarUrl"].as_str().and_then(|path| {
                use pm_services::surfaces::agent_auth::CloudHost;
                pm_services::store::picture_url(&url::Url::parse(http.origin()).ok()?, path)
            });
            person["avatarUrl"] = picture.map_or(Value::Null, |url| json!(url.as_str()));
            Ok(person)
        }
        Err(error) if error.code == pm_services::ServiceErrorCode::PermissionDenied => {
            Err("Sign in to change your profile.".into())
        }
        Err(error) => Err(match error.to_string().as_str() {
            "api:name_reserved" => "That name is reserved. Choose another.".into(),
            // Two lines at most beside a field (the Edit Profile sheet).
            "network" => "Can’t reach the Store. Try again when you’re online.".into(),
            "api:client_too_old" => "Update Powermove to change your profile.".into(),
            code @ "api:rate_limited" => explain(code),
            _ => "Powermove couldn’t save your profile. Try again.".into(),
        }),
    }
}

pub(crate) fn withdraw(http: &mut Http, coordinate: &str, version: &str) -> Result<(), String> {
    http.call(
        "POST",
        &format!("/v1/repos/{coordinate}/releases/{version}/yank"),
        Some(json!({})),
        true,
    )
    .map(|_| ())
    .map_err(|error| explain(&error.to_string()))
}

#[cfg(test)]
pub(crate) fn store_publish_fixture(profile: &Path, needs_fix: bool) -> Prepared {
    let plan = Plan {
        local_id: "spectrum".into(),
        coordinate: "fixture/spectrum".into(),
        suggested_version: "1.0.0".into(),
        last_version: None,
        withdrawn: vec![],
        first_publish: true,
        listing: json!({"name":"Spectrum", "tagline":"Split light into bands of colour.", "category":"effects"}),
        blocked_findings: vec![],
        permission_findings: if needs_fix {
            vec![
                json!({"path":"index.ts", "line":1, "needs":"network", "text":"Declare network access in manifest.json, or remove the network call."}),
            ]
        } else {
            vec![]
        },
        dynamic_imports: vec![],
        waivable_findings: vec![],
        sandbox: if needs_fix {
            SandboxState::Failed
        } else {
            SandboxState::Passed
        },
    };
    Prepared {
        plan,
        handle: "fixture".into(),
        publisher_id: "synthetic".into(),
        root: File::open(profile).unwrap(),
        inputs: vec![Input {
            path: "index.ts".into(),
            bytes: b"// Extension fixture".to_vec(),
        }],
        existing: None,
        origin: None,
        forked_from: None,
        fork: false,
        folder_tree: String::new(),
        sandbox_problem: needs_fix.then(|| "It uses something Store extensions can’t do yet.".into()),
    }
}
