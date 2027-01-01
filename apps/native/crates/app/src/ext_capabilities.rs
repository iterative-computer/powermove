//! Layer 6 native capabilities for v4 extensions: filesystem (`fs`), persistent
//! per-extension key-value storage (`storage`), native HTTP (`net.fetch`),
//! clipboard (`clipboard`), and macOS shell/process execution (`shell`).
//!
//! All blocking IO runs on a worker thread, never on the GPUI main thread.
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde_json::{Map, Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, UNIX_EPOCH},
};

const MAX_READ_BYTES: usize = 16 * 1024 * 1024;
const MAX_EXEC_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_EXEC_TIMEOUT_MS: u64 = 30_000;
const MAX_EXEC_TIMEOUT_MS: u64 = 300_000;

/// Expands leading `~` or `~/` to the user's home directory.
pub fn expand_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Path cannot be empty".into());
    }
    if trimmed == "~" {
        return home_dir();
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return Ok(home_dir()?.join(rest));
    }
    Ok(PathBuf::from(trimmed))
}

pub fn home_dir() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "HOME directory is not set".into())
}

fn modified_ms(meta: &fs::Metadata) -> Option<u64> {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
}

fn stat_json(path: &Path) -> Result<Value, String> {
    let link_meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    let is_symlink = link_meta.file_type().is_symlink();
    let meta = fs::metadata(path).unwrap_or(link_meta);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase());
    Ok(json!({
        "name": name,
        "path": path.to_string_lossy(),
        "isDir": meta.is_dir(),
        "isFile": meta.is_file(),
        "isSymlink": is_symlink,
        "isHidden": name.starts_with('.'),
        "size": meta.len(),
        "modifiedMs": modified_ms(&meta),
        "extension": extension,
    }))
}

/// Whose storage a Store extension's values are: its publisher's, apart
/// from another publisher's extension of the same id. `sole`: every release
/// this Mac recorded for it is this publisher's, so what it saved before
/// storage was kept apart is its own and moves with it.
pub struct StorageOwner {
    pub publisher: String,
    pub sole: bool,
}
impl StorageOwner {
    /// Store install `id`'s, by the kernel's record of it; `None` for an
    /// extension the Store didn't install.
    pub fn of(kernel: &dyn pm_compat_runner::StoreAuthority, id: &str) -> Option<Self> {
        let (publisher, sole) = pm_compat_runner::store_install::publisher_of(kernel, id)?;
        Some(Self { publisher, sole })
    }
}
/// One read-modify-write of any extension's storage at a time.
static STORAGE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn safe_name(name: &str) -> Option<String> {
    let clean: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    (!clean.is_empty() && clean != "." && clean != "..").then_some(clean)
}
fn storage_file(
    profile: &Path,
    extension_id: &str,
    owner: Option<&StorageOwner>,
) -> Result<PathBuf, String> {
    let id = safe_name(extension_id).ok_or("Invalid extension storage id")?;
    let root = profile.join("extension-storage");
    let local = root.join(format!("{id}.json"));
    let Some(owner) = owner else {
        return Ok(local);
    };
    let publisher = safe_name(&owner.publisher).ok_or("Invalid extension storage id")?;
    let file = root.join("store").join(publisher).join(format!("{id}.json"));
    if owner.sole && !file.exists() && local.is_file() {
        fs::create_dir_all(file.parent().ok_or("Invalid extension storage id")?)
            .map_err(|e| e.to_string())?;
        fs::rename(&local, &file).map_err(|e| e.to_string())?;
    }
    Ok(file)
}

