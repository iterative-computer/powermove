//! Compatible model connections carried over from v1 (`<profile>/agent-provider.json`).
//! Existing saved connections keep running via [`Chat`], and Settings › Providers
//! exposes a single quiet "Remove connection" row backed by [`fact`] and [`disconnect`].
use crate::cloud::{Keychain, Vault};
use gpui::{App, AsyncApp, Global};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// One leaked string per origin ever reached (a handful per person).
pub(crate) fn origin_static(origin: String) -> &'static str {
    static SEEN: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap();
    if let Some(found) = seen.iter().find(|o| **o == origin) {
        return found;
    }
    let leaked: &'static str = Box::leak(origin.into_boxed_str());
    seen.push(leaked);
    leaked
}

fn read_saved(profile: &Path) -> Option<Value> {
    let value: Value =
        serde_json::from_slice(&std::fs::read(profile.join("agent-provider.json")).ok()?).ok()?;
    value["model"]
        .as_str()
        .is_some_and(|m| !m.is_empty())
        .then_some(value)
}

fn remove_saved(profile: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(profile.join("agent-provider.json")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The saved connection for agent runs (`pm_agents::compatible`): the file,
/// the Keychain key per address and a streamed chat POST held to its origin.
#[derive(Debug)]
pub struct Chat {
    pub profile: PathBuf,
}
impl pm_agents::compatible::ChatHost for Chat {
    fn saved(&self) -> Option<pm_agents::compatible::Saved> {
        let bytes = std::fs::read(self.profile.join("agent-provider.json")).ok()?;
        serde_json::from_slice::<pm_agents::compatible::Saved>(&bytes)
            .ok()
            .filter(|saved| !saved.model.is_empty() && !saved.base_url.is_empty())
    }
    fn key(&self, endpoint: &str) -> Option<String> {
        #[cfg(target_os = "macos")]
        let bytes = Keychain::named("Model Provider", endpoint).read().ok()??;
        #[cfg(not(target_os = "macos"))]
        let bytes = crate::cloud::keychain::read("Model Provider", endpoint).ok()??;
        String::from_utf8(bytes).ok()
    }
    fn stream(
        &self,
        url: &str,
        key: Option<&str>,
        body: Vec<u8>,
        stop: &std::sync::atomic::AtomicBool,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<u16, String> {
        use pm_agents::edge::{Chunk, Net as _, NetRequest};
        let mut headers = vec![("Content-Type".to_owned(), "application/json".to_owned())];
        if let Some(key) = key {
            headers.push(("Authorization".into(), format!("Bearer {key}")));
        }
        let mut status = None;
        let request = NetRequest {
            url,
            method: "POST",
            headers: &headers,
            body: &body,
        };
        crate::provider_keys::SystemNet.stream(&request, stop, &mut |chunk| match chunk {
            Chunk::Status(code) => {
                status = Some(code);
                Ok(())
            }
            Chunk::Data(bytes) if status.is_some_and(|s| (200..300).contains(&s)) => sink(bytes),
            Chunk::Data(_) => Ok(()),
        })?;
        Ok(status.unwrap_or(200))
    }
}

struct Provider {
    profile: PathBuf,
    saved: Option<Value>,
    revision: u64,
}
impl Global for Provider {}

/// Reads the saved connection (off the main thread) for Settings › Providers.
pub fn init(profile: PathBuf, cx: &mut App) {
    if cx.has_global::<Provider>() {
        return;
    }
    cx.set_global(Provider {
        profile: profile.clone(),
        saved: None,
        revision: 1,
    });
    let read = cx
        .background_executor()
        .spawn(async move { read_saved(&profile) });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let saved = read.await;
        cx.update(|cx| {
            cx.global_mut::<Provider>().saved = saved;
            changed(cx);
        });
    })
    .detach();
}

fn changed(cx: &mut App) {
    cx.global_mut::<Provider>().revision += 1;
    // Deferred: a command arrives inside its editor's update, and every
    // editor (that one too) republishes Settings.
    cx.defer(|cx| {
        for editor in crate::entry::editors(cx) {
            editor.update(cx, |c, cx| c.update_builtins(cx));
        }
    });
}

/// Settings › Providers reads this through the built-in facts. No key.
pub fn fact(cx: &App) -> Value {
    let Some(p) = cx.try_global::<Provider>() else {
        return Value::Null;
    };
    match &p.saved {
        Some(saved) => json!({
            "revision": p.revision,
            "connected": true,
            "url": saved["baseUrl"],
            "model": saved["model"],
        }),
        None => json!({ "revision": p.revision, "connected": false }),
    }
}

/// Settings › Providers › Remove connection: removes the migrated file; keys stay (S071).
pub fn disconnect(cx: &mut App) {
    if !cx.has_global::<Provider>() {
        return;
    }
    let profile = cx.global::<Provider>().profile.clone();
    let task = cx
        .background_executor()
        .spawn(async move { remove_saved(&profile) });
    cx.spawn(async move |cx: &mut AsyncApp| {
        if task.await.is_ok() {
            cx.update(|cx| {
                cx.global_mut::<Provider>().saved = None;
                changed(cx);
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::Chat;
    use pm_agents::compatible::{ChatHost, Stream};
    use std::{
        io::BufRead,
        sync::atomic::{AtomicBool, Ordering},
        time::{Duration, Instant},
    };
    /// The fake OpenAI-compatible server; killed on drop.
    struct Fake(std::process::Child, u16);
    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    fn fake() -> Fake {
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../builtins/fixtures/fake-openai.py");
        let mut child = std::process::Command::new(script)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port = line.trim().parse().unwrap();
        Fake(child, port)
    }
    fn body(prompt: &str) -> Vec<u8> {
        serde_json::json!({"model":"fixture-model","stream":true,
            "messages":[{"role":"user","content":prompt}]})
        .to_string()
        .into_bytes()
    }
    #[test]
    #[cfg_attr(not(target_os = "macos"), ignore = "an extension loads nothing from the network here yet")]
    fn the_saved_connection_streams_its_reply_as_it_arrives_and_stops() {
        let profile = tempfile::tempdir().unwrap();
        let server = fake();
        let base = format!("http://127.0.0.1:{}/v1", server.1);
        std::fs::write(
            profile.path().join("agent-provider.json"),
            serde_json::json!({"baseUrl":base,"model":"fixture-model","vision":false,
                "hasKey":false,"models":["fixture-model"]})
            .to_string(),
        )
        .unwrap();
        let chat = Chat {
            profile: profile.path().into(),
        };
        let saved = chat.saved().unwrap();
        assert_eq!(saved.model, "fixture-model");
        let url = format!("{base}/chat/completions");
        // A whole reply, through the same SSE reader runs use.
        let mut stream = Stream::default();
        let stop = AtomicBool::new(false);
        let status = chat
            .stream(&url, None, body("Hello"), &stop, &mut |bytes| {
                stream.push(bytes).map(|_| ())
            })
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(stream.finish().unwrap().content, "Saw: Hello");
        // A slow reply arrives a fragment at a time; Stop ends it at once.
        let started = Instant::now();
        let mut first = None;
        let stop = AtomicBool::new(false);
        let result = chat.stream(&url, None, body("slow"), &stop, &mut |bytes| {
            if String::from_utf8_lossy(bytes).contains("token0") {
                first.get_or_insert(started.elapsed());
                stop.store(true, Ordering::Release);
            }
            Ok(())
        });
        assert_eq!(result.unwrap_err(), "Stopped.");
        assert!(first.unwrap() < Duration::from_secs(5), "{first:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
        // A refused address reports its status and feeds nothing to the reader.
        let mut fed = false;
        let status = chat
            .stream(
                &format!("{base}/missing"),
                None,
                body("x"),
                &AtomicBool::new(false),
                &mut |_| {
                    fed = true;
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(status, 404);
        assert!(!fed);
    }
}
