//! Powermove Preview: a second build of the app, installed beside the shipping
//! one, that runs pre-release versions on a copy of the person's library.
//!
//! - **Identity.** The build's bundle id picks it ([`from_info_plist`]); the
//!   profile folder, the Keychain services (named by bundle id) and telemetry
//!   follow. The shipping identity is unchanged ([`SHIPPING`]).
//! - **One-way copy.** [`copy_from_main`] clones (APFS `clonefile`) the main
//!   profile's library, settings and extensions into Preview's profile,
//!   clones each project file the library names into Preview's own
//!   `Projects` folder and points the copy at the clones. Sign-ins and the
//!   main app's session in flight are never copied ([`OWN`], [`SKIPPED`]).
//!   Media keeps its original path and is only read.
//! - **Never writes to the main app.** [`Guard`] is one process-wide macOS
//!   sandbox rule, applied at startup before anything opens, that refuses
//!   every write under the main and original profiles and to the original
//!   project files (and the files saving one makes beside it), for the app
//!   and every process it starts.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    ffi::CString,
    fs,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// Which app this process is: names, ids and the profile folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub name: &'static str,
    pub bundle_id: &'static str,
    /// The profile's folder in Application Support.
    pub profile_folder: &'static str,
    /// The URL scheme the bundle claims; Preview claims none.
    pub url_scheme: Option<&'static str>,
    pub preview: bool,
}
/// The shipping app of this build's environment (`pm_environment`).
pub const SHIPPING: Identity = Identity {
    name: pm_environment::NAME,
    bundle_id: pm_environment::BUNDLE_ID,
    profile_folder: pm_environment::PROFILE_FOLDER,
    url_scheme: Some(pm_environment::URL_SCHEME),
    preview: false,
};
pub const PREVIEW_BUNDLE_ID: &str = "com.powermove.native.preview";
pub const PREVIEW: Identity = Identity {
    name: "Powermove Preview",
    bundle_id: PREVIEW_BUNDLE_ID,
    profile_folder: PREVIEW_BUNDLE_ID,
    url_scheme: None,
    preview: true,
};
static CURRENT: OnceLock<Identity> = OnceLock::new();
/// Fixes this process's identity; first thing in `main`, before any path is
/// resolved. Later calls change nothing.
pub fn set(identity: Identity) {
    let _ = CURRENT.set(identity);
}
/// This process's identity (the shipping app unless `set` said otherwise).
pub fn identity() -> Identity {
    CURRENT.get().copied().unwrap_or(SHIPPING)
}
/// Preview when the bundle's Info.plist names Preview's id, else shipping.
pub fn from_info_plist(plist: Option<&str>) -> Identity {
    let id = plist.and_then(|plist| {
        let after = &plist[plist.find("<key>CFBundleIdentifier</key>")?..];
        let start = after.find("<string>")? + "<string>".len();
        let end = after[start..].find("</string>")?;
        Some(after[start..start + end].trim())
    });
    if id == Some(PREVIEW_BUNDLE_ID) {
        PREVIEW
    } else {
        SHIPPING
    }
}

