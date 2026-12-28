//! The fake and replay model edges. Replay can reach exactly one numeric
//! loopback origin. No default headers, proxies, redirects or auth discovery.
use super::*;
use pm_aero_core::{Disposition, Image, Outcome, Remote};
use serde::Deserialize;
use std::io::Read;
use url::{Host as UrlHost, Url};

#[derive(Clone)]
pub struct Model {
    transport: Transport,
    pub(super) media: Option<crate::media::Reader>,
    // Keep samples out of libfx's text history, checkpoint and tool traces.
    samples: Arc<std::sync::Mutex<VecDeque<(String, Value)>>>,
    /// Why the latest provider request failed, in plain words: the core only
    /// hears that it failed, and would show its own error code instead.
    failure: Arc<std::sync::Mutex<Option<String>>>,
}

type Fake = Arc<dyn Fn(&[u8]) -> Reply + Send + Sync>;

#[derive(Clone)]
enum Transport {
    Fake(Fake),
    Replay(Url),
    Live(Arc<Live>),
}

/// Powermove inference (`crate::inference::live`): the core's provider and
/// its description (no credential), and the credential the edge adds for
/// `origin` only. `credentials` gets the bearer a backend just refused.
pub struct Live {
    pub provider: String,
    pub configured: String,
    pub model: String,
    pub net: Arc<dyn crate::edge::Net>,
    /// The team whose credits it spends, fixed when it started; the person's
    /// own workspace otherwise.
    pub team: Option<crate::inference::Team>,
    /// The turn's fence: false once the account it started on is signed
    /// out or replaced. An open stream stops, its reply is discarded and no
    /// tool runs after that.
    pub current: Arc<dyn Fn() -> bool + Send + Sync>,
    #[allow(clippy::type_complexity)]
    pub credentials:
        Arc<dyn Fn(Option<&str>) -> Result<(String, Vec<(String, String)>), String> + Send + Sync>,
}

pub enum Reply {
    Text(String),
    Tool {
        name: String,
        args: Value,
    },
    /// Text the model streams before its reply in the same step (a tool
    /// call's narration).
    Said(String, Box<Reply>),
    Hold,
}

impl Model {
    pub(crate) fn with_media(mut self, reader: Option<crate::media::Reader>) -> Self {
        self.media = reader;
        self
    }

