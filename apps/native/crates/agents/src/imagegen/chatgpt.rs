//! Images on the person's ChatGPT sign-in: one Codex App Server turn that
//! asks the model to call Codex's own image tool (`image_gen.imagegen`, GPT
//! Image on ChatGPT's backend). Only a paid ChatGPT plan signed in with
//! ChatGPT has the tool; an API key or the Free plan never gets it. The
//! tool takes no size, so the aspect is asked for in its prompt, and it
//! reads the images to follow from files. Each finished image arrives whole
//! in its `imageGeneration` item (`result`, base64). A failed one's reason
//! is the tool's answer to the model, a raw Responses item. Codex also
//! saves every image in its home (`generated_images`); that copy is
//! removed once read. On the shared OpenAI sign-in, a sign-out or a new
//! sign-in in Settings › Providers ends the turn, as it ends a chat's.
use super::{CHATGPT, Code, Failure, Generated, Image, Request, references::Reference};
use crate::launch::Environment;
use crate::protocol::{method_is, normalized_type};
use crate::runtime::Runtime;
use crate::transport::{self, Action, Machine, ProcessSpec};
use crate::{Event, RunResult, codex};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

const SIGN_IN: &str = "Sign in to ChatGPT in Settings to make images with ChatGPT.";
const SIGN_IN_CHANGED: &str =
    "The ChatGPT sign-in changed in Settings before the image was made. Try again.";
/// How long a stopped turn may take to end.
const STOP_GRACE: Duration = Duration::from_secs(5);

