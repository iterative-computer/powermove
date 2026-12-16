//! Image generation through ChatGPT, against a fake Codex App Server on
//! real pipes (tests/fakes/fake_codex_imagegen.py).
mod support;
use pm_agents::imagegen::{self, Code, Model, Request};
use pm_agents::launch::Environment;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use support::Temp;

fn chatgpt(profile: &Temp, scenario: &str) -> Environment {
    let fake = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fakes/fake_codex_imagegen.py");
    Environment {
        profile: profile.0.clone(),
        vars: BTreeMap::from([
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("CODEX_BINARY".into(), fake.display().to_string()),
            ("PM_FAKE_IMAGEGEN".into(), scenario.into()),
            (
                "PM_FAKE_IMAGEGEN_LOG".into(),
                profile.0.join("codex.log").display().to_string(),
            ),
        ]),
        ..Environment::default()
    }
}
/// What the fake read, in order.
fn read(profile: &Temp) -> Vec<Value> {
    fs::read_to_string(profile.0.join("codex.log"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        width,
        height,
        image::Rgb([20, 30, 40]),
    ))
    .write_with_encoder(image::codecs::png::PngEncoder::new(&mut bytes))
    .unwrap();
    bytes
}
fn kite() -> Request {
    Request {
        model: Some(Model::Chatgpt),
        prompt: "Redraw this sketch as a finished frame: a red kite over the dunes".into(),
        ..Request::default()
    }
}

#[test]
fn chatgpt_makes_the_image_with_codexs_own_tool() {
    let profile = Temp::new();
    let sketch = png(320, 180);
    let request = Request {
        images: vec![sketch.clone()],
        aspect: Some("16:9".into()),
        ..kite()
    };
    let made = imagegen::generate(
        &chatgpt(&profile, "made"),
        &request,
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(made.model, "chatgpt");
    assert_eq!((made.id, made.credits), (None, None));
    let image = &made.images[0];
    assert_eq!(
        (image.mime, image.width, image.height),
        ("image/png", 64, 36)
    );
    assert_eq!(
        made.revised_prompt.as_deref(),
        Some("A red kite over the dunes, 16:9")
    );
    let read = read(&profile);
    let start = read.iter().find(|m| m["method"] == "thread/start").unwrap();
    assert_eq!(start["params"]["experimentalRawEvents"], true);
    assert_eq!(start["params"]["sandbox"], "read-only");
    assert_eq!(start["params"]["approvalPolicy"], "never");
    let features = &start["params"]["config"]["features"];
    assert_eq!(
        (&features["image_generation"], &features["shell_tool"]),
        (&Value::Bool(true), &Value::Bool(false))
    );
    let turn = read.iter().find(|m| m["method"] == "turn/start").unwrap();
    let text = turn["params"]["input"][0]["text"].as_str().unwrap();
    assert!(text.contains("image_gen.imagegen"), "{text}");
    assert!(text.contains("Aspect ratio: 16:9"), "{text}");
    // The sketch went to the tool as a file, whole, named in the prompt.
    let named = read.iter().find(|m| m["localImage"].is_string()).unwrap();
    let path = named["localImage"].as_str().unwrap();
    assert_eq!(named["bytes"], sketch.len());
    assert!(text.contains(path), "{text}");
    // The turn's folder is gone, and so is Codex's own copy of the image.
    assert!(!PathBuf::from(path).exists());
    assert_eq!(fs::read_dir(profile.0.join("imagegen")).unwrap().count(), 0);
    assert!(
        !profile
            .0
            .join("codex-runtime/generated_images/thr_fake")
            .exists()
    );
}

#[test]
fn chatgpt_says_when_its_image_limit_resets() {
    let profile = Temp::new();
    let failure = imagegen::generate(
        &chatgpt(&profile, "limit"),
        &kite(),
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert_eq!(failure.code, Code::RateLimited);
    let wait = failure.retry_after.unwrap();
    assert!(
        wait > Duration::from_secs(590) && wait <= Duration::from_secs(600),
        "{wait:?}"
    );
    assert_eq!(
        failure.reason,
        "You’ve reached ChatGPT’s limit for images. Try again in about 10 minutes."
    );
}

#[test]
fn chatgpt_declining_an_image_says_to_change_it() {
    let profile = Temp::new();
    let failure = imagegen::generate(
        &chatgpt(&profile, "declined"),
        &kite(),
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert_eq!(failure.code, Code::ContentPolicy);
}

#[test]
fn chatgpt_without_the_image_tool_says_what_it_needs() {
    let profile = Temp::new();
    let failure = imagegen::generate(&chatgpt(&profile, "none"), &kite(), &AtomicBool::new(false))
        .unwrap_err();
    assert_eq!(failure.code, Code::Unavailable);
    assert!(
        failure.reason.contains("paid ChatGPT plan"),
        "{}",
        failure.reason
    );
}

#[test]
fn cancelling_a_chatgpt_image_interrupts_its_turn() {
    let profile = Temp::new();
    let cancel = Arc::new(AtomicBool::new(false));
    let later = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        later.store(true, Ordering::Release);
    });
    let started = Instant::now();
    let failure = imagegen::generate(&chatgpt(&profile, "slow"), &kite(), &cancel).unwrap_err();
    assert_eq!(failure.code, Code::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(
        read(&profile)
            .iter()
            .any(|m| m["method"] == "turn/interrupt")
    );
}

#[test]
fn signing_out_of_chatgpt_ends_its_image_turn() {
    let profile = Temp::new();
    let env = Environment {
        secrets: Some(Arc::new(pm_agents::edge::MemorySecrets::default())),
        ..chatgpt(&profile, "slow")
    };
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(500));
        pm_agents::codex_auth::identity_changed();
    });
    let started = Instant::now();
    let failure = imagegen::generate(&env, &kite(), &AtomicBool::new(false)).unwrap_err();
    assert_eq!(failure.code, Code::SignedOut);
    assert!(failure.reason.contains("sign-in changed"), "{}", failure.reason);
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(
        read(&profile)
            .iter()
            .any(|m| m["method"] == "turn/interrupt")
    );
}

#[test]
fn without_codex_chatgpt_asks_to_sign_in() {
    let profile = Temp::new();
    let env = Environment {
        profile: profile.0.clone(),
        ..Environment::default()
    };
    let failure = imagegen::generate(&env, &kite(), &AtomicBool::new(false)).unwrap_err();
    assert_eq!(failure.code, Code::SignedOut);
}