    pub(super) fn read_media(&self, id: &str, input: &str) -> Result<ToolResult, String> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let reader = self.media.as_ref().ok_or("Media unavailable.")?;
        let segment =
            reader.open(serde_json::from_str(input).map_err(|_| "Invalid media range.")?)?;
        if !segment.pcm.is_empty() {
            self.remember(id, json!({"pcm16":STANDARD.encode(segment.pcm)}));
        }
        Ok(ToolResult::text(segment.info.to_string()))
    }

    pub(super) fn read_video(&self, id: &str, input: &str) -> Result<ToolResult, String> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let reader = self.media.as_ref().ok_or("Media unavailable.")?;
        let call: Value = serde_json::from_str(input).map_err(|_| "Invalid video request.")?;
        if call["call_id"] != id {
            return Err("Mismatched video call.".into());
        }
        let segment = match reader.video(&call) {
            Ok(segment) => segment,
            Err(reason) => {
                self.remember(id, json!({"video":reason}));
                return Ok(ToolResult::text(reason));
            }
        };
        let data = if call["type"] == "video_metadata_call" {
            segment.info.clone()
        } else {
            let frames:Vec<_>=segment.frames.iter().enumerate().map(|(i,bytes)|json!({
                "timestamp_seconds":segment.info["frameTimesSeconds"][i],"jpeg":STANDARD.encode(bytes)
            })).collect();
            let mut data = json!({"frames":frames});
            if !segment.pcm.is_empty() {
                data["pcm16"] = STANDARD.encode(segment.pcm).into();
            }
            data
        };
        if data["frames"].as_array().is_some_and(|frames| {
            frames
                .iter()
                .filter_map(|f| f["jpeg"].as_str())
                .map(str::len)
                .sum::<usize>()
                > 12 * 1024 * 1024
        }) {
            let reason = "Read fewer frames or request smaller dimensions.";
            self.remember(id, json!({"video":reason}));
            return Ok(ToolResult::text(reason));
        }
        self.remember(id, json!({"video":data}));
        Ok(ToolResult::text(segment.info.to_string()))
    }

    fn remember(&self, id: &str, data: Value) {
        let mut samples = self.samples.lock().unwrap();
        samples.push_back((id.to_owned(), data));
        // Evict whole results so no read silently loses frames or its audio.
        loop {
            let mut count = 0;
            let mut bytes = 0;
            for (_, entry) in samples.iter() {
                if let Some(frames) = entry["video"]["frames"].as_array() {
                    count += frames.len();
                    bytes += frames
                        .iter()
                        .filter_map(|f| f["jpeg"].as_str())
                        .map(str::len)
                        .sum::<usize>();
                }
            }
            if samples.len() <= 4 && count <= 20 && bytes <= 12 * 1024 * 1024 {
                break;
            }
            samples.pop_front();
        }
    }

    fn attach_media(&self, body: &[u8]) -> Option<Vec<u8>> {
        let videos = self.media.as_ref()?.videos();
        let samples = self.samples.lock().unwrap();
        if samples.is_empty() && videos.is_empty() {
            return None;
        }
        let mut request: Value = serde_json::from_slice(body).ok()?;
        if request["model"] != "openai/gpt-6.3-astra" {
            return None;
        }
        let mut changed = !videos.is_empty();
        if changed {
            request["video_ids"] = json!(videos);
        }
        for message in request["messages"].as_array_mut()? {
            if message["role"] == "tool"
                && let Some((_, data)) = samples
                    .iter()
                    .find(|(id, _)| message["tool_call_id"] == *id)
            {
                message.as_object_mut()?.extend(data.as_object()?.clone());
                changed = true;
            }
        }
        changed.then(|| serde_json::to_vec(&request).unwrap())
    }

    pub fn fake(f: impl Fn(&[u8]) -> Reply + Send + Sync + 'static) -> Self {
        Self {
            transport: Transport::Fake(Arc::new(f)),
            media: None,
            samples: Default::default(),
            failure: Default::default(),
        }
    }

    pub fn replay(base: &str) -> Result<Self, String> {
        let url = Url::parse(base).map_err(|e| format!("Invalid replay URL: {e}"))?;
        let loopback = match url.host() {
            Some(UrlHost::Ipv4(addr)) => addr.is_loopback(),
            Some(UrlHost::Ipv6(addr)) => addr.is_loopback(),
            _ => false,
        };
        if !loopback
            || url.scheme() != "http"
            || url.port().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(
                "Aero replay requires an explicit HTTP URL on a numeric loopback address.".into(),
            );
        }
        Ok(Self {
            transport: Transport::Replay(url),
            media: None,
            samples: Default::default(),
            failure: Default::default(),
        })
    }

    pub fn live(live: Live) -> Self {
        Self {
            transport: Transport::Live(Arc::new(live)),
            media: None,
            samples: Default::default(),
            failure: Default::default(),
        }
    }

    /// The account the turn started on is no longer signed in: nothing more
    /// of it may run.
    pub fn fenced(&self) -> bool {
        match &self.transport {
            Transport::Live(live) => !(live.current)(),
            _ => false,
        }
    }
    /// Why the latest provider request failed, once.
    pub fn take_failure(&self) -> Option<String> {
        self.failure.lock().unwrap().take()
    }
    /// Whether the latest provider request failed in words the edge wrote:
    /// the core's own account of it then repeats nothing a person needs.
    pub fn failure_pending(&self) -> bool {
        self.failure.lock().unwrap().is_some()
    }

    pub fn endpoint(&self) -> &str {
        match &self.transport {
            Transport::Fake(_) => "http://127.0.0.1:1/aero-fake",
            Transport::Replay(url) => url.as_str(),
            Transport::Live(_) => "",
        }
    }
    /// The core's provider id ("" is the Gateway the fakes stand behind).
    pub fn provider(&self) -> &str {
        match &self.transport {
            Transport::Live(live) => &live.provider,
            _ => "",
        }
    }
    pub fn configured(&self) -> &str {
        match &self.transport {
            Transport::Live(live) => &live.configured,
            _ => "",
        }
    }
    /// The model the core is given: a live source's own id, else `requested`.
    pub fn name<'a>(&'a self, requested: &'a str) -> &'a str {
        match &self.transport {
            Transport::Live(live) => &live.model,
            _ => requested,
        }
    }
}

/// The fake and replay edges answer the catalog GET here, never on the
/// network: the session's model with tool use and vision, so tool images
/// reach it (the core refuses images to a model without vision), and the
/// session's effort as its one reasoning option (the core refuses an effort
/// the model does not list).
/// A catalog GET: the fakes' answer; Aero's own connection lists none.
pub(super) fn catalog(
    edge: &Model,
    remote: Remote,
    fetch: u64,
    _url: &str,
    model: &str,
    effort: &str,
) {
    if !matches!(edge.transport, Transport::Live(_)) {
        return answer_catalog(remote, fetch, model, effort);
    }
    let ok = status(remote, fetch, 404);
    let _ = remote.fetch_finish(fetch, ok.is_ok());
}

pub(super) fn answer_catalog(remote: Remote, fetch: u64, model: &str, effort: &str) {
    let mut entry = json!({"id":model,"type":"language","tags":["tool-use","vision"],
        "context_window":200000,"max_tokens":8000});
    if !effort.is_empty() {
        entry["tags"] = json!(["reasoning", "tool-use", "vision"]);
        entry["reasoning_options"] = json!([{"type":"effort","values":[effort]}]);
    }
    let catalog = json!({"object":"list","data":[entry]});
    let ok = status(remote, fetch, 200)
        .and_then(|_| push(remote, fetch, catalog.to_string().as_bytes()));
    let _ = remote.fetch_finish(fetch, ok.is_ok());
}

pub(super) fn deliver(
    model: &Model,
    remote: Remote,
    fetch: u64,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
) {
    deliver_with_progress(model, remote, fetch, url, headers, body, &|_| {}, &|_, _| {})
}

