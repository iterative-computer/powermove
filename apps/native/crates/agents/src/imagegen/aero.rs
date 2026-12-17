//! Images on the Powermove account: `POST /v2/aero/images`, paid with the
//! account's credits (the Worker runs the providers with its own keys).
//! Every attempt at one image carries the same request id, so a request
//! sent again after a dropped connection, a 500 or one of Cloudflare's
//! 520–524 is answered with that image: it is never made or charged twice.
//! The Worker keeps each outcome for 15 minutes after it finishes. While
//! the image is still being made, the Worker holds the request about 50
//! seconds, then answers `409 duplicate_request` with the seconds to wait
//! in its body (`error.retryAfter`: the app's network client sees no
//! headers), and the request is sent again then. Any other answer is final.
use super::{Code, Credits, Failure, Generated, ImageModel, Request, references::Reference};
use crate::edge::{Chunk, Net, NetRequest, fetch};
use crate::inference::{self, PATH, Route};
use crate::launch::Environment;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The largest answer read: the largest image a model makes, in base64.
const ANSWER_BYTES: usize = 64 << 20;
/// The largest request sent (the Worker takes up to 32 MiB).
const REQUEST_BYTES: usize = 24 << 20;
/// Attempts in a row without an answer, or answered 500 or 520–524, before
/// giving up.
const ATTEMPTS: u32 = 5;
/// How long a catalogue read may stay silent.
const READ_IDLE: Duration = Duration::from_secs(15);
const SIGN_IN: &str = "Sign in to Powermove to make images with Aero.";
const UNREACHABLE: &str = "Aero couldn’t reach Powermove. Check the connection and try again.";
const STILL_MAKING: &str =
    "Powermove is still making this image. Try again in a minute to collect it.";

/// How long to wait between attempts.
#[derive(Clone, Copy)]
struct Pace {
    /// Before asking again for an image still being made, when the Worker
    /// names no time.
    still_making: Duration,
    /// Before sending again after no answer, a 500 or a 52x; doubled each
    /// time.
    retry: Duration,
}
const PACE: Pace = Pace {
    still_making: Duration::from_secs(2),
    retry: Duration::from_secs(1),
};

pub(super) fn generate(
    env: &Environment,
    request: &Request,
    model: &str,
    images: &[Reference],
    cancel: &AtomicBool,
) -> Result<Generated, Failure> {
    make(env, request, model, images, cancel, super::DEADLINE, PACE)
}

fn make(
    env: &Environment,
    request: &Request,
    model: &str,
    images: &[Reference],
    cancel: &AtomicBool,
    deadline: Duration,
    pace: Pace,
) -> Result<Generated, Failure> {
    let until = Instant::now() + deadline;
    let id = match &request.id {
        Some(id) if inference::request_header_value(id) => id.clone(),
        Some(_) => {
            return Err(Failure::new(
                Code::InvalidRequest,
                "This image’s request id isn’t valid. Make the image again.",
            ));
        }
        None => image_request_id(),
    };
    let account = env
        .powermove
        .clone()
        .ok_or_else(|| Failure::new(Code::SignedOut, SIGN_IN))?;
    let session = account
        .session()
        .ok_or_else(|| Failure::new(Code::SignedOut, SIGN_IN))?;
    let Route {
        origin,
        net,
        bearer,
    } = inference::route(env, &session, deadline)
        .map_err(|reason| Failure::new(Code::Unreachable, reason))?;
    let body = body(request, model, images);
    if body.len() > REQUEST_BYTES {
        return Err(Failure::new(
            Code::InvalidRequest,
            "These images are too large to send together. Use fewer or smaller images.",
        ));
    }
    let headers = [
        ("authorization".to_owned(), format!("Bearer {bearer}")),
        inference::client(env),
        ("x-powermove-request-id".to_owned(), id.clone()),
        ("content-type".to_owned(), "application/json".to_owned()),
    ];
    let url = format!("{origin}{PATH}/images");
    let send = NetRequest {
        method: "POST",
        url: &url,
        headers: &headers,
        body: &body,
    };
    let keep = |failure: Failure| Failure {
        id: Some(id.clone()),
        ..failure
    };
    // The last wait the Worker asked for while still making the image.
    let mut making = None;
    let mut misses = 0;
    loop {
        let wait = match post(net.as_ref(), &send, cancel, until) {
            Posted::Cancelled => return Err(keep(cancelled())),
            Posted::Late => return Err(keep(late(making))),
            Posted::Unreadable => {
                return Err(keep(Failure::new(
                    Code::ProviderError,
                    "Powermove sent an image too large to read.",
                )));
            }
            Posted::Answer(200, answer) => {
                return generated(&answer, model, &id).map_err(|_| {
                    keep(Failure::new(
                        Code::ProviderError,
                        "Powermove sent an image Aero couldn’t read. Try again.",
                    ))
                });
            }
            Posted::Answer(409, answer) if error_code(&answer) == "duplicate_request" => {
                misses = 0;
                let wait = retry_after(&answer).unwrap_or(pace.still_making);
                making = Some(wait);
                wait
            }
            Posted::Answer(status @ (500 | 520..=524), answer) => {
                misses += 1;
                if misses >= ATTEMPTS {
                    return Err(keep(refused(status, &answer)));
                }
                pace.retry * 2u32.pow(misses - 1)
            }
            Posted::Lost => {
                misses += 1;
                if misses >= ATTEMPTS {
                    return Err(keep(Failure::new(Code::Unreachable, UNREACHABLE)));
                }
                pace.retry * 2u32.pow(misses - 1)
            }
            Posted::Answer(status, answer) => {
                // The Worker refused this session: the app forgets it (never
                // for the development credential).
                if status == 401 && bearer == session.token {
                    account.ended_for(&session);
                }
                return Err(keep(refused(status, &answer)));
            }
        };
        if Instant::now() + wait >= until {
            return Err(keep(late(making)));
        }
        if !pause(wait, cancel, until) {
            return Err(keep(if cancel.load(Ordering::Acquire) {
                cancelled()
            } else {
                late(making)
            }));
        }
    }
}

