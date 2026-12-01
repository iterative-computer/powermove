//! Settings › Transcription and the speech model store, in a process of its
//! own: the store is installed once per process.
use pm_builtins::Builtins;
use pm_kernel::{KernelActor, KernelConfig, OpenSource};
use pm_runtime_v8::{Evaluation, Ticket};
use serde_json::json;
use std::{
    thread,
    time::{Duration, Instant},
};

fn finish(ticket: Ticket<Evaluation>) -> Evaluation {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(result) = ticket.try_take() {
            return result.expect("v4 worker execution");
        }
        assert!(Instant::now() < deadline, "v4 ticket timed out");
        thread::sleep(Duration::from_millis(1));
    }
}

/// A speech model download (or a clone of another app's copy) ends on the
/// store's worker, which only wakes the host. An open Settings › Transcription
/// is published again on that wake, so its row turns from Download to In Use
/// with its real size, without the window being reopened; once per change.
#[test]
fn an_open_settings_shows_a_finished_speech_model_without_reopening() {
    use sha2::Digest;
    let actor = KernelActor::spawn(KernelConfig::default());
    let project = pm_model::json::parse(r##"{"id":"synthetic","name":"Synthetic Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[]}"##).unwrap();
    actor
        .handle()
        .open("synthetic", OpenSource::Untitled(project))
        .wait()
        .unwrap()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("pm-builtins-speech-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bytes = vec![5u8; 4096];
    std::fs::write(dir.join("source.gguf"), &bytes).unwrap();
    let mut model = pm_transcribe::store::catalog()[0].clone();
    model.files = vec![pm_transcribe::store::File {
        name: "model.gguf".into(),
        url: format!("file://{}", dir.join("source.gguf").display()),
        size: bytes.len() as u64,
        sha256: format!("{:x}", sha2::Sha256::digest(&bytes)),
    }];
    let store = pm_transcribe::store::Store::open(
        &dir.join("models"),
        vec![model.clone()],
        std::sync::Arc::new(pm_builtins::speech::changed),
    )
    .unwrap();
    pm_builtins::speech::install(store.clone());
    let mut panels = Builtins::new(actor.handle(), "synthetic", || {}).unwrap();
    finish(panels.mount("settings").unwrap());
    finish(panels.show("settings").unwrap());
    finish(
        panels
            .panel_act("settings", &json!({"select":"transcription"}))
            .unwrap(),
    );
    let texts = |panels: &Builtins| -> Vec<String> {
        panels
            .take_publications()
            .into_iter()
            .filter(|p| p.panel == "settings")
            .last()
            .map(|p| p.surface.nodes().values().map(|n| n.text.clone()).collect())
            .unwrap_or_default()
    };
    assert!(texts(&panels).iter().any(|t| t == "Download"));
    // Nothing changed in the store yet: nothing to publish.
    assert!(panels.publish_speech_changes().is_none());
    store.download(&model.id).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while store.status()["models"][0]["state"] != "ready" {
        assert!(Instant::now() < deadline, "the download finishes");
        thread::sleep(Duration::from_millis(5));
    }
    // The cause: the store's worker changed nothing Settings subscribes to,
    // so on its own the open window is never published again.
    thread::sleep(Duration::from_millis(200));
    assert!(texts(&panels).is_empty());
    // The host's wake: Settings publishes the store as it is now.
    finish(
        panels
            .publish_speech_changes()
            .expect("a change publishes")
            .unwrap(),
    );
    let shown = texts(&panels);
    assert!(shown.iter().any(|t| t == "In Use"), "{shown:?}");
    assert!(
        shown.iter().any(|t| t == "4 KB · English only"),
        "{shown:?}"
    );
    assert!(
        !shown.iter().any(|t| t == "Download" || t.contains(" of ")),
        "{shown:?}"
    );
    assert!(panels.publish_speech_changes().is_none(), "once per change");
    panels.close();
    actor.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}
