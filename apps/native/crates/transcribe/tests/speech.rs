//! Real speech through the real runtime and a real model. Ignored by default:
//! it needs the runtime folder (`PM_TRANSCRIBE_RUNTIME`: libtranscribe,
//! ggml, contract.json) and a downloaded model (`PM_TRANSCRIBE_MODEL`, a
//! catalog GGUF). Run it with `--ignored`; without those it fails.
use pm_transcribe::runtime::Runtime;
use std::{path::PathBuf, sync::atomic::AtomicBool};

mod common;

#[test]
#[ignore = "needs PM_TRANSCRIBE_RUNTIME and PM_TRANSCRIBE_MODEL (a runtime folder and a downloaded model)"]
fn spoken_words_come_back_with_their_times() {
    let runtime = PathBuf::from(
        std::env::var_os("PM_TRANSCRIBE_RUNTIME").expect("set PM_TRANSCRIBE_RUNTIME"),
    );
    let model =
        PathBuf::from(std::env::var_os("PM_TRANSCRIBE_MODEL").expect("set PM_TRANSCRIBE_MODEL"));
    let runtime = Runtime::load(&runtime).unwrap();
    let mut model = runtime.model(&model, 4).unwrap();
    let audio = common::say("The quick brown fox jumps over the lazy dog.");
    let result = model.run(&audio, None, &AtomicBool::new(false)).unwrap();
    eprintln!("heard: {:?} ({} words)", result.text, result.words.len());
    let text = result.text.to_lowercase();
    assert!(text.contains("quick brown fox"), "{result:?}");
    assert!(result.words.len() >= 8, "{result:?}");
    let duration_ms = (audio.len() * 1000 / 16_000) as i64;
    for pair in result.words.windows(2) {
        assert!(pair[0].t0_ms <= pair[1].t0_ms, "{result:?}");
    }
    assert!(
        result.words.iter().all(|w| w.t1_ms <= duration_ms + 200),
        "{result:?}"
    );
    // A raised flag stops the run.
    let cancelled = model.run(&audio, None, &AtomicBool::new(true));
    assert!(
        matches!(cancelled, Err(pm_transcribe::runtime::Error::Cancelled)),
        "{cancelled:?}"
    );
}