/// The request's body: the same for every attempt.
fn body(request: &Request, model: &str, images: &[Reference]) -> Vec<u8> {
    let mut body = json!({"model": model, "prompt": request.prompt});
    if !images.is_empty() {
        body["images"] = images
            .iter()
            .map(|image| json!({"data": STANDARD.encode(&image.bytes), "mime": image.mime}))
            .collect();
    }
    if let Some(aspect) = &request.aspect {
        body["aspect"] = json!(aspect);
    }
    if let Some(quality) = request.quality {
        body["quality"] = json!(quality.name());
    }
    body.to_string().into_bytes()
}

/// A fresh id for one image (`aero-image-` and 32 random hex digits).
fn image_request_id() -> String {
    let id = inference::request_id();
    format!("aero-image-{}", id.trim_start_matches("aero-"))
}

enum Posted {
    Answer(u16, Vec<u8>),
    /// No answer: the connection failed or dropped.
    Lost,
    /// An answer larger than any image.
    Unreadable,
    Cancelled,
    /// The deadline passed first.
    Late,
}

/// Sends `request` once and reads the whole answer, stopping as soon as
/// `cancel` is set or `until` passes.
fn post(net: &dyn Net, request: &NetRequest<'_>, cancel: &AtomicBool, until: Instant) -> Posted {
    let (stop, done) = (AtomicBool::new(false), AtomicBool::new(false));
    let (mut status, mut answer, mut oversized) = (0, Vec::new(), false);
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Acquire) {
                if cancel.load(Ordering::Acquire) || Instant::now() >= until {
                    stop.store(true, Ordering::Release);
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let result = net.stream(request, &stop, &mut |chunk| {
            match chunk {
                Chunk::Status(code) => status = code,
                Chunk::Data(bytes) if answer.len() + bytes.len() <= ANSWER_BYTES => {
                    answer.extend_from_slice(bytes)
                }
                Chunk::Data(_) => {
                    oversized = true;
                    return Err("The answer is too large.".into());
                }
            }
            Ok(())
        });
        done.store(true, Ordering::Release);
        result
    });
    if cancel.load(Ordering::Acquire) {
        Posted::Cancelled
    } else if stop.load(Ordering::Acquire) {
        Posted::Late
    } else if oversized {
        Posted::Unreadable
    } else if result.is_ok() && status != 0 {
        Posted::Answer(status, answer)
    } else {
        Posted::Lost
    }
}