/// Hands a response to the core, and the script call in it to `written` as
/// it comes ([`crate::live`]).
#[allow(clippy::too_many_arguments)]
pub(super) fn deliver_with_progress(
    model: &Model,
    remote: Remote,
    fetch: u64,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    progress: &dyn Fn(String),
    written: &dyn Fn(&str, Option<&str>),
) {
    let stream = std::cell::RefCell::new(crate::live::Stream::default());
    let push = |bytes: &[u8]| {
        stream.borrow_mut().feed(bytes, written);
        push(remote, fetch, bytes)
    };
    let result = match &model.transport {
        Transport::Live(live) => {
            *model.failure.lock().unwrap() = None;
            let enriched = model.attach_media(body);
            let result = deliver_live(
                live,
                remote,
                fetch,
                url,
                headers,
                enriched.as_deref().unwrap_or(body),
                &model.failure,
                progress,
                &push,
            );
            let mut failure = model.failure.lock().unwrap();
            match &result {
                Ok(()) => {}
                Err(_) if remote.fetch_disposition(fetch) == Disposition::Retired => {}
                // Words the stream's own error was given stay.
                Err(error) => {
                    failure.get_or_insert_with(|| error.clone());
                }
            }
            drop(failure);
            result
        }
        Transport::Fake(fake) => {
            let content = response(fake(body), body);
            if let Some(content) = content {
                status(remote, fetch, 200).and_then(|_| push(content.as_bytes()))
            } else {
                // A held fake hangs until cancellation retires the fetch.
                while remote.fetch_disposition(fetch) != Disposition::Retired {
                    thread::sleep(Duration::from_millis(4));
                }
                return;
            }
        }
        Transport::Replay(base) => deliver_replay(base, remote, fetch, url, body, &push),
    };
    if result.is_err() || remote.fetch_disposition(fetch) == Disposition::Retired {
        stream.borrow().broken(written);
    }
    let _ = remote.fetch_finish(fetch, result.is_ok());
}

fn deliver_replay(
    base: &Url,
    remote: Remote,
    fetch: u64,
    url: &str,
    body: &[u8],
    push: &dyn Fn(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let url = Url::parse(url).map_err(|e| e.to_string())?;
    if &url != base {
        return Err("Aero refused a model request outside the configured replay endpoint.".into());
    }
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let mut response = client
        .post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "text/event-stream")
        .body(body.to_vec())
        .send()
        .map_err(|e| e.to_string())?;
    status(remote, fetch, response.status().as_u16())?;
    let mut buffer = [0u8; 16 * 1024];
    while remote.fetch_disposition(fetch) != Disposition::Retired {
        let len = response.read(&mut buffer).map_err(|e| e.to_string())?;
        if len == 0 {
            break;
        }
        push(&buffer[..len])?;
    }
    Ok(())
}
/// How often a request is sent before giving up on it.
const TRIES: u32 = 4;
/// The same once its reply has started: about 40 seconds of reconnecting.
const RESUMES: u32 = 9;