fn load_storage(path: &Path) -> Map<String, Value> {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn save_storage(path: &Path, map: &Map<String, Value>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.tmp.{}.{n}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(&Value::Object(map.clone())).map_err(|e| e.to_string())?;
    fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}

/// Dispatches any worker-safe Layer 6 extension capability (`ext.fs.*`,
/// `ext.storage.*`, `ext.net.*`, `ext.shell.exec`). `owner`: a Store
/// extension's ([`StorageOwner::of`]), whose storage is its publisher's.
pub fn run_worker_op(
    profile: &Path,
    panel: &str,
    owner: Option<&StorageOwner>,
    operation: &str,
    input: &Value,
) -> Result<Value, String> {
    let _held = operation
        .starts_with("ext.storage.")
        .then(|| STORAGE.lock().unwrap_or_else(|e| e.into_inner()));
    match operation {
        "ext.fs.homeDir" => Ok(json!(home_dir()?.to_string_lossy())),
        "ext.fs.listDir" => {
            let raw = input["path"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("~");
            let dir = expand_path(raw)?;
            let include_hidden = input["includeHidden"].as_bool().unwrap_or(true);
            let entries = fs::read_dir(&dir)
                .map_err(|e| format!("Could not read {}: {e}", dir.display()))?;
            let mut items: Vec<Value> = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let is_hidden = name.starts_with('.');
                if !include_hidden && is_hidden {
                    continue;
                }
                let path = entry.path();
                if let Ok(item) = stat_json(&path) {
                    items.push(item);
                }
            }
            // Directories first, then case-insensitive alphabetical.
            items.sort_by(|a, b| {
                let ad = a["isDir"].as_bool().unwrap_or(false);
                let bd = b["isDir"].as_bool().unwrap_or(false);
                bd.cmp(&ad).then_with(|| {
                    a["name"]
                        .as_str()
                        .unwrap_or("")
                        .to_lowercase()
                        .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
                })
            });
            let parent = dir.parent().map(|p| p.to_string_lossy().into_owned());
            Ok(json!({
                "path": dir.to_string_lossy(),
                "parent": parent,
                "entries": items,
            }))
        }
        "ext.fs.stat" => {
            let path = expand_path(input["path"].as_str().unwrap_or(""))?;
            if !path.exists() && fs::symlink_metadata(&path).is_err() {
                return Ok(Value::Null);
            }
            stat_json(&path)
        }
        "ext.fs.exists" => {
            let path = expand_path(input["path"].as_str().unwrap_or(""))?;
            Ok(json!(path.exists() || fs::symlink_metadata(&path).is_ok()))
        }
        "ext.fs.readText" => {
            let path = expand_path(input["path"].as_str().unwrap_or(""))?;
            let limit = input["maxBytes"]
                .as_u64()
                .map(|n| (n as usize).min(MAX_READ_BYTES))
                .unwrap_or(MAX_READ_BYTES);
            let mut file = fs::File::open(&path)
                .map_err(|e| format!("Could not open {}: {e}", path.display()))?;
            let mut buf = Vec::new();
            std::io::Read::by_ref(&mut file)
                .take((limit + 1) as u64)
                .read_to_end(&mut buf)
                .map_err(|e| e.to_string())?;
            if buf.len() > limit {
                return Err(format!("File exceeds limit of {limit} bytes"));
            }
            let text = String::from_utf8_lossy(&buf).into_owned();
            Ok(json!(text))
        }
        "ext.fs.readBytes" => {
            let path = expand_path(input["path"].as_str().unwrap_or(""))?;
            let limit = input["maxBytes"]
                .as_u64()
                .map(|n| (n as usize).min(MAX_READ_BYTES))
                .unwrap_or(MAX_READ_BYTES);
            let mut file = fs::File::open(&path)
                .map_err(|e| format!("Could not open {}: {e}", path.display()))?;
            let mut buf = Vec::new();
            std::io::Read::by_ref(&mut file)
                .take((limit + 1) as u64)
                .read_to_end(&mut buf)
                .map_err(|e| e.to_string())?;
            if buf.len() > limit {
                return Err(format!("File exceeds limit of {limit} bytes"));
            }
            Ok(json!(BASE64.encode(&buf)))
        }
        "ext.fs.writeText" => {
            let path = expand_path(input["path"].as_str().unwrap_or(""))?;
            let content = input["content"].as_str().unwrap_or("");
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::write(&path, content.as_bytes()).map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }
        "ext.fs.writeBytes" => {
            let path = expand_path(input["path"].as_str().unwrap_or(""))?;
            let encoded = input["base64"].as_str().unwrap_or("");
            let bytes = BASE64.decode(encoded).map_err(|e| e.to_string())?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::write(&path, bytes).map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }
        "ext.fs.mkdir" => {
            let path = expand_path(input["path"].as_str().unwrap_or(""))?;
            fs::create_dir_all(&path).map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }
        "ext.fs.rename" => {
            let from = expand_path(input["from"].as_str().unwrap_or(""))?;
            let to = expand_path(input["to"].as_str().unwrap_or(""))?;
            fs::rename(&from, &to).map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }
        "ext.fs.trash" => {
            let path = expand_path(input["path"].as_str().unwrap_or(""))?;
            trash_item(&path)?;
            Ok(Value::Null)
        }

        "ext.storage.get" => {
            let key = input["key"].as_str().ok_or("storage.get needs a key")?;
            let file = storage_file(profile, panel, owner)?;
            let map = load_storage(&file);
            Ok(map.get(key).cloned().unwrap_or(Value::Null))
        }
        "ext.storage.set" => {
            let key = input["key"].as_str().ok_or("storage.set needs a key")?;
            let file = storage_file(profile, panel, owner)?;
            let mut map = load_storage(&file);
            if input["value"].is_null() {
                map.remove(key);
            } else {
                map.insert(key.to_owned(), input["value"].clone());
            }
            save_storage(&file, &map)?;
            Ok(Value::Null)
        }
        "ext.storage.delete" => {
            let key = input["key"].as_str().ok_or("storage.delete needs a key")?;
            let file = storage_file(profile, panel, owner)?;
            let mut map = load_storage(&file);
            map.remove(key);
            save_storage(&file, &map)?;
            Ok(Value::Null)
        }
        "ext.storage.keys" => {
            let file = storage_file(profile, panel, owner)?;
            let map = load_storage(&file);
            let keys: Vec<Value> = map.keys().cloned().map(Value::String).collect();
            Ok(Value::Array(keys))
        }
        "ext.storage.getAll" => {
            let file = storage_file(profile, panel, owner)?;
            Ok(Value::Object(load_storage(&file)))
        }
        "ext.storage.clear" => {
            let file = storage_file(profile, panel, owner)?;
            if file.exists() {
                let _ = fs::remove_file(&file);
            }
            Ok(Value::Null)
        }

        "ext.net.fetch" => run_fetch(input),

        "ext.shell.exec" => run_exec(input),

        _ => Err(format!("Unknown extension worker op: {operation}")),
    }
}

fn trash_item(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSFileManager, NSString, NSURL};
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let fm = NSFileManager::defaultManager();
        fm.trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|e| format!("Could not move to Trash: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "linux")]
    crate::file_coordination::trash_item(path).map_err(|e| format!("Could not move to the trash: {e}"))
}

#[cfg(not(target_os = "macos"))]
fn run_fetch(input: &Value) -> Result<Value, String> {
    fetch_within(input, pm_compat_runner::net::Reach::Open)
}
#[cfg(target_os = "macos")]
fn run_fetch(input: &Value) -> Result<Value, String> {
    let url = input["url"].as_str().ok_or("net.fetch needs a url")?;
    let parsed = url::Url::parse(url).map_err(|e| format!("Invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("net.fetch only supports http:// and https:// URLs".into());
    }
    let method = input["method"]
        .as_str()
        .unwrap_or("GET")
        .to_ascii_uppercase();
    let timeout_secs = input["timeoutMs"]
        .as_u64()
        .map(|ms| (ms.max(1000) as f64 / 1000.0).min(120.0))
        .unwrap_or(30.0);

    let header_file = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
    let body_out = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;

    let mut cmd = pm_environment::curl().map_err(|e| e.to_string())?;
    cmd.arg("-sS")
        .arg("-L")
        .arg("--max-time")
        .arg(format!("{timeout_secs:.1}"))
        .arg("-X")
        .arg(&method)
        .arg("-D")
        .arg(header_file.path())
        .arg("-o")
        .arg(body_out.path())
        .arg("-w")
        .arg("%{http_code}");

    if let Some(headers) = input["headers"].as_object() {
        for (k, v) in headers {
            if let Some(val) = v.as_str()
                && !k.contains('\r')
                && !k.contains('\n')
                && !val.contains('\r')
                && !val.contains('\n')
            {
                cmd.arg("-H").arg(format!("{k}: {val}"));
            }
        }
    }

    let body_bytes: Option<Vec<u8>> = if let Some(b64) = input["bodyBase64"].as_str() {
        Some(BASE64.decode(b64).map_err(|e| e.to_string())?)
    } else {
        input["body"].as_str().map(|s| s.as_bytes().to_vec())
    };
    if body_bytes.is_some() {
        cmd.arg("--data-binary").arg("@-");
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.arg(url);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| format!("fetch failed: {e}"))?;
    if let (Some(mut stdin), Some(bytes)) = (child.stdin.take(), body_bytes) {
        let _ = stdin.write_all(&bytes);
    }
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if err.is_empty() {
            "Network request failed".into()
        } else {
            err
        });
    }

    let status: u16 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .unwrap_or(0);
    let raw_headers = fs::read_to_string(header_file.path()).unwrap_or_default();
    let mut headers = Map::new();
    let mut status_text = String::new();
    // Use the final response header block (after any redirects).
    if let Some(last_block) = raw_headers
        .split("\r\n\r\n")
        .filter(|b| !b.trim().is_empty())
        .last()
    {
        for (idx, line) in last_block.lines().enumerate() {
            if idx == 0 {
                let parts: Vec<&str> = line.splitn(3, ' ').collect();
                status_text = parts.get(2).copied().unwrap_or("").trim().to_owned();
            } else if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_lowercase(), json!(v.trim()));
            }
        }
    }
    let body = fs::read(body_out.path()).map_err(|e| e.to_string())?;
    if body.len() > MAX_READ_BYTES {
        return Err("Response body exceeded 16 MiB limit".into());
    }
    Ok(fetch_reply(status, &status_text, headers, &body))
}

