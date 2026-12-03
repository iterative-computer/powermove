//! Downloads speech models into a models folder through the app's own store
//! (checksummed and resumable, as Settings › Transcription does; a speech
//! model brings the word-timing aligner after it), then makes the first one
//! active. Used to set up eval hosts; not part of the app.
//!
//!   cargo run -p pm-transcribe --example fetch_models -- <profile>/models/transcription parakeet-ultra
use pm_transcribe::store::{Store, catalog_with_aligner};
use std::{path::PathBuf, sync::Arc, time::Duration};

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(
        args.next()
            .expect("usage: fetch_models <folder> <model id>..."),
    );
    let ids: Vec<String> = args.collect();
    assert!(!ids.is_empty(), "name at least one model id");
    let store =
        Store::open(&root, catalog_with_aligner(), Arc::new(|| {})).expect("open the store");
    store.download_in_turn(ids.clone());
    loop {
        std::thread::sleep(Duration::from_secs(5));
        let status = store.status();
        let models = status["models"].as_array().cloned().unwrap_or_default();
        let wanted: Vec<_> = models
            .iter()
            .filter(|m| ids.iter().any(|id| m["id"] == id.as_str()) || m["role"] == "aligner")
            .collect();
        for m in &wanted {
            eprintln!(
                "{} {} {:.0}%",
                m["id"],
                m["state"],
                m["progress"].as_f64().unwrap_or(1.) * 100.
            );
        }
        if let Some(m) = wanted.iter().find(|m| m["state"] == "error") {
            eprintln!("download failed: {}", m["error"]);
            std::process::exit(1);
        }
        if wanted.iter().all(|m| m["state"] == "ready") {
            break;
        }
    }
    store.set_active(&ids[0]).expect("make it active");
    println!(
        "{}",
        serde_json::to_string_pretty(&store.status()["activeModelId"]).unwrap()
    );
}