/// Sends the core's request with the source's credential when `url` is on
/// the credential's origin (header rule 13), streaming the answer back. A
/// 401 before any byte reached the core asks for a fresh credential once.
fn deliver_live(
    live: &Live,
    remote: Remote,
    fetch: u64,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    failed: &std::sync::Mutex<Option<String>>,
    progress: &dyn Fn(String),
    push: &dyn Fn(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    use crate::edge::{Chunk, NetRequest};
    let origin = pm_aero_core::origin_of(url);
    let (trusted, mut credentials) = (live.credentials)(None)?;
    if origin.as_deref() != Some(trusted.as_str()) {
        return Err("Aero refused a request outside the account’s inference origin.".into());
    }
    let mut entered = false;
    let mut frames = 0usize;
    let mut resume = false;
    let mut repaired = None;
    let mut refreshed = false;
    let mut throttled = false;
    let mut delay = Duration::ZERO;
    for attempt in 0..RESUMES {
        let get = |key: &str| {
            credentials
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(key))
                .map(|(_, value)| value.as_str())
        };
        let id = get("x-powermove-request-id");
        let explain = |words: &str| match id {
            Some(id) => format!("{words} Request ID: {id}"),
            None => words.to_owned(),
        };
        let until = Instant::now() + delay;
        if attempt > 0 {
            progress(if resume {
                "Reconnecting to the same reply…".into()
            } else if delay.as_secs() >= 1 {
                format!("Aero is busy. Retrying in {} seconds…", delay.as_secs())
            } else {
                "Retrying the model request…".into()
            });
        }
        while Instant::now() < until {
            if remote.fetch_disposition(fetch) == Disposition::Retired {
                return Ok(());
            }
            if !(live.current)() {
                return Err(crate::inference::CHANGED.into());
            }
            thread::sleep(Duration::from_millis(50));
        }
        if !(live.current)() {
            return Err(crate::inference::CHANGED.into());
        }
        delay = Duration::from_millis(300 << attempt.min(5));
        let mut all = credentials.clone();
        all.push(("x-powermove-stream".into(), "resume-v1".into()));
        if resume {
            all.push(("x-powermove-frame".into(), frames.to_string()));
        } else {
            all.extend(
                headers
                    .iter()
                    .filter(|(name, _)| {
                        get(name).is_none()
                            && !name.to_ascii_lowercase().starts_with("x-powermove-")
                    })
                    .cloned(),
            );
        }
        let request = NetRequest {
            method: if resume { "GET" } else { "POST" },
            url,
            headers: &all,
            body: if resume {
                &[]
            } else {
                repaired.as_deref().unwrap_or(body)
            },
        };
        // Stops the request when the core retires it, or when the account
        // the turn started on is signed out or replaced (read every 250 ms).
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let (stop, done, current) = (stop.clone(), done.clone(), live.current.clone());
            thread::spawn(move || {
                use std::sync::atomic::Ordering::{Acquire, Release};
                let mut tick = 0u32;
                while !done.load(Acquire) {
                    tick += 1;
                    let gone = tick.is_multiple_of(5) && !current();
                    if gone || remote.fetch_disposition(fetch) == Disposition::Retired {
                        stop.store(true, Release);
                        return;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            });
        }
        let mut code = 0;
        let mut failure = Vec::new();
        let mut guard = SseGuard::default();
        let streamed = live.net.stream(&request, &stop, &mut |chunk| match chunk {
            Chunk::Status(got) => {
                code = got;
                Ok(())
            }
            Chunk::Data(bytes) if !(200..300).contains(&code) => {
                if failure.len() < 64 * 1024 {
                    failure.extend_from_slice(bytes);
                }
                Ok(())
            }
            Chunk::Data(bytes) => {
                let safe = guard.feed(bytes);
                if guard.failure.is_some() {
                    return Err("Aero stream failed.".into());
                }
                if safe.is_empty() {
                    return Ok(());
                }
                if !entered {
                    status(remote, fetch, code)?;
                    entered = true;
                }
                push(&safe)
            }
        });
        done.store(true, std::sync::atomic::Ordering::Release);
        if remote.fetch_disposition(fetch) == Disposition::Retired {
            return Ok(());
        }
        // A reply that finished after the account changed is discarded:
        // none of its tool calls may run.
        if !(live.current)() {
            *failed.lock().unwrap() = Some(crate::inference::CHANGED.into());
            return Err(crate::inference::CHANGED.into());
        }
        if guard.complete {
            return Ok(());
        }
        // A reply that has started is held by Powermove for 90 seconds, so
        // a connection that drops for longer than a moment still gets it.
        let started = resume || (200..300).contains(&code);
        let retry = id.is_some() && attempt + 1 < if started { RESUMES } else { TRIES };
        if let Some(words) = &guard.failure {
            if !entered && guard.refusal == Refusal::Context {
                *failed.lock().unwrap() = Some(explain(words));
                status(remote, fetch, 400)?;
                return push(
                    br#"{"error":{"code":"context_length_exceeded"}}"#,
                );
            }
            if retry
                && !entered
                && repaired.is_none()
                && guard.retry_after <= 60
                && let Some(next) = match guard.refusal {
                    Refusal::Rate => Some(body.to_vec()),
                    Refusal::History => without_rejected_reasoning(body),
                    _ => None,
                }
            {
                repaired = Some(next);
                delay = delay.max(Duration::from_secs(guard.retry_after));
                credentials = (live.credentials)(None)?.1;
                resume = false;
                frames = 0;
                continue;
            }
            return Err(explain(words));
        }
        if code == 401
            && !refreshed
            && !entered
            && !resume
            && attempt < 3
            && let Some(token) = get("authorization").and_then(|s| s.strip_prefix("Bearer "))
        {
            let (_, next) = (live.credentials)(Some(token)).map_err(|e| explain(&e))?;
            credentials = next;
            refreshed = true;
            continue;
        }
        if (200..300).contains(&code) || code == 0 {
            frames += guard.frames;
            if retry {
                resume |= code != 0;
                continue;
            }
            return Err(explain(
                if streamed
                    .as_ref()
                    .is_err_and(|e| e.starts_with("The model stopped responding"))
                {
                    "Aero timed out waiting for the model. Check the connection and try again."
                } else if resume || code != 0 {
                    "Aero lost the stream and couldn’t reconnect. Try again to continue."
                } else {
                    "Aero couldn’t reach Powermove. Check the connection and try again."
                },
            ));
        }
        let parsed: Value = serde_json::from_slice(&failure).unwrap_or_default();
        let reason = parsed["error"]["code"].as_str().unwrap_or_default();
        if retry && code == 503 && reason == "admission_timeout" && !resume && !entered {
            credentials = (live.credentials)(None)?.1;
            continue;
        }
        if retry
            && matches!(code, 408 | 429 | 500 | 502..=504 | 520..=524)
            && !matches!(
                reason,
                "capacity_exhausted"
                    | "inference_unavailable"
                    | "misconfigured"
                    | "admission_unavailable"
                    | "upstream_timeout"
            )
        {
            if code == 429 {
                let seconds = parsed["error"]["retryAfter"].as_u64().unwrap_or(60);
                if seconds <= 60 && !throttled {
                    throttled = true;
                    delay = Duration::from_secs(seconds.max(1));
                    continue;
                }
            } else {
                continue;
            }
        }
        if retry && code == 409 && !resume && reason == "duplicate_request" {
            resume = true;
            continue;
        }
        if resume && matches!(code, 404 | 409) {
            return Err(explain(
                "The connection dropped and this reply is no longer available. Try again to continue.",
            ));
        }
        let shown: Vec<&str> = all.iter().map(|(_, v)| v.as_str()).collect();
        let safe = safe_failure(code, &failure, &shown);
        let theirs = live.team.as_ref().and_then(|team| team.refused(code, reason));
        let words = explain(&theirs.unwrap_or_else(|| refused_words(code, &failure, &shown)));
        if entered {
            return Err(words);
        }
        *failed.lock().unwrap() = Some(words);
        return status(remote, fetch, code).and_then(|_| push(&safe));
    }
    Err("Aero couldn’t reconnect. Try again.".into())
}

fn without_rejected_reasoning(body: &[u8]) -> Option<Vec<u8>> {
    let mut request: Value = serde_json::from_slice(body).ok()?;
    let messages = request["messages"].as_array_mut()?;
    let mut changed = false;
    for message in messages {
        if message["role"] == "assistant" {
            for key in ["reasoning", "reasoning_details", "reasoning_content"] {
                changed |= message.as_object_mut()?.remove(key).is_some();
            }
        }
    }
    changed.then(|| request.to_string().into_bytes())
}

/// Aero's words for a 402: paused extra usage (`extra_usage_paused`, the plan's
/// credits gone and extra usage waiting on a refunded or disputed payment)
/// points to support, a failed payment (`payment_failed`) to the card,
/// anything else (`credits_exhausted`, older backends) is spent credits:
/// the backend refuses only when both the plan's credits and extra usage are
/// gone, so the words name both and where to add more.
pub(crate) fn unpaid_words(body: &[u8]) -> &'static str {
    let value: Value = serde_json::from_slice(body).unwrap_or_default();
    if value["error"]["code"] == "extra_usage_paused" {
        "Extra usage is paused while we look at a payment. Contact support."
    } else if value["error"]["code"] == "payment_failed" {
        "Your Aerolite payment didn’t go through, so Aero can’t run. Update your card in Settings › Workspaces › Manage Billing…"
    } else {
        "You’re out of Aerolite credits and extra usage. Your credits come back when your plan resets, or add more in Settings › Workspaces › Add Extra Usage…"
    }
}