fn fetch_reply(status: u16, status_text: &str, headers: Map<String, Value>, body: &[u8]) -> Value {
    json!({
        "ok": (200..300).contains(&status),
        "status": status,
        "statusText": status_text,
        "headers": headers,
        "text": String::from_utf8_lossy(body),
        "bodyBase64": BASE64.encode(body),
    })
}

/// A Store extension's `net.fetch`, held to the rules its v1–3 code has
/// (`net::Reach::Public`): public HTTPS hosts only, at the request and at every
/// redirect hop, never this Mac, its network or a link-local address, and the
/// 16 MiB cap kept while the body arrives.
pub fn run_public_fetch(input: &Value) -> Result<Value, String> {
    fetch_within(input, pm_compat_runner::net::Reach::Public)
}
fn fetch_within(input: &Value, reach: pm_compat_runner::net::Reach) -> Result<Value, String> {
    let url = input["url"].as_str().ok_or("net.fetch needs a url")?;
    let timeout_ms = input["timeoutMs"]
        .as_u64()
        .map(|ms| ms.clamp(1000, 120_000))
        .unwrap_or(30_000);
    let headers = input["headers"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
        .filter(|(name, value)| !(name.contains(['\r', '\n']) || value.contains(['\r', '\n'])))
        .collect();
    let body = match input["bodyBase64"].as_str() {
        Some(b64) => BASE64.decode(b64).map_err(|e| e.to_string())?,
        None => input["body"]
            .as_str()
            .unwrap_or_default()
            .as_bytes()
            .to_vec(),
    };
    let response = pm_compat_runner::net::send(
        pm_runtime_v8::FetchRequest {
            url: url.to_owned(),
            method: input["method"]
                .as_str()
                .unwrap_or("GET")
                .to_ascii_uppercase(),
            headers,
            body,
            max_response_bytes: MAX_READ_BYTES,
            deadline: std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms),
        },
        reach,
    )
    .map_err(|error| match error {
        pm_runtime_v8::Error::Host(message) => message,
        pm_runtime_v8::Error::Quota(_) => "Response body exceeded 16 MiB limit".into(),
        other => other.to_string(),
    })?;
    let headers = response
        .headers
        .into_iter()
        .map(|(name, value)| (name.to_lowercase(), json!(value)))
        .collect();
    Ok(fetch_reply(response.status, "", headers, &response.body))
}

