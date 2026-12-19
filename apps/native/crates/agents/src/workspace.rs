//! Session path and sign-in fencing for provider threads.
use crate::{
    Access, Provider, error,
    runtime::{atomic_write, unique},
    valid_id,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub fn safe_component(value: &str) -> String {
    let mut out = String::new();
    for c in value.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-');
    let value = if out.is_empty() { "project" } else { out };
    value.chars().take(120).collect()
}
pub fn session_path(
    profile: &Path,
    project: &str,
    provider: Provider,
    authority: Access,
    thread: Option<&str>,
) -> io::Result<PathBuf> {
    if authority == Access::Editor {
        return Err(error("Editor sessions are ephemeral"));
    }
    let part = if provider == Provider::Chatgpt {
        String::new()
    } else {
        format!("-{}", provider.name())
    };
    let authority = if authority == Access::Computer {
        "computer"
    } else {
        "project"
    };
    let mut dir = profile.join("Agent State").join(safe_component(project));
    if let Some(id) = thread {
        if !valid_id(id, 120) {
            return Err(error("Invalid agent thread id"));
        }
        dir = dir.join("threads").join(id);
    }
    Ok(dir.join(format!("session-v2{part}-{authority}.txt")))
}
/// A provider session id a host may pass on a command line.
pub fn valid_session_id(id: &str) -> bool {
    valid_id(id, 200) && id.as_bytes()[0].is_ascii_alphanumeric()
}
/// A record of session `id`, written whole; a record of another session it
/// replaces is archived.
pub fn write_session_record(path: &Path, id: &str, bytes: &[u8]) -> io::Result<()> {
    if path.exists() {
        let previous = fs::read(path)?;
        let session = serde_json::from_slice::<serde_json::Value>(&previous)
            .ok()
            .and_then(|record| record["session"].as_str().map(str::to_owned))
            .unwrap_or_else(|| String::from_utf8_lossy(&previous).trim().to_owned());
        if session != id {
            atomic_write(
                &path.with_extension(format!("{}.archived", unique())),
                &previous,
            )?;
        }
    }
    atomic_write(path, bytes)
}
/// Who `provider` runs as in this profile: a mark each sign-in or sign-out
/// replaces (`sign_in_changed`). A session kept under another mark is never
/// continued.
pub fn sign_in_mark(profile: &Path, provider: Provider) -> String {
    fs::read_to_string(sign_in_file(profile, provider))
        .map(|mark| mark.trim().to_owned())
        .unwrap_or_default()
}
/// `provider` signed out, or in as someone who may be another person: the
/// sessions the profile's threads kept for it are forgotten, and a run that
/// began before is never kept.
pub fn sign_in_changed(profile: &Path, provider: Provider) {
    let file = sign_in_file(profile, provider);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    if let Some(folder) = file.parent()
        && fs::create_dir_all(folder).is_ok()
    {
        let _ = atomic_write(&file, format!("{nanos}-{}", unique()).as_bytes());
    }
    forget_sessions(profile, provider);
}
fn sign_in_file(profile: &Path, provider: Provider) -> PathBuf {
    profile
        .join("Agent State")
        .join(format!("sign-in-{}.txt", provider.name()))
}
fn forget_sessions(profile: &Path, provider: Provider) {
    let part = if provider == Provider::Chatgpt {
        String::new()
    } else {
        format!("-{}", provider.name())
    };
    let names = [
        format!("session-v2{part}-project.txt"),
        format!("session-v2{part}-computer.txt"),
    ];
    let Ok(projects) = fs::read_dir(profile.join("Agent State")) else {
        return;
    };
    for project in projects.flatten() {
        let Ok(threads) = fs::read_dir(project.path().join("threads")) else {
            continue;
        };
        for thread in threads.flatten() {
            for name in &names {
                let _ = fs::remove_file(thread.path().join(name));
            }
        }
    }
}