/// Aero's words for a request Powermove inference refused (any status but
/// 2xx), in place of the core's raw status line. A refused request's
/// `reason` code (`invalid_request`'s, such as `image_too_large`) is named
/// for support when it is a plain identifier.
pub(crate) fn refused_words(code: u16, body: &[u8], sent: &[&str]) -> String {
    let value: Value = serde_json::from_slice(body).unwrap_or_default();
    match (code, value["error"]["code"].as_str()) {
        (402, Some("request_exceeds_balance")) => "The remaining credits won’t cover this request. Try a shorter thread, a less expensive model, or add extra usage in Settings › Workspaces.".into(),
        (402, Some("plan_required")) => "Choose a plan in Settings › Workspaces to use Aero.".into(),
        (403, Some("account_review")) => "Your account is under review. Contact Powermove support.".into(),
        (413, _) => "This request is too large. Remove some attachments or start a new thread.".into(),
        (429, Some("too_many_calls")) => "You have several Aero calls running. Wait for one to finish and try again.".into(),
        (503, Some("capacity_exhausted")) => "Aero’s daily capacity is full. Try again later or contact Powermove support.".into(),
        (503, Some("session_unavailable")) => "Powermove couldn’t verify your session. Try again in a moment.".into(),
        (503, Some("upstream_timeout" | "admission_timeout")) => "Aero timed out starting this request. Try again.".into(),
        (503, Some("inference_unavailable" | "misconfigured")) => "Aero isn’t configured on the server. Contact Powermove support.".into(),
        (402, _) => unpaid_words(body).into(),
        (400, Some("unknown_model")) => {
            "This model isn’t in Powermove’s catalogue anymore. Choose another model for Aero.".into()
        }
        (400, _) => match identifier(&value["error"]["reason"], sent) {
            Some(reason) => format!(
                "Powermove couldn’t send this turn to the model (invalid request: {reason}). Try again; if it happens again, start a new thread."
            ),
            None => "Powermove couldn’t send this turn to the model. Try again; if it happens again, start a new thread.".into(),
        },
        (401 | 403, _) => {
            "Powermove refused the session. Sign in to Powermove again in Settings › Account.".into()
        }
        (429, _) => "Aero is sending requests too quickly. Wait a minute and try again.".into(),
        (500.., _) => "Powermove inference isn’t available right now. Try again in a moment.".into(),
        _ => format!("Powermove inference refused the request (HTTP {code}). Try again."),
    }
}

/// `value` when it is a plain identifier that repeats none of the request's
/// header values (a careless server may echo the credential it was sent).
fn identifier<'a>(value: &'a Value, sent: &[&str]) -> Option<&'a str> {
    value.as_str().filter(|kind| {
        !kind.is_empty()
            && kind.len() <= 48
            && kind
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            && !sent.iter().any(|value| {
                let value = value.trim_start_matches("Bearer ");
                !value.is_empty() && (value.contains(kind) || kind.contains(value))
            })
    })
}