/// Written in Preview's profile when a copy finishes.
pub const RECORD: &str = "preview-copy.json";
/// Copy Library from Powermove…: the next launch copies again.
pub const REQUEST: &str = "preview-copy-request";
/// Preview's own folder for the clones of the library's project files.
pub const PROJECTS: &str = "Projects";
/// Never copied from the main app; a copy again keeps Preview's own. Sign-ins
/// (the Powermove account, the bundled Codex and Claude Code logins, the
/// chosen provider) and this app's own state (sharing choice, updates,
/// compiled shaders). Keychain items are never read at all.
pub const OWN: &[&str] = &[
    "cloud",
    "codex-runtime",
    "claude-runtime",
    "agent-provider.json",
    ".agent-provider.json.tmp",
    "dev-sign-in-url.txt",
    "telemetry.json",
    "telemetry-outbox",
    "updates",
    "shader-cache",
];
/// Never copied and not kept: the main app's session in flight (its MCP
/// connection, unsaved-work journals, backups, half-written exports), the
/// first launch's private import state (it holds the original app's
/// encrypted sign-ins), and this module's own markers.
pub const SKIPPED: &[&str] = &[
    "mcp",
    "journals",
    "backups",
    "exports-in-progress",
    "first-launch-checkpoint",
    "first-launch-deltas",
    "first-launch.lock",
    "migration.first-launch-part",
    RECORD,
    REQUEST,
];
/// Locks are per app, wherever they sit in the profile.
const LOCKS: &[&str] = &["library.lock", "library.lock.owner"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopiedProject {
    /// The project file in the person's folders (never opened for writing).
    pub original: PathBuf,
    /// Its clone in Preview's `Projects` folder.
    pub copy: PathBuf,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub version: u32,
    pub source: PathBuf,
    pub copied_at_ms: u64,
    pub files: usize,
    pub projects: Vec<CopiedProject>,
}
pub fn record(preview: &Path) -> Option<Record> {
    serde_json::from_slice(&fs::read(preview.join(RECORD)).ok()?).ok()
}
/// A first launch (no copy yet) or a requested copy.
pub fn needs_copy(preview: &Path) -> bool {
    !preview.join(RECORD).is_file() || requested(preview)
}
pub fn requested(preview: &Path) -> bool {
    preview.join(REQUEST).is_file()
}
pub fn request(preview: &Path) -> Result<()> {
    fs::create_dir_all(preview)?;
    fs::write(preview.join(REQUEST), b"")?;
    Ok(())
}
pub fn cancel_request(preview: &Path) {
    let _ = fs::remove_file(preview.join(REQUEST));
}

/// Replaces Preview's profile at `preview` with a copy of the main profile at
/// `main`. Reads `main` and the project files it names; writes only beside
/// and into `preview`. Preview's own sign-ins and state ([`OWN`]) stay.
/// Call before the library attaches (nothing in `preview` may be open).
pub fn copy_from_main(main: &Path, preview: &Path) -> Result<Record> {
    ensure!(
        main.is_absolute() && preview.is_absolute(),
        "profile paths must be absolute"
    );
    let meta = fs::symlink_metadata(main).context("Powermove’s library wasn’t found")?;
    ensure!(meta.is_dir(), "Powermove’s library isn’t a folder");
    let source = main.canonicalize()?;
    let target = crate::disk::resolved(preview)?;
    ensure!(
        !target.starts_with(&source) && !source.starts_with(&target),
        "Preview’s library can’t overlap Powermove’s"
    );
    let parent = target.parent().context("profile has no parent")?;
    let name = target
        .file_name()
        .context("profile has no name")?
        .to_string_lossy()
        .into_owned();
    fs::create_dir_all(parent)?;
    // Another Preview process holding the library (a headless agent host).
    let lock = target.join("store/library.lock");
    let _held = if lock.is_file() {
        use fs2::FileExt;
        let file = fs::File::open(&lock)?;
        file.try_lock_exclusive()
            .context("Powermove Preview’s library is open in another process")?;
        Some(file)
    } else {
        None
    };
    let staging = parent.join(format!(".{name}.copying"));
    remove(&staging)?;
    fs::create_dir(&staging)?;
    let mut files = 0;
    clone_tree(&source, &staging, true, &mut files)?;
    let projects = clone_projects(&source, &target, &staging)?;
    // Paths into the main profile now name the same files in Preview's, and
    // the original project files name their clones.
    let mut map = vec![
        Mapping::prefix(&source, &target),
        Mapping::prefix(main, &target),
    ];
    map.extend(
        projects
            .iter()
            .map(|p| Mapping::exact(&p.original, &p.copy)),
    );
    rewrite_tree(&staging, &map)?;
    own_media_storage(&staging, &source)?;
    let record = Record {
        version: 1,
        source: source.clone(),
        copied_at_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64),
        files,
        projects,
    };
    fs::write(staging.join(RECORD), serde_json::to_vec_pretty(&record)?)?;
    // Swap, then bring Preview's own sign-ins and state across.
    let old = parent.join(format!(".{name}.replaced"));
    remove(&old)?;
    let had = target.exists();
    if had {
        fs::rename(&target, &old)?;
    }
    if let Err(error) = fs::rename(&staging, &target) {
        if had {
            let _ = fs::rename(&old, &target);
        }
        return Err(error.into());
    }
    if had {
        for own in OWN {
            let from = old.join(own);
            if fs::symlink_metadata(&from).is_ok() {
                fs::rename(&from, target.join(own))?;
            }
        }
        remove(&old)?;
    }
    Ok(record)
}
fn remove(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(path)?,
        Ok(_) => fs::remove_file(path)?,
        Err(_) => {}
    }
    Ok(())
}
/// Clones `from` into the existing folder `to`, without following links.
fn clone_tree(from: &Path, to: &Path, root: bool, files: &mut usize) -> Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        let text = name.to_string_lossy();
        if root && (OWN.contains(&text.as_ref()) || SKIPPED.contains(&text.as_ref())) {
            continue;
        }
        if LOCKS.contains(&text.as_ref()) {
            continue;
        }
        let (src, dst) = (entry.path(), to.join(&name));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            fs::create_dir(&dst)?;
            clone_tree(&src, &dst, false, files)?;
        } else if kind.is_file() {
            clone_file(&src, &dst)?;
            *files += 1;
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(&src)?, &dst)?;
        }
        // Sockets and pipes belong to a running process: never copied.
    }
    Ok(())
}
/// `<sys/clonefile.h>`: clone a link itself, never its target.
#[cfg(target_os = "macos")]
const CLONE_NOFOLLOW: u32 = 0x0001;
/// An APFS clone (shared blocks, its own copy of the metadata); a plain copy
/// on a volume without clones.
#[cfg(not(target_os = "macos"))]
fn clone_file(from: &Path, to: &Path) -> Result<()> {
    if fs::symlink_metadata(from)?.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
    } else {
        fs::copy(from, to)?;
    }
    Ok(())
}
/// An APFS clone (shared blocks, its own copy of the metadata); a plain copy
/// on a volume without clones.
#[cfg(target_os = "macos")]
fn clone_file(from: &Path, to: &Path) -> Result<()> {
    let (a, b) = (c_path(from)?, c_path(to)?);
    // SAFETY: two owned NUL-terminated paths; CLONE_NOFOLLOW clones a link itself.
    if unsafe { libc::clonefile(a.as_ptr(), b.as_ptr(), CLONE_NOFOLLOW) } == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ENOTSUP) | Some(libc::EXDEV) => {
            fs::copy(from, to)?;
            Ok(())
        }
        _ => Err(anyhow::Error::new(error).context(format!("cloning {}", from.display()))),
    }
}
fn c_path(path: &Path) -> Result<CString> {
    CString::new(path.as_os_str().as_bytes()).context("path holds a NUL byte")
}
/// Each project file the library names outside the main profile is cloned
/// into Preview's `Projects` folder, and its library entry follows the
/// clone (its path, and the file identity the app checks before a save).
/// A file that is missing now is pointed at where its clone would be, so
/// Preview shows it missing and never reaches the original.
fn clone_projects(source: &Path, target: &Path, staging: &Path) -> Result<Vec<CopiedProject>> {
    let store = staging.join("store");
    let Ok(entries) = fs::read_dir(&store) else {
        return Ok(vec![]);
    };
    let mut metas: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy();
            n.starts_with("projectMeta.") && n.ends_with(".json")
        })
        .collect();
    metas.sort();
    let mut copied: Vec<CopiedProject> = vec![];
    for meta_path in metas {
        let Ok(mut meta) = serde_json::from_slice::<serde_json::Value>(&fs::read(&meta_path)?)
        else {
            continue;
        };
        let Some(original) = meta
            .pointer("/file/path")
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
        else {
            continue;
        };
        if !original.is_absolute() || original.starts_with(source) {
            continue;
        }
        let resolved = original.canonicalize().unwrap_or_else(|_| original.clone());
        let known = copied
            .iter()
            .find(|c| c.original == original)
            .map(|c| c.copy.clone());
        let copy = match known {
            Some(copy) => copy,
            None => {
                let name = original
                    .file_name()
                    .map(|n| n.to_owned())
                    .unwrap_or_else(|| "Project.pmv".into());
                let copy = unique(&target.join(PROJECTS), &name, &copied);
                let staged = staging.join(copy.strip_prefix(target)?);
                if resolved.is_file() {
                    fs::create_dir_all(staged.parent().unwrap())?;
                    clone_file(&resolved, &staged)?;
                }
                copied.push(CopiedProject {
                    original: original.clone(),
                    copy: copy.clone(),
                });
                if resolved != original {
                    copied.push(CopiedProject {
                        original: resolved.clone(),
                        copy: copy.clone(),
                    });
                }
                copy
            }
        };
        let staged = staging.join(copy.strip_prefix(target)?);
        let file = meta["file"].as_object_mut().unwrap();
        file.insert("path".into(), copy.to_string_lossy().into_owned().into());
        // The rename into place keeps the clone's device and inode.
        if let Ok(stat) = fs::metadata(&staged) {
            use std::os::unix::fs::MetadataExt;
            if file.contains_key("dev") {
                file.insert("dev".into(), stat.dev().to_string().into());
            }
            if file.contains_key("ino") {
                file.insert("ino".into(), stat.ino().to_string().into());
            }
        }
        fs::write(&meta_path, serde_json::to_vec(&meta)?)?;
    }
    Ok(copied)
}
/// `<folder>/<name>`, or `<stem> 2.<ext>` and on when an earlier clone took it.
fn unique(folder: &Path, name: &std::ffi::OsStr, taken: &[CopiedProject]) -> PathBuf {
    let path = Path::new(name);
    let stem = path.file_stem().unwrap_or(name).to_string_lossy();
    let ext = path.extension().map(|e| e.to_string_lossy());
    (1..)
        .map(|n| {
            let base = if n == 1 {
                stem.to_string()
            } else {
                format!("{stem} {n}")
            };
            folder.join(match &ext {
                Some(ext) => format!("{base}.{ext}"),
                None => base,
            })
        })
        .find(|candidate| !taken.iter().any(|c| &c.copy == candidate))
        .unwrap()
}