pub(super) fn generate(
    env: &Environment,
    request: &Request,
    images: &[Reference],
    cancel: &AtomicBool,
) -> Result<Generated, Failure> {
    let until = Instant::now() + super::DEADLINE;
    let sign_in = env.provider_keys().then(crate::codex_auth::generation);
    let executable = env
        .binary(Runtime::Codex)
        .ok_or_else(|| Failure::new(Code::SignedOut, SIGN_IN))?;
    let vars = env
        .codex_vars()
        .map_err(|reason| Failure::new(Code::Unavailable, reason))?;
    let saved_in = vars
        .get("CODEX_HOME")
        .map(|home| Path::new(home).join("generated_images"));
    let run = format!(
        "imagegen-{}",
        crate::inference::request_id().trim_start_matches("aero-")
    );
    let folder = Folder::create(env.profile.join("imagegen").join(&run))?;
    let paths = folder.write(images)?;
    let handle = transport::spawn(
        ProcessSpec {
            executable,
            args: vec!["app-server".into()],
            cwd: folder.0.clone(),
            env: vars,
        },
        Machine::Codex(codex::Client::default()),
        vec![],
    );
    let started = handle.send(Action::Run(Box::new(codex::Run {
        id: run.clone(),
        cwd: folder.0.to_string_lossy().into_owned(),
        prompt: prompt(request, &paths),
        model: None,
        reasoning_effort: None,
        schema: None,
        image_paths: paths,
        config: json!({
            "features":{"shell_tool":false,"unified_exec":false,"image_generation":true},
            "web_search":"disabled","mcp_servers":{}
        }),
        resume_thread: None,
        project: None,
        image_generation: true,
    })));
    if started.is_err() {
        return Err(Failure::new(
            Code::Unavailable,
            "ChatGPT couldn’t start. Try again.",
        ));
    }
    let mut turn = Turn::default();
    // Why the turn was stopped, and how long it may take to end.
    let mut stopped: Option<(Failure, Instant)> = None;
    let result = loop {
        match handle.try_event() {
            Ok(Event::Notification(message)) => turn.note(&message, saved_in.as_deref()),
            Ok(Event::Completed { result, .. }) => break result,
            Ok(Event::Stopped(reason)) => {
                break RunResult::failure(crate::runtime_exit_error(&reason), false);
            }
            Ok(_) => {}
            Err(TryRecvError::Disconnected) => {
                break RunResult::failure("ChatGPT stopped before the image was made.", false);
            }
            Err(TryRecvError::Empty) => {
                match &stopped {
                    Some((_, by)) if Instant::now() >= *by => break RunResult::failure("", true),
                    Some(_) => {}
                    None if cancel.load(Ordering::Acquire) => {
                        let _ = handle.send(Action::Cancel(run.clone()));
                        stopped = Some((
                            Failure::new(Code::Cancelled, "Making the image was cancelled."),
                            Instant::now() + STOP_GRACE,
                        ));
                    }
                    None if sign_in.is_some_and(|at| at != crate::codex_auth::generation()) => {
                        let _ = handle.send(Action::Cancel(run.clone()));
                        stopped = Some((
                            Failure::new(Code::SignedOut, SIGN_IN_CHANGED),
                            Instant::now() + STOP_GRACE,
                        ));
                    }
                    None if Instant::now() >= until => {
                        let _ = handle.send(Action::Cancel(run.clone()));
                        stopped = Some((
                            Failure::new(
                                Code::Timeout,
                                "ChatGPT took longer than five minutes to make the image. Try again.",
                            ),
                            Instant::now() + STOP_GRACE,
                        ));
                    }
                    None => {}
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };
    drop(handle);
    turn.forget_saved(saved_in.as_deref());
    match stopped {
        Some((failure, _)) => Err(failure),
        None => turn.outcome(result),
    }
}

/// The turn's one request: make the image with the tool, nothing else.
fn prompt(request: &Request, paths: &[String]) -> String {
    let mut prompt = format!(
        "Make one image with image_gen.imagegen: call it once for the description below, then reply in one short sentence. Ask nothing, and use no other tool.\n\nDescription: {}",
        request.prompt.trim()
    );
    if let Some(aspect) = &request.aspect {
        prompt.push_str(&format!(
            "\nAspect ratio: {aspect} (width:height). The tool takes no size, so say it in the tool's prompt."
        ));
    }
    if !paths.is_empty() {
        prompt.push_str(
            "\nBase the image on these images, in this order (the first matters most), passed as referenced_image_paths:",
        );
        for path in paths {
            prompt.push_str(&format!("\n{path}"));
        }
    }
    prompt
}

/// What the turn made, or why not.
#[derive(Default)]
struct Turn {
    images: Vec<Image>,
    revised_prompt: Option<String>,
    /// Codex's saved copies of the images.
    saved: Vec<PathBuf>,
    /// The image calls that failed: their ids and failures.
    failed: Vec<(String, Value)>,
    /// What the tool answered the model, by call id: a failed call's reason.
    answers: BTreeMap<String, String>,
}
impl Turn {
    fn note(&mut self, message: &Value, saved_in: Option<&Path>) {
        let method = message["method"].as_str().unwrap_or("");
        let item = &message["params"]["item"];
        if method_is(method, "item/completed")
            && normalized_type(&item["type"]) == "imagegeneration"
        {
            let saved = item["savedPath"]
                .as_str()
                .map(PathBuf::from)
                .filter(|path| codex_copy(path, saved_in));
            let bytes = item["result"]
                .as_str()
                .and_then(|data| STANDARD.decode(data.trim()).ok())
                .filter(|bytes| !bytes.is_empty())
                .or_else(|| saved.as_ref().and_then(|path| fs::read(path).ok()));
            self.saved.extend(saved);
            match bytes.map(super::image) {
                Some(Ok(image)) if item["status"] == "completed" => {
                    self.images.push(image);
                    if self.revised_prompt.is_none() {
                        self.revised_prompt = item["revisedPrompt"]
                            .as_str()
                            .map(str::trim)
                            .filter(|p| !p.is_empty())
                            .map(str::to_owned);
                    }
                }
                _ => self.failed.push((
                    item["id"].as_str().unwrap_or_default().to_owned(),
                    item["failure"].clone(),
                )),
            }
        } else if method_is(method, "rawResponseItem/completed")
            && item["type"] == "function_call_output"
            && let Some(call) = item["call_id"].as_str()
        {
            let output = &item["output"];
            let text = match output.as_str() {
                Some(text) => text.to_owned(),
                None => output
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|part| part["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            };
            self.answers.insert(call.to_owned(), text);
        }
    }

    fn outcome(self, result: RunResult) -> Result<Generated, Failure> {
        if !self.images.is_empty() {
            return Ok(Generated {
                images: self.images,
                model: CHATGPT.into(),
                revised_prompt: self.revised_prompt,
                id: None,
                credits: None,
            });
        }
        if let Some((call, failure)) = self.failed.first() {
            if failure["type"] == "usageLimitExceeded" {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let wait = failure["resetsAt"]
                    .as_u64()
                    .and_then(|at| at.checked_sub(now))
                    .filter(|s| *s > 0)
                    .map(Duration::from_secs);
                let reason = match wait {
                    Some(wait) => format!(
                        "You’ve reached ChatGPT’s limit for images. Try again in about {}.",
                        span(wait)
                    ),
                    None => "You’ve reached ChatGPT’s limit for images. Try again later.".into(),
                };
                return Err(Failure {
                    retry_after: wait,
                    ..Failure::new(Code::RateLimited, reason)
                });
            }
            let said = self
                .answers
                .get(call)
                .map(|text| {
                    let text = text.trim();
                    text.strip_prefix("image generation failed:")
                        .unwrap_or(text)
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .filter(|text| !text.is_empty());
            return Err(match said {
                Some(said) if declined(&said) => Failure::new(
                    Code::ContentPolicy,
                    "ChatGPT declined to make this image. Change the prompt or the images and try again.",
                ),
                Some(said) => Failure::new(
                    Code::ProviderError,
                    format!("ChatGPT couldn’t make the image: {}", clip(&said, 300)),
                ),
                None => Failure::new(
                    Code::ProviderError,
                    "ChatGPT couldn’t make the image. Try again.",
                ),
            });
        }
        Err(match result {
            RunResult::Failure { error, .. } if !error.trim().is_empty() => {
                Failure::new(Code::ProviderError, error)
            }
            RunResult::Failure { .. } => Failure::new(
                Code::ProviderError,
                "ChatGPT couldn’t make the image. Try again.",
            ),
            RunResult::Success { .. } => Failure::new(
                Code::Unavailable,
                "ChatGPT didn’t make an image. Making images with ChatGPT needs a paid ChatGPT plan, signed in with ChatGPT rather than an API key.",
            ),
        })
    }

    /// Removes Codex's copies of the images, now read, and each thread's
    /// folder once it is empty.
    fn forget_saved(&self, saved_in: Option<&Path>) {
        for path in &self.saved {
            if codex_copy(path, saved_in)
                && fs::remove_file(path).is_ok()
                && let Some(folder) = path.parent()
            {
                let _ = fs::remove_dir(folder);
            }
        }
    }
}

/// `path` is Codex's own copy of an image: a file in a thread's folder of
/// `generated_images`.
fn codex_copy(path: &Path, saved_in: Option<&Path>) -> bool {
    let (Some(saved_in), Some(folder)) = (saved_in, path.parent().and_then(Path::parent)) else {
        return false;
    };
    matches!(
        (fs::canonicalize(saved_in), fs::canonicalize(folder)),
        (Ok(a), Ok(b)) if a == b
    ) && fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

/// `text`, cut to `limit` characters.
fn clip(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let cut: String = text.chars().take(limit - 1).collect();
    format!("{}…", cut.trim_end())
}

/// A refusal by the image model's safety system.
fn declined(said: &str) -> bool {
    let said = said.to_lowercase();
    ["safety", "moderation", "content policy", "policy violation"]
        .iter()
        .any(|word| said.contains(word))
}

/// `3 minutes`, `2 hours`.
fn span(wait: Duration) -> String {
    let minutes = wait.as_secs().div_ceil(60).max(1);
    match minutes {
        1 => "a minute".into(),
        ..=90 => format!("{minutes} minutes"),
        _ => format!("{} hours", minutes.div_ceil(60)),
    }
}

/// The turn's private folder: its working directory, with the images to
/// follow. Removed when the turn is done.
struct Folder(PathBuf);
impl Folder {
    fn create(path: PathBuf) -> Result<Self, Failure> {
        use std::os::unix::fs::DirBuilderExt as _;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)
            .map_err(|e| {
                Failure::new(
                    Code::Unavailable,
                    format!("Powermove couldn’t prepare the image: {e}"),
                )
            })?;
        Ok(Self(path))
    }
    /// Writes the images to follow, in order, and names their paths.
    fn write(&self, images: &[Reference]) -> Result<Vec<String>, Failure> {
        images
            .iter()
            .enumerate()
            .map(|(index, image)| {
                let extension = image.mime.trim_start_matches("image/");
                let path = self.0.join(format!("{}.{extension}", index + 1));
                fs::write(&path, &image.bytes).map_err(|e| {
                    Failure::new(
                        Code::Unavailable,
                        format!("Powermove couldn’t prepare the image: {e}"),
                    )
                })?;
                Ok(path.to_string_lossy().into_owned())
            })
            .collect()
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_turn_asks_for_one_image_in_the_shape_and_from_the_images_given() {
        let request = Request {
            prompt: " A red kite over the dunes ".into(),
            aspect: Some("16:9".into()),
            ..Request::default()
        };
        let asked = prompt(&request, &["/p/1.png".into(), "/p/2.jpeg".into()]);
        assert!(asked.contains("call it once"), "{asked}");
        assert!(
            asked.contains("Description: A red kite over the dunes\n"),
            "{asked}"
        );
        assert!(asked.contains("Aspect ratio: 16:9"), "{asked}");
        assert!(
            asked.ends_with("referenced_image_paths:\n/p/1.png\n/p/2.jpeg"),
            "{asked}"
        );
        let plain = prompt(
            &Request {
                prompt: "A kite".into(),
                ..Request::default()
            },
            &[],
        );
        assert!(!plain.contains("Aspect") && !plain.contains("referenced_image_paths"));
    }

    #[test]
    fn a_limit_says_when_it_resets() {
        assert_eq!(span(Duration::from_secs(30)), "a minute");
        assert_eq!(span(Duration::from_secs(600)), "10 minutes");
        assert_eq!(span(Duration::from_secs(4 * 3600)), "4 hours");
        assert!(declined(
            "Your request was rejected as a result of our safety system."
        ));
        assert!(!declined(
            "The server had an error while processing your request."
        ));
    }
}