/// What the core hears of a failed provider response: the status and, when
/// it is a plain identifier that repeats none of the request's header
/// values, the provider's error code. Nothing else of its body.
pub(crate) fn safe_failure(code: u16, body: &[u8], sent: &[&str]) -> Vec<u8> {
    let value: Value = serde_json::from_slice(body).unwrap_or_default();
    let kind = [
        &value["error"]["code"],
        &value["error"]["type"],
        &value["error"],
    ]
    .into_iter()
    .find_map(|value| identifier(value, sent));
    let message = match kind {
        Some(kind) => format!("The provider refused the request (HTTP {code}, {kind})."),
        None => format!("The provider refused the request (HTTP {code})."),
    };
    json!({"error": {"message": message, "type": kind}})
        .to_string()
        .into_bytes()
}

fn error_words(kind: &str) -> &'static str {
    let kind = kind.to_ascii_lowercase();
    match kind.as_str() {
        "provider_model" => "This model is no longer available. Choose another model.",
        "provider_history" => {
            "The model rejected the saved reasoning in this thread. Start a new thread or choose another model."
        }
        "provider_context" => {
            "There’s too much history for this model. Start a new thread or remove attachments."
        }
        "provider_timeout" => {
            "The model stopped responding. Usage may be estimated. Try again to continue or choose another model."
        }
        "provider_unavailable" => {
            "The model service is unavailable. Usage may be estimated. Try again later or choose another model."
        }
        "provider_interrupted" => {
            "The model’s reply was interrupted. Usage may be estimated. Try again to continue."
        }
        code if code.contains("overload") => {
            "The model is overloaded right now. Try again in a moment."
        }
        code if code.contains("rate_limit") || code.contains("quota") => {
            "The model’s rate limit was reached. Wait a minute or choose another model."
        }
        code if code == "provider_access"
            || code.contains("auth")
            || code.contains("permission")
            || code.contains("api_key") =>
        {
            "Powermove couldn’t access this model. Choose another model or contact support."
        }
        code if code.contains("invalid_request") => {
            "The model rejected this request. Remove attachments or start a new thread."
        }
        _ => "Aero didn’t get a complete reply. Try another model or contact Powermove support.",
    }
}

#[derive(Default, PartialEq)]
enum Refusal {
    Context,
    History,
    Rate,
    #[default]
    Other,
}

#[derive(Default)]
struct SseGuard {
    pending: Vec<u8>,
    frames: usize,
    complete: bool,
    refusal: Refusal,
    retry_after: u64,
    /// Powermove's words for the error the stream carried.
    failure: Option<String>,
}
impl SseGuard {
    fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::new();
        let end_of = |bytes: &[u8]| {
            let lf = bytes.windows(2).position(|w| w == b"\n\n").map(|at| at + 2);
            let crlf = bytes
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .map(|at| at + 4);
            match (lf, crlf) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            }
        };
        while let Some(end) = end_of(&self.pending) {
            let event: Vec<u8> = self.pending.drain(..end).collect();
            self.frames += 1;
            out.extend(self.event(&event));
            if self.failure.is_some() || self.complete {
                break;
            }
        }
        out
    }
    fn event(&mut self, raw: &[u8]) -> Vec<u8> {
        let text = String::from_utf8_lossy(raw);
        let data: String = text
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(str::trim_start)
            .collect::<Vec<_>>()
            .join("\n");
        if data.is_empty() {
            return vec![];
        }
        self.complete = data.trim() == "[DONE]";
        if !data.contains("error") && !data.contains("response.failed") {
            return raw.to_vec();
        }
        let Ok(value) = serde_json::from_str::<Value>(&data) else {
            return raw.to_vec();
        };
        let kind_of = |error: &Value| {
            [&error["type"], &error["code"]]
                .into_iter()
                .find_map(Value::as_str)
                .unwrap_or("")
                .to_owned()
        };
        let kind = match value["type"].as_str() {
            Some("error") if !value["error"].is_object() => kind_of(&value),
            Some("error") => kind_of(&value["error"]),
            Some("response.failed") => kind_of(&value["response"]["error"]),
            None if value["error"].is_object() => {
                let code = kind_of(&value["error"]);
                self.refusal = match code.as_str() {
                    "provider_rate_limit" => Refusal::Rate,
                    "provider_context" => Refusal::Context,
                    "provider_history" => Refusal::History,
                    _ => Refusal::Other,
                };
                self.retry_after = value["error"]["retryAfter"]
                    .as_u64()
                    .unwrap_or(if self.refusal == Refusal::Rate { 5 } else { 0 });
                code
            }
            _ => return raw.to_vec(),
        };
        self.failure = Some(error_words(&kind).into());
        Vec::new()
    }
}

fn status(remote: Remote, fetch: u64, code: u16) -> Result<(), String> {
    match remote
        .fetch_status(fetch, code, None)
        .map_err(|e| e.to_string())?
    {
        Outcome::Applied => Ok(()),
        other => Err(format!("Aero's fetch status was rejected: {other:?}")),
    }
}

fn push(remote: Remote, fetch: u64, bytes: &[u8]) -> Result<(), String> {
    for chunk in bytes.chunks(16 * 1024) {
        loop {
            match remote.fetch_push(fetch, chunk).map_err(|e| e.to_string())? {
                Outcome::Applied => break,
                Outcome::Stale => return Ok(()),
                Outcome::Backpressure | Outcome::Busy => thread::sleep(Duration::from_millis(2)),
                other => return Err(format!("Aero's fetch bytes were rejected: {other:?}")),
            }
        }
    }
    Ok(())
}