/// One path replacement in the copied JSON.
struct Mapping {
    from: Vec<u8>,
    to: Vec<u8>,
    /// Also every path inside `from` (a folder).
    prefix: bool,
}
impl Mapping {
    fn prefix(from: &Path, to: &Path) -> Self {
        Self::new(from, to, true)
    }
    fn exact(from: &Path, to: &Path) -> Self {
        Self::new(from, to, false)
    }
    fn new(from: &Path, to: &Path, prefix: bool) -> Self {
        Self {
            from: json_text(from),
            to: json_text(to),
            prefix,
        }
    }
}
/// A path as JSON writes it inside a string.
fn json_text(path: &Path) -> Vec<u8> {
    let text = serde_json::to_string(&path.to_string_lossy()).unwrap();
    text.as_bytes()[1..text.len() - 1].to_vec()
}
/// Rewrites every `.json` file under `root` in place: each JSON string that
/// is a mapped path (or a `file://` URL of one), or a path inside a mapped
/// folder, names the new place. Everything else keeps its exact bytes.
fn rewrite_tree(root: &Path, map: &[Mapping]) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            rewrite_tree(&path, map)?;
        } else if kind.is_file() && path.extension().is_some_and(|e| e == "json") {
            let bytes = fs::read(&path)?;
            if let Some(rewritten) = rewrite(&bytes, map) {
                // Replace the clone (never write through to shared blocks' owner).
                let temp = path.with_extension("json.rewrite");
                fs::write(&temp, rewritten)?;
                fs::rename(&temp, &path)?;
            }
        }
    }
    Ok(())
}
fn rewrite(bytes: &[u8], map: &[Mapping]) -> Option<Vec<u8>> {
    let finder: Vec<_> = map
        .iter()
        .map(|m| memchr::memmem::Finder::new(&m.from))
        .collect();
    let mut out = Vec::new();
    let mut at = 0;
    let mut changed = false;
    'scan: while at < bytes.len() {
        let Some(found) = finder
            .iter()
            .filter_map(|f| f.find(&bytes[at..]))
            .min()
            .map(|found| at + found)
        else {
            break;
        };
        // Try every mapping that matches here, longest first.
        let mut candidates: Vec<usize> = (0..map.len())
            .filter(|&j| bytes[found..].starts_with(&map[j].from))
            .collect();
        candidates.sort_by_key(|&j| std::cmp::Reverse(map[j].from.len()));
        let starts =
            found > 0 && bytes[found - 1] == b'"' || bytes[..found].ends_with(b"\"file://");
        if starts {
            for j in candidates {
                let end = found + map[j].from.len();
                let next = bytes.get(end).copied();
                let fits = next == Some(b'"') || map[j].prefix && next == Some(b'/');
                if fits {
                    out.extend_from_slice(&bytes[at..found]);
                    out.extend_from_slice(&map[j].to);
                    at = end;
                    changed = true;
                    continue 'scan;
                }
            }
        }
        out.extend_from_slice(&bytes[at..found + 1]);
        at = found + 1;
    }
    out.extend_from_slice(&bytes[at.min(bytes.len())..]);
    changed.then_some(out)
}
/// Settings › Media › Location outside the main profile (a folder the main
/// app keeps its proxies and renders in): Preview makes its own in its own
/// profile instead of writing there.
fn own_media_storage(staging: &Path, source: &Path) -> Result<()> {
    let settings = staging.join("Pro Media/settings.json");
    let Ok(bytes) = fs::read(&settings) else {
        return Ok(());
    };
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Ok(());
    };
    let outside = value
        .get("location")
        .and_then(|l| l.as_str())
        .is_some_and(|l| !Path::new(l).starts_with(source));
    if outside {
        value["location"] = serde_json::Value::Null;
        fs::write(&settings, serde_json::to_vec(&value)?)?;
    }
    Ok(())
}

