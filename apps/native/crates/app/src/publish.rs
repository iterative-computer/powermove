//! Publishing an extension from this Mac to the Store (S079–S082; v1.2.0
//! main/cloud/publish.ts). The folder is opened once (a linked folder is
//! refused, and every read is relative to that held directory, so swapping
//! the folder or a link inside it can't redirect a read) and its bytes are
//! frozen when the sheet opens: the checks, the confirmation's snapshot and
//! the upload all use those bytes, and the folder isn't read again. Secrets
//! block, waived random strings carry their reasons, undeclared permissions
//! refuse, and an extension must have run cleanly here (the native stand-in
//! for v1's sandbox check). Upload is the registry's git protocol: ask which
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
    /// The release the next one follows (repository, release, commit).
    existing: Option<(String, String, Option<String>)>,
}
/// The frozen release a confirmation names.
pub struct Frozen {
    pub coordinate: String,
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
    /// v1's confirmation: `Publish maker/x 1.2.0?`, then the snapshot.
    pub fn confirmation(&self) -> (String, String) {
        (
            format!("Publish {} {}?", self.coordinate, self.version),
            format!(
                "Snapshot {}. {} {}, {}.",
                &self.tree_sha[..12],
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
    fn walk(dir: &File, prefix: &str, out: &mut Vec<Input>) -> std::io::Result<()> {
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
                )?;
            } else if kind == libc::DT_REG {
                // Opened without following a link, then checked by its
                // descriptor: a file swapped for a link or a folder fails.
                let mut file = open_at(dir, &c, libc::O_RDONLY | libc::O_NONBLOCK)?;
                if !file.metadata()?.is_file() {
                    return Err(std::io::ErrorKind::InvalidInput.into());
                }
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)?;
                out.push(Input { path, bytes });
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, "", &mut out).map_err(|_| UNREADABLE.to_owned())?;
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}
/// What blocks a publish of exactly these files: unwaived secrets (with the
/// random-looking values that carry a reason), and undeclared permissions.
struct Checks {
    blocked: Vec<Value>,
    permissions: Vec<Value>,
    waivable: Vec<Finding>,
    reasons: Vec<(String, String)>,
}
fn check(inputs: &[Input], manifest: &Value) -> Checks {
    let texts: Vec<(String, String)> = inputs
        .iter()
        .filter_map(|i| Some((i.path.clone(), String::from_utf8(i.bytes.clone()).ok()?)))
        .collect();
    let secrets: Vec<_> = texts
        .iter()
        .flat_map(|(path, text)| publish_tree::scan_secrets(path, text))
        .collect();
    Checks {
        blocked: secrets
            .iter()
            .filter(|f| f.waived.is_none() && f.kind != "high_entropy")
            .map(|f| json!({"path":f.path,"line":f.line,"kind":f.kind}))
            .collect(),
        permissions: publish_tree::permission_findings(&texts, manifest)
            .into_iter()
            .map(|(path, line, needs, text)| json!({"path":path,"line":line,"needs":needs,"text":text}))
            .collect(),
        waivable: secrets
            .iter()
            .filter(|f| f.kind == "high_entropy")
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
fn provenance(profile: &Path) -> Value {
    std::fs::read(profile.join("extensions-provenance.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({}))
}
fn bump(version: &str) -> String {
    let mut parts: Vec<u64> = version.split('.').filter_map(|p| p.parse().ok()).collect();
    if parts.len() != 3 {
        return "1.0.0".into();
    }
    parts[2] += 1;
    format!("{}.{}.{}", parts[0], parts[1], parts[2])
}

/// The extension built and activated in this app (its last host record).
pub fn healthy(kernel: &dyn pm_compat_runner::StoreAuthority, id: &str) -> bool {
    kernel
        .state()
        .extensions
        .get(id)
        .and_then(|e| e.source.get("hostRecord"))
        .and_then(|r| r.get("health"))
        .and_then(|h| h.get("state"))
        == Some(&pm_model::Value::from("ok"))
}
/// Reads the folder, the account and the Store's page for this extension.
/// `healthy`: the extension built and activated in this app.
/// Publishing while signed out: the Store shows it with a Sign In button.
pub const SIGN_IN: &str = "Sign in to publish.";
pub fn prepare(
    http: &mut Http,
    profile: &Path,
    id: &str,
    healthy: bool,
) -> Result<Prepared, String> {
    if !pm_compat_runner::manifest::extension_id(id) {
        return Err("That extension isn’t on this Mac.".into());
    }
    let root = open_folder(profile, id)?;
    let inputs = read_folder(&root)?;
    // The Store's install marker is a dot file, so it isn't among the inputs.
    if open_at(
        &root,
        &name(pm_compat_runner::store_host::STORE_MARKER).map_err(|_| UNREADABLE)?,
        libc::O_RDONLY,
    )
    .is_ok()
    {
        return Err("Only extensions made on this Mac can be published.".into());
    }
    let me = http
        .call("GET", "/v1/me", None, true)
        .map_err(|_| SIGN_IN.to_owned())?;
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
    let record = &provenance(profile)[id]["published"];
    let detail = match http.call("GET", &format!("/v1/store/x/{handle}/{id}"), None, false) {
        Ok(detail) => Some(detail),
        Err(e) if e.code == pm_services::ServiceErrorCode::NotFound => None,
        Err(_) => return Err("Can’t reach the Store. Check your connection and try again.".into()),
    };
    let existing = detail.as_ref().map(|d| {
        let latest = d["latest"]["id"].as_str().unwrap_or_default().to_owned();
        let commit = d["releases"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|r| r["id"] == latest.as_str())
            .and_then(|r| r["commitSha"].as_str())
            .or(record["commitSha"].as_str())
            .map(str::to_owned);
        (
            d["repoId"].as_str().unwrap_or_default().to_owned(),
            latest,
            commit,
        )
    });
    let last_version = detail
        .as_ref()
        .and_then(|d| d["latest"]["version"].as_str())
        .map(str::to_owned);
    publish_tree::snapshot(&inputs).map_err(|(p, path)| p.text(&path))?;
    let checks = check(&inputs, &manifest);
    let plan = Plan {
        local_id: id.into(),
        coordinate: format!("{handle}/{id}"),
        suggested_version: match &last_version {
            Some(last) => bump(last),
            None => manifest["version"].as_str().unwrap_or("1.0.0").to_owned(),
        },
        last_version,
        first_publish: detail.is_none(),
        listing: json!({"name":manifest["name"],"tagline":manifest["description"].as_str().unwrap_or(""),
            "category":category(&manifest)}),
        blocked_findings: checks.blocked,
        permission_findings: checks.permissions,
        waivable_findings: checks.waivable,
        sandbox: if manifest["permissions"]
            .as_array()
            .is_some_and(|p| p.iter().any(|p| p == "full-access"))
        {
            SandboxState::FullAccess
        } else if healthy {
            SandboxState::Passed
        } else {
            SandboxState::CouldNotRun
        },
    };
    Ok(Prepared {
        plan,
        handle: handle.into(),
        publisher_id: publisher_id.into(),
        root,
        inputs,
        existing,
    })
}
/// A first listing's category, from what the manifest contributes.
pub(crate) fn category(manifest: &Value) -> &'static str {
    let contributes = &manifest["contributes"];
    for (key, category) in [
        ("effects", "effects"),
        ("transitions", "transitions"),
        ("layers", "layers"),
        ("themes", "themes"),
        ("panels", "panels"),
        ("tools", "tools"),
    ] {
        if contributes.get(key).is_some() {
            return category;
        }
    }
    "commands"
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
    let mut local_manifest = None;
    if let Some(input) = inputs.iter_mut().find(|i| i.path == "manifest.json") {
        let mut raw: Value = serde_json::from_slice(&input.bytes)
            .map_err(|_| "manifest.json isn’t valid JSON. Fix it and try again.")?;
        if raw["version"] != version.as_str() {
            raw["version"] = json!(version);
            let text = publish_tree::manifest_text(&raw).into_bytes();
            local_manifest = Some((input.bytes.clone(), text.clone()));
            input.bytes = text;
        }
    }
    let manifest = manifest_of(&inputs).unwrap_or_default();
    let checks = check(&inputs, &manifest);
    let mut plan = prepared.plan.clone();
    plan.blocked_findings = checks.blocked;
    plan.permission_findings = checks.permissions;
    if let Some(problem) = plan_problem(&plan) {
        return Err(problem);
    }
    let snap = publish_tree::snapshot(&inputs).map_err(|(p, path)| p.text(&path))?;
    let coordinate = prepared.plan.coordinate.clone();
    let parent = prepared.existing.as_ref().and_then(|e| e.2.as_deref());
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
    if let Some((_, release, _)) = &prepared.existing {
        body["basedOnReleaseId"] = json!(release);
    }
    Ok(Frozen {
        coordinate,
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
/// Uploads what the registry lacks, puts the release (again once if its
/// objects were collected meanwhile), and records it on this Mac.
pub fn upload(
    http: &mut Http,
    profile: &Path,
    prepared: &Prepared,
    frozen: Frozen,
) -> Result<String, String> {
    let offline = |_| "Can’t reach the Store. Check your connection and try again.".to_owned();
    let mut release = None;
    for attempt in 0..2 {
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
        }
        let path = format!(
            "/v1/repos/{}/{}/releases",
            prepared.handle, prepared.plan.local_id
        );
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
    let mut record = provenance(profile);
    record[&prepared.plan.local_id]["published"] = json!({
        "repoId": release["repo"]["repoId"], "releaseId": release_id,
        "version": frozen.version, "commitSha": frozen.commit_sha,
        "ownerPublisherId": prepared.publisher_id, "coordinate": frozen.coordinate,
        "publishedTreeSha": frozen.tree_sha});
    let _ = std::fs::write(
        profile.join("extensions-provenance.json"),
        serde_json::to_vec_pretty(&record).unwrap_or_default(),
    );
    // The published version goes back into manifest.json, unless it was
    // edited meanwhile (an edit wins).
    if let Some((before, after)) = frozen.local_manifest {
        write_back_manifest(&prepared.root, &before, &after);
    }
    Ok(format!(
        "Published {} {}.",
        frozen.coordinate, frozen.version
    ))
}
/// manifest.json in the held folder becomes `after` when it still reads
/// `before`, through a temporary file renamed in that same folder.
fn write_back_manifest(root: &File, before: &[u8], after: &[u8]) {
    use std::io::Write;
    let (Ok(target), Ok(temporary)) = (name("manifest.json"), name(".manifest.json.publish"))
    else {
        return;
    };
    let mut current = Vec::new();
    let unchanged = open_at(root, &target, libc::O_RDONLY | libc::O_NONBLOCK)
        .and_then(|mut f| f.read_to_end(&mut current))
        .is_ok()
        && current == before;
    if !unchanged {
        return;
    }
    // SAFETY: names are NUL-terminated; both are relative to the held folder.
    unsafe { libc::unlinkat(root.as_raw_fd(), temporary.as_ptr(), 0) };
    let written = open_at(
        root,
        &temporary,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
    )
    .and_then(|mut f| f.write_all(after));
    if written.is_ok() {
        unsafe {
            libc::renameat(
                root.as_raw_fd(),
                temporary.as_ptr(),
                root.as_raw_fd(),
                target.as_ptr(),
            )
        };
    }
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
        "api:version_exists" => "That version is already on the Store. Choose a higher one.".into(),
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
        return Some(format!(
            "{}:{} looks like a secret ({}). Remove it before publishing.",
            finding["path"].as_str().unwrap_or(""),
            finding["line"],
            finding["kind"].as_str().unwrap_or("")
        ));
    }
    if let Some(finding) = plan.permission_findings.first() {
        return finding["text"].as_str().map(str::to_owned);
    }
    if plan.sandbox == SandboxState::CouldNotRun {
        return Some("Turn this extension on and make sure it runs before you publish it.".into());
    }
    None
}

/// Decodes a PNG or JPEG icon, center-crops to a square, scales to at most
/// 256x256 (shrinking further if needed to fit the 256 KB Store limit), and
/// returns base64-encoded PNG bytes validated by `publishing::check_icon`.
pub fn prepare_icon_png(bytes: &[u8]) -> Result<String, String> {
    use base64::Engine as _;
    use image::{ImageFormat, imageops::FilterType};
    use std::io::Cursor;

    let decoded = image::load_from_memory(bytes)
        .map_err(|_| "Choose a PNG or JPEG image for the icon.".to_owned())?;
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
                .map_err(|_| SIGN_IN.to_owned())?;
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
        Ok(_) => Ok(format!("Updated icon for {handle}/{slug}.")),
        Err(e) => Err(match e.to_string().as_str() {
            "api:not_found" => "This extension isn’t on the Store yet.".into(),
            "api:unauthorized" => SIGN_IN.to_owned(),
            other => explain(other),
        }),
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

    #[test]
    fn prepare_icon_rejects_non_image_bytes() {
        assert!(prepare_icon_png(b"not an image").is_err());
    }
}