fn response(reply: Reply, request: &[u8]) -> Option<String> {
    let mut out = String::new();
    let mut sse = |value: Value| {
        out.push_str("data: ");
        out.push_str(&value.to_string());
        out.push_str("\n\n");
    };
    let mut reply = reply;
    while let Reply::Said(text, then) = reply {
        sse(json!({"type":"text-delta","id":"0","delta":text}));
        reply = *then;
    }
    let reason = match reply {
        Reply::Said(..) => unreachable!("narration was streamed above"),
        Reply::Hold => return None,
        Reply::Text(text) => {
            sse(json!({"type":"text-delta","id":"0","delta":text}));
            "stop"
        }
        Reply::Tool { name, args } => {
            use sha2::{Digest, Sha256};
            let hash = Sha256::digest(request);
            let id = format!("call-{hash:x}");
            let input = args.to_string();
            sse(json!({"type":"tool-input-start","id":id,"toolName":name}));
            sse(json!({"type":"tool-input-delta","id":id,"delta":input}));
            sse(json!({"type":"tool-call","toolCallId":id,"toolName":name,"input":input}));
            "tool-calls"
        }
    };
    sse(
        json!({"type":"finish","finishReason":{"unified":reason,"raw":reason},
               "usage":{"inputTokens":{"total":1},"outputTokens":{"total":1}}}),
    );
    out.push_str("data: [DONE]\n\n");
    Some(out)
}

pub(super) fn demo(bytes: &[u8]) -> Reply {
    let text = String::from_utf8_lossy(bytes);
    if text.contains("Completion checks failed") {
        return Reply::Text("The synthetic run reached the completion checks.".into());
    }
    if text.contains("Aero demo edit") {
        return Reply::Text("Renamed the first layer to Aero demo edit.".into());
    }
    let request: Value = serde_json::from_slice(bytes).unwrap_or_default();
    if let Some(header) = find_text(&request, "Project at session start\n")
        .or_else(|| find_text(&request, "Project updates\n"))
        && let Some(line) = header.lines().next()
        && let Ok(context) = serde_json::from_str::<Value>(line)
        && let Some(revision) = context["composition"]["revision"].as_u64()
        && let Some(id) = context["layers"][0]["id"].as_str()
    {
        let script = format!(
            "await pm.layers.set(pm.ids.layer({}), {{ name: \"Aero demo edit\" }});",
            json!(id)
        );
        return Reply::Tool {
            name: "script".into(),
            args: json!({"op":"run","revision":revision,
            "args":{"label":"Aero demo edit","script":script}}),
        };
    }
    Reply::Text("Aero is running on a fake model. Open a project with a layer and choose Project access to try the demo edit.".into())
}