/// Waits `wait`, unless `cancel` is set or `until` passes first (false).
fn pause(wait: Duration, cancel: &AtomicBool, until: Instant) -> bool {
    let end = Instant::now() + wait;
    loop {
        let now = Instant::now();
        if cancel.load(Ordering::Acquire) || now >= until {
            return false;
        }
        if now >= end {
            return true;
        }
        std::thread::sleep((end - now).min(Duration::from_millis(20)));
    }
}

fn cancelled() -> Failure {
    Failure::new(Code::Cancelled, "Making the image was cancelled.")
}

/// The deadline passed: while the Worker was still making the image, the
/// same request collects it later; else it took too long to answer.
fn late(making: Option<Duration>) -> Failure {
    match making {
        Some(wait) => Failure {
            retry_after: Some(wait),
            ..Failure::new(Code::DuplicateRequest, STILL_MAKING)
        },
        None => Failure::new(
            Code::Timeout,
            "The image is taking longer than five minutes. Try again in a minute to collect it.",
        ),
    }
}

/// The image the Worker made: `{"images": [{"data", "mime", "width",
/// "height"}], "model"?, "revisedPrompt"?, "credits"?: {"charged",
/// "remaining"}}`. The type and size are read from the image itself.
fn generated(answer: &[u8], model: &str, id: &str) -> Result<Generated, String> {
    let value: Value = serde_json::from_slice(answer).map_err(|_| "not JSON")?;
    let images = value["images"]
        .as_array()
        .filter(|list| !list.is_empty())
        .ok_or("no images")?
        .iter()
        .map(|entry| {
            let data = entry["data"].as_str().ok_or("an image without data")?;
            let bytes = STANDARD
                .decode(data.trim())
                .map_err(|_| "an image that isn't base64")?;
            super::image(bytes)
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(Generated {
        images,
        model: value["model"]
            .as_str()
            .filter(|m| crate::launch::is_valid_model_id(m))
            .unwrap_or(model)
            .to_owned(),
        revised_prompt: value["revisedPrompt"]
            .as_str()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_owned),
        id: Some(id.to_owned()),
        credits: count(&value["credits"]["charged"])
            .zip(count(&value["credits"]["remaining"]))
            .map(|(charged, remaining)| Credits { charged, remaining }),
    })
}

/// A count of credits: whole, or rounded up.
fn count(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|n| n.is_finite() && *n >= 0.)
            .map(|n| n.ceil() as u64)
    })
}