/// Extensions' web `fetch()` (`pm_builtins::Builtins::set_fetch`): a local
/// extension's goes anywhere; a Store extension's, past its `network` grant,
/// only to public HTTPS hosts, as its `net.fetch` does.
pub fn web_fetch(
    request: pm_runtime_v8::FetchRequest,
    confined: bool,
    cancel: pm_runtime_v8::Cancellation,
) -> pm_runtime_v8::Result<Box<dyn pm_runtime_v8::HostRequest>> {
    use pm_compat_runner::net::{Reach, fetch};
    fetch(
        request,
        if confined { Reach::Public } else { Reach::Open },
        cancel,
    )
}

fn run_exec(input: &Value) -> Result<Value, String> {
    let program = input["program"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("shell.exec needs a program")?;
    let args: Vec<String> = input["args"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let timeout_ms = input["timeoutMs"]
        .as_u64()
        .unwrap_or(DEFAULT_EXEC_TIMEOUT_MS)
        .clamp(100, MAX_EXEC_TIMEOUT_MS);

    let mut cmd = Command::new(program);
    cmd.args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = input["cwd"].as_str().filter(|s| !s.is_empty()) {
        cmd.current_dir(expand_path(cwd)?);
    }
    if let Some(env) = input["env"].as_object() {
        for (k, v) in env {
            if let Some(val) = v.as_str() {
                cmd.env(k, val);
            }
        }
    }
    if input["stdin"].is_string() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start {program}: {e}"))?;
    if let (Some(mut stdin), Some(text)) = (child.stdin.take(), input["stdin"].as_str()) {
        let _ = stdin.write_all(text.as_bytes());
    }

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let out_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let _ = pipe.take(MAX_EXEC_OUTPUT_BYTES as u64).read_to_end(&mut buf);
        }
        buf
    });
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stderr_pipe {
            let _ = pipe.take(MAX_EXEC_OUTPUT_BYTES as u64).read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut timed_out = false;
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break Some(status),
            None if Instant::now() >= deadline => {
                timed_out = true;
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let stdout = String::from_utf8_lossy(&out_reader.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&err_reader.join().unwrap_or_default()).into_owned();
    Ok(json!({
        "code": status.and_then(|s| s.code()).unwrap_or(-1),
        "stdout": stdout,
        "stderr": stderr,
        "timedOut": timed_out,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fs_list_read_write_and_hidden_files() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("profile");
        let work = tmp.path().join("work");
        fs::create_dir_all(&work).unwrap();
        let file = work.join("hello.txt");
        let hidden = work.join(".secret");

        run_worker_op(
            &profile,
            "file-browser",
            None,
            "ext.fs.writeText",
            &json!({"path": file.to_string_lossy(), "content": "hi powermove"}),
        )
        .unwrap();
        run_worker_op(
            &profile,
            "file-browser",
            None,
            "ext.fs.writeText",
            &json!({"path": hidden.to_string_lossy(), "content": "dotfile"}),
        )
        .unwrap();

        let text = run_worker_op(
            &profile,
            "file-browser",
            None,
            "ext.fs.readText",
            &json!({"path": file.to_string_lossy()}),
        )
        .unwrap();
        assert_eq!(text, json!("hi powermove"));

        let listed = run_worker_op(
            &profile,
            "file-browser",
            None,
            "ext.fs.listDir",
            &json!({"path": work.to_string_lossy(), "includeHidden": true}),
        )
        .unwrap();
        let names: Vec<&str> = listed["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["name"].as_str())
            .collect();
        assert_eq!(names, vec![".secret", "hello.txt"]);

        let visible_only = run_worker_op(
            &profile,
            "file-browser",
            None,
            "ext.fs.listDir",
            &json!({"path": work.to_string_lossy(), "includeHidden": false}),
        )
        .unwrap();
        let vis_names: Vec<&str> = visible_only["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["name"].as_str())
            .collect();
        assert_eq!(vis_names, vec!["hello.txt"]);
    }

    #[test]
    fn persistent_storage_round_trips_and_clears() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path();
        run_worker_op(profile, "my-ext", None,
            "ext.storage.set",
            &json!({"key": "lastFolder", "value": "/Users/test"}),
        )
        .unwrap();
        assert_eq!(
            run_worker_op(profile, "my-ext", None, "ext.storage.get", &json!({"key": "lastFolder"}))
                .unwrap(),
            json!("/Users/test")
        );
        assert_eq!(
            run_worker_op(profile, "my-ext", None, "ext.storage.keys", &json!({})).unwrap(),
            json!(["lastFolder"])
        );
        run_worker_op(profile, "my-ext", None, "ext.storage.clear", &json!({})).unwrap();
        assert_eq!(
            run_worker_op(profile, "my-ext", None, "ext.storage.get", &json!({"key": "lastFolder"}))
                .unwrap(),
            Value::Null
        );
    }

    /// Final review 11: two publishers' extensions of one id keep their
    /// own values; what was saved before belongs to a sole publisher; and
    /// saves made at once all land.
    #[test]
    fn store_storage_is_the_publishers_and_concurrent_saves_all_land() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path();
        let owner = |publisher: &str, sole| StorageOwner { publisher: publisher.into(), sole };
        let set = |owner: Option<&StorageOwner>, key: &str, value: Value| {
            run_worker_op(profile, "clock", owner, "ext.storage.set", &json!({"key": key, "value": value}))
                .unwrap();
        };
        let get = |owner: Option<&StorageOwner>, key: &str| {
            run_worker_op(profile, "clock", owner, "ext.storage.get", &json!({"key": key})).unwrap()
        };
        set(None, "before", json!(1));
        let (a, b) = (owner("publisher-a", true), owner("publisher-b", false));
        assert_eq!(get(Some(&a), "before"), json!(1));
        set(Some(&a), "secret", json!("a"));
        assert_eq!(get(Some(&b), "secret"), Value::Null);
        assert_eq!(get(Some(&b), "before"), Value::Null);
        set(Some(&b), "secret", json!("b"));
        assert_eq!(get(Some(&a), "secret"), json!("a"));
        std::thread::scope(|scope| {
            for n in 0..16 {
                let a = &a;
                scope.spawn(move || set(Some(a), &format!("k{n}"), json!(n)));
            }
        });
        let keys = run_worker_op(profile, "clock", Some(&a), "ext.storage.keys", &json!({})).unwrap();
        assert_eq!(keys.as_array().unwrap().len(), 18);
    }

    #[test]
    fn shell_exec_runs_commands_with_stdout() {
        let tmp = tempfile::tempdir().unwrap();
        let out = run_worker_op(tmp.path(), "my-ext", None,
            "ext.shell.exec",
            &json!({"program": "/bin/echo", "args": ["hello"]}),
        )
        .unwrap();
        assert_eq!(out["code"], 0);
        assert_eq!(out["stdout"], "hello\n");
        assert_eq!(out["timedOut"], false);
    }

    /// One reply from a loopback server, and whether anything connected.
    fn serve_once() -> (u16, std::thread::JoinHandle<bool>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                if let Ok((mut stream, _)) = listener.accept() {
                    stream.set_nonblocking(false).unwrap();
                    let _ = stream.read(&mut [0; 2048]);
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\npong",
                    );
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            false
        });
        (port, server)
    }

    /// A Store extension's `net.fetch` keeps v1–3's rules: never this Mac or
    /// a private address, before anything connects.
    #[test]
    fn a_store_extensions_net_fetch_reaches_public_https_only() {
        let (port, server) = serve_once();
        for url in [
            format!("http://127.0.0.1:{port}/"),
            format!("https://127.0.0.1:{port}/"),
            "https://192.168.1.1/".to_owned(),
            "https://10.0.0.1/".to_owned(),
            "https://169.254.169.254/latest/meta-data".to_owned(),
        ] {
            let refused = run_public_fetch(&json!({ "url": url })).unwrap_err();
            assert!(
                refused.contains("Extensions cannot reach"),
                "{url}: {refused}"
            );
        }
        assert!(!server.join().unwrap(), "a refused fetch connected");
    }

    /// A person's own extension reaches this computer's servers too.
    #[test]
    fn a_local_extensions_net_fetch_reaches_this_computer() {
        let (port, server) = serve_once();
        let reply = run_worker_op(
            tempfile::tempdir().unwrap().path(),
            "my-ext",
            None,
            "ext.net.fetch",
            &json!({ "url": format!("http://127.0.0.1:{port}/") }),
        )
        .unwrap();
        assert_eq!((&reply["status"], &reply["text"], &reply["ok"]), (&json!(200), &json!("pong"), &json!(true)));
        assert!(server.join().unwrap());
    }

    /// The web's `fetch()`: a local extension reaches this Mac; a Store one
    /// (`confined`) does not.
    #[test]
    fn store_and_local_web_fetch_take_their_own_reach() {
        let request = |url: String| pm_runtime_v8::FetchRequest {
            url,
            method: "GET".into(),
            headers: vec![],
            body: vec![],
            max_response_bytes: 1024,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(10),
        };
        let settle = |mut request: Box<dyn pm_runtime_v8::HostRequest>| loop {
            if let Some(result) = request.poll() {
                break result;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let (port, server) = serve_once();
        let url = format!("http://127.0.0.1:{port}/ping");
        let confined = settle(web_fetch(request(url.clone()), true, Default::default()).unwrap());
        assert!(
            matches!(&confined, Err(pm_runtime_v8::Error::Host(m)) if m.contains("Extensions cannot reach")),
            "{confined:?}"
        );
        let local = settle(web_fetch(request(url), false, Default::default()).unwrap()).unwrap();
        assert_eq!((local.status, &local.body[..]), (200, &b"pong"[..]));
        assert!(server.join().unwrap());
    }
}