/// The one place Preview's refusal to write to the main app is enforced: a
/// process-wide sandbox rule, applied once before anything opens. Every
/// process Preview starts inherits it, except the Store helper, which
/// confines itself (no writes at all) and can't do that inside another
/// sandbox.
/// Set in a guarded process's environment: its children run under the rule.
pub const GUARDED: &str = "PM_PREVIEW_GUARDED";
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Guard {
    /// Folders nothing under may change (the main and original profiles).
    pub folders: Vec<PathBuf>,
    /// Project files in the person's folders, and what saving one makes
    /// beside it.
    pub projects: Vec<PathBuf>,
    /// Executables started outside this rule (the Store helper).
    pub unguarded: Vec<PathBuf>,
    /// Folders whose agent CLIs (Claude Code and Codex: `claude/bin/claude`
    /// bundled, `.versions/<install>/bin/codex` downloaded) start outside
    /// this rule. Like the Store helper, they confine themselves: their
    /// shells run under their own sandbox in Project access, and macOS can't
    /// apply a sandbox inside another one (`sandbox_apply: Operation not
    /// permitted`, exit 71, broke every Bash call in Preview). Full access
    /// is the person's own tool, as in a terminal.
    pub agent_clis: Vec<PathBuf>,
}
impl Guard {
    /// The main app's paths as Preview at `preview` sees them: `profiles` (the
    /// main profile, the original app's), the project files Preview's last
    /// copy came from, and every project file the main library names now.
    pub fn for_preview(profiles: &[PathBuf], preview: &Path, unguarded: &[PathBuf]) -> Self {
        let mut guard = Self::default();
        for profile in profiles {
            guard.folders.extend(spellings(profile));
            for project in library_projects(profile) {
                guard.projects.extend(spellings(&project));
            }
        }
        if let Some(record) = record(preview) {
            for project in record.projects {
                guard.projects.extend(spellings(&project.original));
            }
        }
        for exe in unguarded {
            if let Ok(real) = exe.canonicalize() {
                guard.unguarded.push(real);
            }
        }
        for list in [
            &mut guard.folders,
            &mut guard.projects,
            &mut guard.unguarded,
        ] {
            list.sort();
            list.dedup();
        }
        guard
    }
    /// Only the folders, for Powermove Staging: it never reads the library of
    /// the app everyone has, and a project file is the person's to open.
    pub fn for_folders(profiles: &[PathBuf], unguarded: &[PathBuf]) -> Self {
        let list = |paths: Vec<PathBuf>| {
            let mut paths = paths;
            paths.sort();
            paths.dedup();
            paths
        };
        Self {
            folders: list(profiles.iter().flat_map(|p| spellings(p)).collect()),
            unguarded: list(unguarded.iter().filter_map(|exe| exe.canonicalize().ok()).collect()),
            ..Self::default()
        }
    }
    /// The agent CLIs under `roots` start outside the rule (see
    /// [`Guard::agent_clis`]): the profile's `runtimes` (downloaded) and the
    /// bundle's `Resources` (bundled).
    pub fn with_agent_clis(mut self, roots: &[PathBuf]) -> Self {
        for root in roots {
            // The rule matches the path the file system resolves.
            self.agent_clis.push(lenient(root));
        }
        self.agent_clis.sort();
        self.agent_clis.dedup();
        self
    }
    /// The sandbox profile (SBPL).
    pub fn profile(&self) -> String {
        let mut text = String::from("(version 1)\n(allow default)\n");
        for exe in &self.unguarded {
            text.push_str(&format!(
                "(allow process-exec (literal {}) (with no-sandbox))\n",
                sbpl(&exe.to_string_lossy())
            ));
        }
        for root in &self.agent_clis {
            let pattern = format!(
                "^{}/(\\.versions/[^/]+|claude|codex)/bin/(claude|codex)$",
                regex_escape(&root.to_string_lossy())
            );
            text.push_str(&format!(
                "(allow process-exec (regex {}) (with no-sandbox))\n",
                sbpl(&pattern)
            ));
        }
        for folder in &self.folders {
            text.push_str(&format!(
                "(deny file-write* (subpath {}))\n",
                sbpl(&folder.to_string_lossy())
            ));
        }
        for project in &self.projects {
            let (Some(dir), Some(name)) = (project.parent(), project.file_name()) else {
                continue;
            };
            let (dir, name) = (dir.to_string_lossy(), name.to_string_lossy());
            // The file, its record lock, and `.<name>.<id>.<ext>` save files.
            let pattern = format!(
                "^{}/(\\.?{}(\\..*)?|{}\\.pmvlock)$",
                regex_escape(&dir),
                regex_escape(&name),
                regex_escape(&project.file_stem().unwrap_or_default().to_string_lossy())
            );
            text.push_str(&format!(
                "(deny file-write* (literal {}) (regex {}))\n",
                sbpl(&project.to_string_lossy()),
                sbpl(&pattern)
            ));
        }
        text
    }
    /// Applies the rule to this process for the rest of its life. A process
    /// Preview started (an agent's MCP connection) already runs under it
    /// (the rule and [`GUARDED`] pass to every child), and a process can't
    /// take a second sandbox: there it is in force already. Any other
    /// sandbox is refused.
    #[cfg(target_os = "macos")]
    pub fn apply(&self) -> Result<()> {
        use std::ffi::CStr;
        #[link(name = "sandbox")]
        unsafe extern "C" {
            fn sandbox_init(profile: *const i8, flags: u64, error: *mut *mut i8) -> i32;
            fn sandbox_free_error(error: *mut i8);
            fn sandbox_check(pid: i32, operation: *const i8, kind: i32, ...) -> i32;
        }
        // SAFETY: a null operation asks only whether this process is sandboxed.
        let sandboxed = unsafe { sandbox_check(libc::getpid(), std::ptr::null(), 0) } == 1;
        if sandboxed {
            ensure!(
                std::env::var_os(GUARDED).is_some_and(|v| v == "1"),
                "{} can’t protect Powermove’s library inside another sandbox",
                identity().name
            );
            return Ok(());
        }
        let profile = CString::new(self.profile()).context("guard holds a NUL byte")?;
        let mut error = std::ptr::null_mut();
        // SAFETY: owned NUL-terminated profile and a valid out pointer.
        if unsafe { sandbox_init(profile.as_ptr(), 0, &mut error) } != 0 {
            let reason = if error.is_null() {
                "sandbox_init failed".to_owned()
            } else {
                // SAFETY: sandbox_init returned this C string; freed with its API.
                let text = unsafe { CStr::from_ptr(error) }
                    .to_string_lossy()
                    .into_owned();
                unsafe { sandbox_free_error(error) };
                text
            };
            bail!("{} couldn’t protect Powermove’s library: {reason}", identity().name);
        }
        // SAFETY: set once at startup, before this process starts any thread
        // that reads the environment; children inherit it with the rule.
        unsafe { std::env::set_var(GUARDED, "1") };
        Ok(())
    }
}
/// A path as given and as the file system resolves it (the rule matches the
/// resolved path; `/tmp` is `/private/tmp`).
fn spellings(path: &Path) -> Vec<PathBuf> {
    let mut out = vec![path.to_owned()];
    if let Ok(real) = crate::disk::resolved(path)
        && real != path
    {
        out.push(real);
    }
    out
}
/// `path` with its nearest existing ancestor resolved (`/tmp` is
/// `/private/tmp`), for a folder that may not exist yet.
fn lenient(path: &Path) -> PathBuf {
    let mut rest = vec![];
    let mut at = path;
    loop {
        if let Ok(real) = at.canonicalize() {
            return rest.iter().rev().fold(real, |p, part| p.join(part));
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                at = parent;
            }
            _ => return path.to_owned(),
        }
    }
}
/// The project files a profile's library names (read only, metadata files only).
fn library_projects(profile: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(profile.join("store")) else {
        return vec![];
    };
    entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy();
            n.starts_with("projectMeta.") && n.ends_with(".json")
        })
        .filter_map(|p| {
            let meta: serde_json::Value = serde_json::from_slice(&fs::read(p).ok()?).ok()?;
            let path = PathBuf::from(meta.pointer("/file/path")?.as_str()?);
            (path.is_absolute() && !path.starts_with(profile)).then_some(path)
        })
        .collect()
}
fn sbpl(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}
fn regex_escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if "\\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundle_id_picks_the_identity() {
        let plist = |id: &str| {
            format!("<dict><key>CFBundleIdentifier</key>\n\t<string>{id}</string></dict>")
        };
        assert_eq!(
            from_info_plist(Some(&plist("com.powermove.native.preview"))),
            PREVIEW
        );
        for id in ["com.zellzoi.powermove", "com.powermove.native.dev.w180"] {
            assert_eq!(from_info_plist(Some(&plist(id))), SHIPPING);
        }
        assert_eq!(from_info_plist(None), SHIPPING);
    }
    #[test]
    fn the_shipping_identity_is_pinned() {
        assert_eq!(SHIPPING.bundle_id, "com.zellzoi.powermove");
        assert_eq!(SHIPPING.profile_folder, "com.zellzoi.powermove.native-beta");
        assert_eq!(SHIPPING.url_scheme, Some("powermove"));
        assert_eq!(identity(), SHIPPING);
        let support = Path::new("/Users/x/Library/Application Support");
        assert_eq!(
            crate::default_paths(support).native_profile,
            support.join("com.zellzoi.powermove.native-beta")
        );
        assert_ne!(PREVIEW.profile_folder, SHIPPING.profile_folder);
        assert_ne!(PREVIEW.bundle_id, SHIPPING.bundle_id);
        assert_eq!(PREVIEW.url_scheme, None);
    }
    #[test]
    fn rewriting_maps_whole_paths_only_and_keeps_other_bytes() {
        let map = [
            Mapping::prefix(Path::new("/m/prof"), Path::new("/p/prev")),
            Mapping::exact(Path::new("/o/a.pmv"), Path::new("/p/prev/Projects/a.pmv")),
        ];
        let input = br#"{"a":"/m/prof","b":"/m/prof/x.json","c":"/m/profile","d":"file:///m/prof/y","e":"/o/a.pmv","f":"/o/a.pmv.bak","g": "x /m/prof"}"#;
        let out = String::from_utf8(rewrite(input, &map).unwrap()).unwrap();
        assert_eq!(
            out,
            r#"{"a":"/p/prev","b":"/p/prev/x.json","c":"/m/profile","d":"file:///p/prev/y","e":"/p/prev/Projects/a.pmv","f":"/o/a.pmv.bak","g": "x /m/prof"}"#
        );
        assert!(rewrite(br#"{"a":"/m/profile"}"#, &map).is_none());
    }
    #[test]
    fn the_guard_names_profiles_projects_and_their_save_files() {
        let guard = Guard {
            folders: vec!["/m/prof".into()],
            projects: vec!["/o/My \"Cut\".pmv".into()],
            unguarded: vec!["/App/MacOS/pm-store-helper".into()],
            agent_clis: vec!["/P/runtimes".into()],
        };
        let text = guard.profile();
        assert!(text.contains("(deny file-write* (subpath \"/m/prof\"))"));
        assert!(text.contains("(literal \"/o/My \\\"Cut\\\".pmv\")"));
        assert!(text.contains("\\\\.pmvlock"));
        assert!(text.contains(
            "(allow process-exec (literal \"/App/MacOS/pm-store-helper\") (with no-sandbox))"
        ));
        assert!(text.contains(
            "(allow process-exec (regex \"^/P/runtimes/(\\\\.versions/[^/]+|claude|codex)/bin/(claude|codex)$\") (with no-sandbox))"
        ));
    }
}