fn error_code(answer: &[u8]) -> String {
    serde_json::from_slice::<Value>(answer)
        .ok()
        .and_then(|v| v["error"]["code"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// `error.retryAfter`: whole seconds, an hour at most.
fn retry_after(answer: &[u8]) -> Option<Duration> {
    let value: Value = serde_json::from_slice(answer).ok()?;
    let seconds = value["error"]["retryAfter"]
        .as_f64()
        .filter(|s| s.is_finite() && *s >= 0.)?;
    Some(Duration::from_secs(seconds.ceil().clamp(1., 3600.) as u64))
}

/// A final answer as a failure: the Worker's code (from the status when it
/// sent none) and its reason when that is a sentence, else words for the
/// code.
fn refused(status: u16, answer: &[u8]) -> Failure {
    let value: Value = serde_json::from_slice(answer).unwrap_or_default();
    let error = &value["error"];
    let code = match (status, error["code"].as_str().filter(|c| !c.is_empty())) {
        // A Worker from before images.
        (404, _) => Code::Unavailable,
        (_, Some(code)) => Code::of(code),
        (400 | 413, None) => Code::InvalidRequest,
        (401, None) => Code::Unauthorized,
        (409, None) => Code::DuplicateRequest,
        (422, None) => Code::ContentPolicy,
        (429, None) => Code::RateLimited,
        (502, None) => Code::ProviderError,
        (503, None) => Code::Unavailable,
        (504, None) => Code::Timeout,
        _ => Code::Other(String::new()),
    };
    Failure {
        reason: sentence(&error["reason"]).unwrap_or_else(|| words(&code, status)),
        status: Some(status),
        retry_after: retry_after(answer),
        ..Failure::new(code, "")
    }
}

/// The Worker's reason when it is a sentence for a person: an older
/// Worker's reason is an identifier (`image_too_large`), never shown.
fn sentence(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (text.contains(' ') && text.chars().count() <= 400 && !text.chars().any(char::is_control))
        .then(|| text.to_owned())
}

fn words(code: &Code, status: u16) -> String {
    match code {
        Code::Unauthorized => {
            "Your Powermove session ended. Sign in to Powermove again to make images.".into()
        }
        Code::NoPlan => "Subscribe to Aerolite in Settings › Account to make images with Aero.".into(),
        Code::InsufficientCredits => "You don’t have enough credits left for this image. Add extra usage in Settings › Account, or wait for your plan to reset.".into(),
        Code::AccountReview => "Your account is under review. Contact Powermove support.".into(),
        Code::InvalidRequest if status == 413 => {
            "These images are too large to send together. Use fewer or smaller images.".into()
        }
        Code::InvalidRequest => "Powermove couldn’t make an image from this request.".into(),
        Code::DuplicateRequest => STILL_MAKING.into(),
        Code::ContentPolicy => {
            "The model declined this request. Change the prompt or the images and try again.".into()
        }
        Code::RateLimited => "Too many images at once. Wait a moment and try again.".into(),
        Code::ProviderError => "The image model failed. Try again, or choose another model.".into(),
        Code::Unavailable if status == 404 => "Aero can’t make images on Powermove yet.".into(),
        Code::Unavailable => "Image generation isn’t available right now. Try again later.".into(),
        Code::Timeout => "The image model took too long. Try again.".into(),
        Code::Other(code) if code == "session_unavailable" => {
            "Powermove couldn’t verify your session. Try again in a moment.".into()
        }
        _ => format!("Powermove couldn’t make the image (HTTP {status}). Try again."),
    }
}

/// The catalogue's image models (`GET /v2/aero/models` → `images`), for
/// the storyboard's picker. Blocks: call it on a worker.
pub fn image_models(env: &Environment) -> Result<Vec<ImageModel>, Failure> {
    let account = env
        .powermove
        .clone()
        .ok_or_else(|| Failure::new(Code::SignedOut, SIGN_IN))?;
    let session = account
        .session()
        .ok_or_else(|| Failure::new(Code::SignedOut, SIGN_IN))?;
    let Route {
        origin,
        net,
        bearer,
    } = inference::route(env, &session, READ_IDLE)
        .map_err(|reason| Failure::new(Code::Unreachable, reason))?;
    let headers = [
        ("authorization".to_owned(), format!("Bearer {bearer}")),
        inference::client(env),
    ];
    let url = format!("{origin}{PATH}/models");
    let read = fetch(
        net.as_ref(),
        &NetRequest {
            method: "GET",
            url: &url,
            headers: &headers,
            body: b"",
        },
    );
    match read {
        Ok((200, answer)) => parse_image_models(&answer).map_err(|_| {
            Failure::new(
                Code::Unavailable,
                "Aero can’t make images on Powermove yet.",
            )
        }),
        Ok((status, answer)) => {
            if status == 401 && bearer == session.token {
                account.ended_for(&session);
            }
            Err(refused(status, &answer))
        }
        Err(_) => Err(Failure::new(Code::Unreachable, UNREACHABLE)),
    }
}

/// The catalogue's `images`: `[{"id", "name"?, "default"?, "provider"?,
/// "available"?, "reason"?, "credits"?: {"perImage"}}]`. Ids are sent back
/// as they are, and an entry without a usable id is skipped. A model the
/// Worker can't run now stays listed (`available: false`) with its reason.
/// When no entry is the default, the first available one is.
pub fn parse_image_models(body: &[u8]) -> Result<Vec<ImageModel>, String> {
    let value: Value = serde_json::from_slice(body).map_err(|_| "models is not JSON")?;
    let mut models: Vec<ImageModel> = Vec::new();
    for entry in value["images"].as_array().ok_or("models lists no images")? {
        let Some(id) = entry["id"]
            .as_str()
            .filter(|id| crate::launch::is_valid_model_id(id))
        else {
            continue;
        };
        if models.iter().any(|m| m.id == id) {
            continue;
        }
        let name = entry["name"]
            .as_str()
            .map(str::trim)
            .filter(|n| {
                !n.is_empty() && n.chars().count() <= 64 && !n.chars().any(char::is_control)
            })
            .unwrap_or(id);
        let available = entry["available"] != false;
        models.push(ImageModel {
            id: id.into(),
            name: name.into(),
            default: entry["default"] == true && !models.iter().any(|m| m.default),
            provider: entry["provider"]
                .as_str()
                .filter(|p| {
                    !p.is_empty()
                        && p.len() <= 32
                        && p.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
                })
                .map(str::to_owned),
            available,
            reason: (!available).then(|| {
                sentence(&entry["reason"])
                    .unwrap_or_else(|| "This model isn’t available right now.".into())
            }),
            credits_per_image: count(&entry["credits"]["perImage"]),
        });
    }
    if models.is_empty() {
        return Err("models lists no images".into());
    }
    if !models.iter().any(|m| m.default) {
        let first = models.iter().position(|m| m.available).unwrap_or(0);
        models[first].default = true;
    }
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::super::references::{self, tests::png};
    use super::*;
    use crate::inference::{PowermoveAccount, Session};
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    #[derive(Debug, Default)]
    struct Signed {
        ended: Mutex<u32>,
    }
    impl PowermoveAccount for Signed {
        fn session(&self) -> Option<Session> {
            Some(Session {
                origin: "https://cloud.trypowermove.com".into(),
                token: "session-token".into(),
            })
        }
        fn ended(&self) {
            *self.ended.lock().unwrap() += 1;
        }
    }

    enum Answer {
        Reply(u16, String),
        Drop,
        Hang,
    }
    struct Sent {
        method: String,
        url: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }
    impl Sent {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
        }
        fn json(&self) -> Value {
            serde_json::from_slice(&self.body).unwrap()
        }
    }
    /// The Worker, answering each request with the next of its answers.
    #[derive(Default)]
    struct Worker {
        answers: Mutex<VecDeque<Answer>>,
        sent: Mutex<Vec<Sent>>,
    }
    impl std::fmt::Debug for Worker {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("Worker")
        }
    }
    impl Net for Worker {
        fn stream(
            &self,
            request: &NetRequest<'_>,
            stop: &AtomicBool,
            on: &mut dyn FnMut(Chunk<'_>) -> Result<(), String>,
        ) -> Result<(), String> {
            self.sent.lock().unwrap().push(Sent {
                method: request.method.into(),
                url: request.url.into(),
                headers: request.headers.to_vec(),
                body: request.body.to_vec(),
            });
            let next = self.answers.lock().unwrap().pop_front();
            match next.expect("the Worker has an answer for every request") {
                Answer::Reply(status, body) => {
                    on(Chunk::Status(status))?;
                    on(Chunk::Data(body.as_bytes()))
                }
                Answer::Drop => Err("Connection reset.".into()),
                Answer::Hang => {
                    while !stop.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err("Stopped.".into())
                }
            }
        }
    }

    fn answering(answers: Vec<Answer>) -> (Arc<Worker>, Arc<Signed>, Environment) {
        let worker = Arc::new(Worker {
            answers: Mutex::new(answers.into()),
            ..Worker::default()
        });
        let account = Arc::new(Signed::default());
        let env = Environment {
            app_version: "2.1.0".into(),
            powermove: Some(account.clone()),
            net: Some(worker.clone()),
            ..Environment::default()
        };
        (worker, account, env)
    }
    const QUICK: Pace = Pace {
        still_making: Duration::from_millis(10),
        retry: Duration::from_millis(10),
    };
    fn made(width: u32, height: u32) -> Answer {
        Answer::Reply(
            200,
            json!({"model":"gpt-image-2.6-sunburst","images":[{"data":STANDARD.encode(png(width, height)),"mime":"image/png","width":width,"height":height}],
                "revisedPrompt":"A red kite over the dunes at dusk","credits":{"charged":12,"remaining":788}}).to_string(),
        )
    }
    fn refusal(status: u16, error: Value) -> Answer {
        Answer::Reply(status, json!({ "error": error }).to_string())
    }
    fn kite() -> Request {
        Request {
            prompt: "A red kite over the dunes".into(),
            ..Request::default()
        }
    }
    fn run(
        env: &Environment,
        request: &Request,
        images: &[Reference],
    ) -> Result<Generated, Failure> {
        make(
            env,
            request,
            "gpt-image-2.6-sunburst",
            images,
            &AtomicBool::new(false),
            Duration::from_secs(10),
            QUICK,
        )
    }

    #[test]
    fn an_image_comes_back_with_the_id_it_was_asked_for_under() {
        let (worker, _, env) = answering(vec![made(1536, 864)]);
        let sketch = png(160, 90);
        let images = references::prepare(std::slice::from_ref(&sketch)).unwrap();
        let request = Request {
            aspect: Some("16:9".into()),
            quality: Some(super::super::Quality::High),
            ..kite()
        };
        let image = run(&env, &request, &images).unwrap();
        assert_eq!(image.model, "gpt-image-2.6-sunburst");
        assert_eq!(
            image.revised_prompt.as_deref(),
            Some("A red kite over the dunes at dusk")
        );
        assert_eq!(
            image.credits,
            Some(Credits {
                charged: 12,
                remaining: 788
            })
        );
        assert_eq!(
            (
                image.images[0].mime,
                image.images[0].width,
                image.images[0].height
            ),
            ("image/png", 1536, 864)
        );
        let sent = worker.sent.lock().unwrap();
        let [post] = &sent[..] else {
            panic!("one request")
        };
        assert_eq!(post.method, "POST");
        assert_eq!(post.url, "https://cloud.trypowermove.com/v2/aero/images");
        assert_eq!(post.header("authorization"), Some("Bearer session-token"));
        assert_eq!(post.header("x-powermove-client"), Some("desktop/2.1.0"));
        assert_eq!(post.header("content-type"), Some("application/json"));
        let id = post.header("x-powermove-request-id").unwrap();
        assert_eq!(image.id.as_deref(), Some(id));
        let hex = id.strip_prefix("aero-image-").unwrap();
        assert!(
            hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
            "{id}"
        );
        assert_eq!(
            post.json(),
            json!({"model":"gpt-image-2.6-sunburst","prompt":"A red kite over the dunes",
                "images":[{"data":STANDARD.encode(&sketch),"mime":"image/png"}],"aspect":"16:9","quality":"high"})
        );
        // Nothing to follow, no aspect, no quality: none is sent.
        let (worker, _, env) = answering(vec![made(1024, 1024)]);
        run(&env, &kite(), &[]).unwrap();
        assert_eq!(
            worker.sent.lock().unwrap()[0].json(),
            json!({"model":"gpt-image-2.6-sunburst","prompt":"A red kite over the dunes"})
        );
    }

    #[test]
    fn a_lost_answer_a_500_or_a_52x_sends_the_same_request_again() {
        let (worker, _, env) = answering(vec![
            Answer::Drop,
            Answer::Reply(520, String::new()),
            refusal(500, json!({"code":"internal"})),
            made(64, 64),
        ]);
        let image = run(&env, &kite(), &[]).unwrap();
        let sent = worker.sent.lock().unwrap();
        assert_eq!(sent.len(), 4);
        for post in sent.iter() {
            assert_eq!(post.header("x-powermove-request-id"), image.id.as_deref());
            assert_eq!(post.body, sent[0].body);
        }
    }

    #[test]
    fn an_image_still_being_made_is_asked_for_again_when_the_worker_says() {
        let (worker, _, env) = answering(vec![
            refusal(
                409,
                json!({"code":"duplicate_request","reason":"This image is still being made.","retryAfter":1}),
            ),
            refusal(409, json!({"code":"duplicate_request"})),
            made(64, 64),
        ]);
        let started = Instant::now();
        let image = run(&env, &kite(), &[]).unwrap();
        assert!(
            started.elapsed() >= Duration::from_secs(1),
            "waited the Worker's second"
        );
        let sent = worker.sent.lock().unwrap();
        assert_eq!(sent.len(), 3);
        assert!(
            sent.iter()
                .all(|p| p.header("x-powermove-request-id") == image.id.as_deref())
        );
    }

    #[test]
    fn every_other_answer_is_final_and_shows_the_workers_reason() {
        let cases = [
            (
                refusal(
                    402,
                    json!({"code":"insufficient_credits","reason":"You need 12 more credits for this image."}),
                ),
                Code::InsufficientCredits,
                "You need 12 more credits for this image.",
            ),
            (
                refusal(
                    400,
                    json!({"code":"invalid_request","reason":"This request id was already used for another image."}),
                ),
                Code::InvalidRequest,
                "This request id was already used for another image.",
            ),
            (
                refusal(
                    422,
                    json!({"code":"content_policy","reason":"The model declined this prompt.","detail":{"provider":"openai"}}),
                ),
                Code::ContentPolicy,
                "The model declined this prompt.",
            ),
            (
                refusal(
                    418,
                    json!({"code":"teapot","reason":"Short and stout, not an image model."}),
                ),
                Code::Other("teapot".into()),
                "Short and stout, not an image model.",
            ),
            // An identifier is never shown as a reason.
            (
                refusal(
                    400,
                    json!({"code":"invalid_request","reason":"image_too_large"}),
                ),
                Code::InvalidRequest,
                "Powermove couldn’t make an image from this request.",
            ),
            (
                refusal(503, json!({"code":"misconfigured"})),
                Code::Unavailable,
                "Image generation isn’t available right now. Try again later.",
            ),
            (
                refusal(503, json!({"code":"session_unavailable"})),
                Code::Other("session_unavailable".into()),
                "Powermove couldn’t verify your session. Try again in a moment.",
            ),
            (
                refusal(404, json!({"code":"not_found"})),
                Code::Unavailable,
                "Aero can’t make images on Powermove yet.",
            ),
            (
                Answer::Reply(502, "<html>Bad gateway</html>".into()),
                Code::ProviderError,
                "The image model failed. Try again, or choose another model.",
            ),
            (
                refusal(451, json!({})),
                Code::Other(String::new()),
                "Powermove couldn’t make the image (HTTP 451). Try again.",
            ),
        ];
        for (answer, code, reason) in cases {
            let (worker, account, env) = answering(vec![answer]);
            let failure = run(&env, &kite(), &[]).unwrap_err();
            assert_eq!((&failure.code, failure.reason.as_str()), (&code, reason));
            let sent = worker.sent.lock().unwrap();
            assert_eq!(sent.len(), 1, "{code:?} is final");
            assert_eq!(
                failure.id.as_deref(),
                sent[0].header("x-powermove-request-id")
            );
            assert_eq!(*account.ended.lock().unwrap(), 0);
        }
        let (_, _, env) = answering(vec![refusal(
            429,
            json!({"code":"rate_limited","reason":"Too many images at once.","retryAfter":30}),
        )]);
        let limited = run(&env, &kite(), &[]).unwrap_err();
        assert_eq!(
            (limited.code, limited.status, limited.retry_after),
            (Code::RateLimited, Some(429), Some(Duration::from_secs(30)))
        );
    }

    #[test]
    fn a_refused_session_is_forgotten() {
        let (_, account, env) = answering(vec![refusal(401, json!({"code":"unauthorized"}))]);
        let failure = run(&env, &kite(), &[]).unwrap_err();
        assert_eq!(failure.code, Code::Unauthorized);
        assert_eq!(*account.ended.lock().unwrap(), 1);
        let signed_out = Environment::default();
        assert_eq!(
            run(&signed_out, &kite(), &[]).unwrap_err().code,
            Code::SignedOut
        );
    }

    #[test]
    fn an_earlier_attempts_id_is_sent_again_to_collect_its_image() {
        let earlier = "aero-image-0123456789abcdef0123456789abcdef";
        let (worker, _, env) = answering(vec![made(64, 64)]);
        let request = Request {
            id: Some(earlier.into()),
            ..kite()
        };
        assert_eq!(
            run(&env, &request, &[]).unwrap().id.as_deref(),
            Some(earlier)
        );
        assert_eq!(
            worker.sent.lock().unwrap()[0].header("x-powermove-request-id"),
            Some(earlier)
        );
        let (worker, _, env) = answering(vec![]);
        let bad = Request {
            id: Some("not an id".into()),
            ..kite()
        };
        assert_eq!(run(&env, &bad, &[]).unwrap_err().code, Code::InvalidRequest);
        assert!(worker.sent.lock().unwrap().is_empty());
    }

    #[test]
    fn cancelling_stops_at_once_and_keeps_the_id() {
        let (worker, _, env) = answering(vec![Answer::Hang]);
        let cancel = Arc::new(AtomicBool::new(false));
        let later = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            later.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let failure = make(
            &env,
            &kite(),
            "m",
            &[],
            &cancel,
            Duration::from_secs(10),
            QUICK,
        )
        .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(failure.code, Code::Cancelled);
        let sent = worker.sent.lock().unwrap();
        assert_eq!(
            failure.id.as_deref(),
            sent[0].header("x-powermove-request-id")
        );
    }

    #[test]
    fn the_deadline_ends_an_image_that_never_comes() {
        let quick = |answers| {
            let (_, _, env) = answering(answers);
            make(
                &env,
                &kite(),
                "m",
                &[],
                &AtomicBool::new(false),
                Duration::from_millis(300),
                QUICK,
            )
            .unwrap_err()
        };
        let silent = quick(vec![Answer::Hang]);
        assert_eq!(silent.code, Code::Timeout);
        assert!(silent.id.is_some());
        // Still being made when time ran out: the same id collects it later.
        let making = quick(vec![
            refusal(409, json!({"code":"duplicate_request"})),
            Answer::Hang,
        ]);
        assert_eq!(
            (making.code, making.reason.as_str()),
            (Code::DuplicateRequest, STILL_MAKING)
        );
        // A wait the Worker asks for past the deadline isn't waited out.
        let started = Instant::now();
        let long = quick(vec![refusal(
            409,
            json!({"code":"duplicate_request","retryAfter":60}),
        )]);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(
            (long.code, long.retry_after),
            (Code::DuplicateRequest, Some(Duration::from_secs(60)))
        );
    }

    #[test]
    fn no_answer_five_times_in_a_row_is_unreachable() {
        let (worker, _, env) = answering((0..5).map(|_| Answer::Drop).collect());
        let failure = run(&env, &kite(), &[]).unwrap_err();
        assert_eq!(failure.code, Code::Unreachable);
        assert_eq!(worker.sent.lock().unwrap().len(), 5);
    }

    #[test]
    fn the_catalogue_lists_its_image_models() {
        let models = parse_image_models(br#"{"data":[],"images":[
            {"id":"gpt-image-2.6-sunburst","name":"GPT Image 2.6 Sunburst","default":true,"provider":"openai","available":true,"credits":{"perImage":12}},
            {"id":"gpt-image-2.6-flare","default":true},
            {"id":"bad id"},
            {"id":"nano-banana-pro","name":"  ","provider":"google","available":false,"reason":"Nano Banana is not set up on this server yet."},
            {"id":"nano-banana-3","provider":"Google!","available":false},
            {"id":"gpt-image-2.6-flare"}]}"#)
        .unwrap();
        let listed = ImageModel {
            id: String::new(),
            name: String::new(),
            default: false,
            provider: None,
            available: true,
            reason: None,
            credits_per_image: None,
        };
        assert_eq!(
            models,
            [
                ImageModel {
                    id: "gpt-image-2.6-sunburst".into(),
                    name: "GPT Image 2.6 Sunburst".into(),
                    default: true,
                    provider: Some("openai".into()),
                    credits_per_image: Some(12),
                    ..listed.clone()
                },
                ImageModel {
                    id: "gpt-image-2.6-flare".into(),
                    name: "gpt-image-2.6-flare".into(),
                    ..listed.clone()
                },
                // Unavailable models stay listed, with why.
                ImageModel {
                    id: "nano-banana-pro".into(),
                    name: "nano-banana-pro".into(),
                    provider: Some("google".into()),
                    available: false,
                    reason: Some("Nano Banana is not set up on this server yet.".into()),
                    ..listed.clone()
                },
                ImageModel {
                    id: "nano-banana-3".into(),
                    name: "nano-banana-3".into(),
                    available: false,
                    reason: Some("This model isn’t available right now.".into()),
                    ..listed.clone()
                },
            ]
        );
        // Without a default, the first model that can run is.
        let first = parse_image_models(br#"{"images":[{"id":"nano-banana-3","available":false},{"id":"nano-banana-pro"},{"id":"gpt-image-2.6-flare"}]}"#).unwrap();
        assert_eq!(
            first.iter().map(|m| m.default).collect::<Vec<_>>(),
            [false, true, false]
        );
        assert!(
            parse_image_models(br#"{"data":[]}"#).is_err(),
            "a Worker from before images"
        );
        assert!(parse_image_models(br#"{"images":[]}"#).is_err());

        let (worker, _, env) = answering(vec![Answer::Reply(
            200,
            r#"{"data":[],"images":[{"id":"nano-banana-3","name":"Nano Banana 3"}]}"#.into(),
        )]);
        let listed = image_models(&env).unwrap();
        assert_eq!(listed[0].name, "Nano Banana 3");
        let sent = worker.sent.lock().unwrap();
        assert_eq!(
            (sent[0].method.as_str(), sent[0].url.as_str()),
            ("GET", "https://cloud.trypowermove.com/v2/aero/models")
        );
        let (_, account, env) = answering(vec![refusal(401, json!({"code":"unauthorized"}))]);
        assert_eq!(image_models(&env).unwrap_err().code, Code::Unauthorized);
        assert_eq!(*account.ended.lock().unwrap(), 1);
    }
}