fn find_text<'a>(value: &'a Value, marker: &str) -> Option<&'a str> {
    match value {
        Value::String(s) => s.split_once(marker).map(|(_, text)| text),
        Value::Array(items) => items.iter().find_map(|item| find_text(item, marker)),
        Value::Object(items) => items.values().find_map(|value| find_text(value, marker)),
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewInput {
    op: String,
    args: Review,
    /// Every tool shares one input schema; review is not revision-bound.
    #[serde(rename = "revision")]
    _revision: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    result: Value,
    rubric: Value,
    #[serde(default)]
    captures: Vec<String>,
}

pub(super) fn review(
    model: &Model,
    scope: &Path,
    input: &str,
    captures: &BTreeMap<String, (String, Vec<u8>)>,
) -> Result<ToolResult, String> {
    let input: ReviewInput = serde_json::from_str(input)
        .map_err(|e| format!("Review needs a result, a rubric, and optional capture ids: {e}"))?;
    if input.op != "evaluate" {
        return Err("Use review with op evaluate.".into());
    }
    let request = input.args;
    let images: Vec<_> = request
        .captures
        .iter()
        .map(|id| {
            let (mime, data) = captures.get(id).ok_or_else(|| {
                format!("Capture {id} is unavailable. Use look to capture it first.")
            })?;
            Ok(Image { mime, data })
        })
        .collect::<Result<_, String>>()?;
    let evidence = json!({"result":request.result,"rubric":request.rubric});
    evaluate(model, scope, &evidence.to_string(), &images).map(ToolResult::text)
}

pub fn evaluate(
    model: &Model,
    scope: &Path,
    evidence: &str,
    images: &[Image<'_>],
) -> Result<String, String> {
    struct NoTools;
    impl Host for NoTools {}
    let err = |e: pm_aero_core::Error| e.to_string();
    let dir = scope.to_str().ok_or("Invalid reviewer session path")?;
    let name = model.name("fake/model");
    let mut runtime = Runtime::create(&Config {
        provider: model.provider(), configured_providers_json: model.configured(),
        model: name, endpoint_url: model.endpoint(), home: dir, workspace_root: dir,
        instructions: "You are an independent evaluator. Use only the provided result, captures and rubric. Score each criterion with specific evidence. Return the evaluation as JSON.",
        ..Config::default()
    }, Arc::new(NoTools)).map_err(err)?;
    let opening = runtime.open_session("").map_err(err)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    wait_open(&mut runtime, model, opening, (name, ""), deadline)?;
    runtime
        .prompt_input(
            &pm_aero_core::Input {
                text: evidence,
                images,
            },
            "evaluation",
        )
        .map_err(err)?;
    let remote = runtime.remote();
    let mut text = String::new();
    while Instant::now() < deadline {
        if let Some(fetch) = runtime.fetches.take().map_err(err)? {
            if fetch.purpose == pm_aero_core::Purpose::Catalog {
                catalog(model, remote, fetch.fetch, fetch.url, name, "");
            } else {
                let (id, url, body) = (fetch.fetch, fetch.url.to_owned(), fetch.body.to_vec());
                let headers: Vec<_> = fetch
                    .headers()
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect();
                let model = model.clone();
                thread::spawn(move || deliver(&model, remote, id, &url, &headers, &body));
            }
        }
        for event in runtime.events.drain().map_err(err)? {
            match event {
                pm_aero_core::Event::TextDelta { text: delta, .. } => text.push_str(delta),
                pm_aero_core::Event::TurnEnd {
                    reason: StopReason::EndTurn,
                    ..
                } => return Ok(text),
                pm_aero_core::Event::TurnEnd { reason, .. } => {
                    return Err(format!("Evaluator stopped: {reason:?}"));
                }
                pm_aero_core::Event::Error { message, .. } => return Err(message.into()),
                _ => {}
            }
        }
        wait_ready(&runtime);
    }
    Err("Evaluator exceeded its time limit.".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_refused_request_is_told_in_words_with_its_reason_and_never_an_echoed_value() {
        let sent = ["Bearer secret-token"];
        assert_eq!(
            super::refused_words(
                400,
                br#"{"error":{"code":"invalid_request","reason":"image_too_large"}}"#,
                &sent
            ),
            "Powermove couldn’t send this turn to the model (invalid request: image_too_large). Try again; if it happens again, start a new thread."
        );
        // A reason that is not a plain identifier, or that repeats the
        // credential, is left out.
        for body in [
            &br#"{"error":{"code":"invalid_request","reason":"has spaces"}}"#[..],
            br#"{"error":{"code":"invalid_request","reason":"secret-token"}}"#,
            br#"{"error":{"code":"invalid_request"}}"#,
        ] {
            assert_eq!(
                super::refused_words(400, body, &sent),
                "Powermove couldn’t send this turn to the model. Try again; if it happens again, start a new thread."
            );
        }
        assert!(
            super::refused_words(400, br#"{"error":{"code":"unknown_model"}}"#, &sent)
                .contains("Choose another model")
        );
        assert!(
            super::refused_words(402, b"", &sent).starts_with("You’re out of Aerolite credits")
        );
        assert!(super::refused_words(503, b"", &sent).contains("isn’t available right now"));
        for code in [400, 401, 413, 429, 418, 500] {
            assert!(!super::refused_words(code, b"{}", &sent).contains('{'));
        }
    }

    #[test]
    fn a_failed_payment_points_to_the_card_and_anything_else_is_spent_credits() {
        assert_eq!(
            super::unpaid_words(br#"{"error":{"code":"extra_usage_paused"}}"#),
            "Extra usage is paused while we look at a payment. Contact support."
        );
        let failed = super::unpaid_words(br#"{"error":{"code":"payment_failed"}}"#);
        assert_eq!(
            failed,
            "Your Aerolite payment didn’t go through, so Aero can’t run. Update your card in Settings › Workspaces › Manage Billing…"
        );
        for body in [
            &br#"{"error":{"code":"credits_exhausted"}}"#[..],
            b"",
            b"not json",
        ] {
            assert_eq!(
                super::unpaid_words(body),
                "You’re out of Aerolite credits and extra usage. Your credits come back when your plan resets, or add more in Settings › Workspaces › Add Extra Usage…"
            );
        }
    }
}

#[cfg(test)]
#[test]
fn media_audio_stays_out_of_history_and_only_joins_matching_astra_results() {
    let model = Model::fake(|_| Reply::Hold).with_media(Some(crate::media::Reader::new(|_| {
        Ok(crate::media::Segment {
            pcm: vec![0; 400],
            info: json!({"startSeconds":1}),
            frames: vec![vec![1, 2, 3]],
        })
    })));
    let out = model.read_media("call_1", r#"{"source":"x"}"#).unwrap();
    assert_eq!(out.text, r#"{"startSeconds":1}"#);
    assert!(out.images.is_empty());
    let mut body = json!({"model":"openai/gpt-6.3-astra","messages":[{"role":"tool","tool_call_id":"other"},{"role":"tool","tool_call_id":"call_1"}]});
    let wire = model.attach_media(body.to_string().as_bytes()).unwrap();
    let sent: Value = serde_json::from_slice(&wire).unwrap();
    assert!(sent["messages"][0]["pcm16"].is_null());
    assert_eq!(sent["messages"][1]["pcm16"].as_str().unwrap().len(), 536);
    body["model"] = json!("openai/gpt-6.2-astra");
    assert!(model.attach_media(body.to_string().as_bytes()).is_none());
}
