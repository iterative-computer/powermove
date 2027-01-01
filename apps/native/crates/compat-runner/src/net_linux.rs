//! Linux has no system HTTP stack: `reqwest`, with the system's certificates.
//! Nothing is kept between two requests: no cookies, no open connections.
use super::*;
use reqwest::{
    Client, Method, StatusCode,
    dns::{Addrs, Name, Resolve, Resolving},
    header::{AUTHORIZATION, CONTENT_LENGTH, COOKIE, HeaderMap, HeaderName, HeaderValue, LOCATION, PROXY_AUTHORIZATION},
};
use std::{
    sync::{OnceLock, atomic::AtomicU64, mpsc::Sender},
    time::Duration,
};

/// What of a request's body goes out at a time, so its progress can be told.
const PIECE: usize = 64 << 10;

#[derive(Default)]
struct Moved {
    sent: AtomicU64,
    received: AtomicU64,
}
pub struct Task {
    work: tokio::task::AbortHandle,
    moved: Arc<Moved>,
    result: Slot,
}
impl Task {
    pub fn cancel(&self) {
        self.work.abort();
        self.result.lock().unwrap().get_or_insert_with(|| Err(Error::Host("cancelled".into())));
    }
    /// Body bytes sent and received so far.
    pub fn moved(&self) -> (u64, u64) {
        (self.moved.sent.load(Ordering::Relaxed), self.moved.received.load(Ordering::Relaxed))
    }
}

fn runtime() -> Result<&'static tokio::runtime::Runtime> {
    static RUNTIME: OnceLock<std::io::Result<tokio::runtime::Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("pm-net")
                .enable_all()
                .build()
        })
        .as_ref()
        .map_err(|e| Error::Host(e.to_string()))
}

/// Looks a name up once and gives only addresses it has checked, which are
/// then the ones connected to: a name can't answer one thing to [`admit`] and
/// another here.
struct Checked;
impl Resolve for Checked {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let name = name.as_str().to_owned();
            let found = tokio::task::spawn_blocking(move || {
                let found = addresses(&name, 0)?;
                match found.iter().any(|a| local(a.ip())) {
                    true => Err(std::io::Error::other(Local(name))),
                    false => Ok(found),
                }
            });
            Ok(Box::new(found.await??.into_iter()) as Addrs)
        })
    }
}
#[derive(Debug)]
struct Local(String);
impl std::error::Error for Local {}
impl std::fmt::Display for Local {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Redirects are followed here, by the rules every system has ([`hop`]). The
/// system's proxy (`https_proxy`, `no_proxy` …) takes what may go anywhere but
/// this computer; what is held to public addresses goes there itself, since a
/// proxy would look the name up again, out of sight.
fn client(url: &Url, reach: Reach) -> Result<&'static Client> {
    static CLIENTS: [OnceLock<std::result::Result<Client, String>>; 3] = [const { OnceLock::new() }; 3];
    let here = match url.host() {
        Some(Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    let checked = matches!(reach, Reach::Public | Reach::Media);
    let kind = if checked { 2 } else { usize::from(here) };
    CLIENTS[kind]
        .get_or_init(|| {
            let mut client = Client::builder()
                .user_agent("Powermove")
                .redirect(reqwest::redirect::Policy::none())
                .pool_max_idle_per_host(0);
            if kind > 0 {
                client = client.no_proxy();
            }
            if checked {
                client = client.dns_resolver(Arc::new(Checked));
            }
            client.build().map_err(|e| said(&e))
        })
        .as_ref()
        .map_err(|e| Error::Host(e.clone()))
}

type Cause = dyn std::error::Error + 'static;
fn causes(error: &Cause) -> impl Iterator<Item = &Cause> {
    std::iter::successors(Some(error), |e| e.source())
}
/// The cause at the bottom, which says what happened.
fn said(error: &Cause) -> String {
    let said = causes(error).last().unwrap_or(error).to_string();
    if said.starts_with("failed to lookup address") {
        return "The server could not be found.".into();
    }
    if said.starts_with("invalid peer certificate") {
        return format!("The server’s certificate isn’t trusted ({said}).");
    }
    let refused = |e: &std::io::Error| e.kind() == std::io::ErrorKind::ConnectionRefused;
    match causes(error).filter_map(|e| e.downcast_ref()).any(refused) {
        true => "Could not connect to the server.".into(),
        false => said,
    }
}
fn failed(error: reqwest::Error, url: &Url) -> Error {
    let local = |e: &Cause| {
        let inner = e.downcast_ref::<std::io::Error>().and_then(|e| e.get_ref());
        inner.is_some_and(|e| e.is::<Local>())
    };
    match causes(&error).any(local) {
        true => refused(url.as_str()),
        false => Error::Host(said(&error)),
    }
}

/// A request's bytes, counted as they leave.
struct Outgoing {
    rest: bytes::Bytes,
    moved: Arc<Moved>,
}
impl http_body::Body for Outgoing {
    type Data = bytes::Bytes;
    type Error = std::convert::Infallible;
    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<std::result::Result<http_body::Frame<bytes::Bytes>, Self::Error>>> {
        let piece = self.rest.len().min(PIECE);
        let piece = self.rest.split_to(piece);
        self.moved.sent.fetch_add(piece.len() as u64, Ordering::Relaxed);
        std::task::Poll::Ready((!piece.is_empty()).then(|| Ok(http_body::Frame::data(piece))))
    }
    fn is_end_stream(&self) -> bool {
        self.rest.is_empty()
    }
    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact(self.rest.len() as u64)
    }
}

pub fn start(input: &FetchRequest, reach: Reach, result: Slot, chunks: Option<Sender<Streamed>>) -> Result<Task> {
    let url = Url::parse(&input.url).map_err(|_| Error::Invalid("request URL"))?;
    let method = Method::from_bytes(input.method.as_bytes()).map_err(|_| Error::Invalid("request method"))?;
    let mut headers = HeaderMap::new();
    for (name, value) in &input.headers {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| Error::Invalid("request header"))?;
        // The body's length is its own to say.
        if name != CONTENT_LENGTH {
            headers.insert(name, HeaderValue::from_str(value).map_err(|_| Error::Invalid("request header"))?);
        }
    }
    let moved = Arc::new(Moved::default());
    let sending = Sending {
        url,
        method,
        headers,
        body: input.body.clone().into(),
        limit: input.max_response_bytes,
        // As NSURLSession's: how long nothing may move.
        quiet: input.deadline.saturating_duration_since(std::time::Instant::now()),
        reach,
        moved: moved.clone(),
        chunks,
    };
    let slot = result.clone();
    let work = runtime()?.spawn(async move {
        let outcome = sending.run().await;
        slot.lock().unwrap().get_or_insert(outcome);
    });
    Ok(Task { work: work.abort_handle(), moved, result })
}

struct Sending {
    url: Url,
    method: Method,
    headers: HeaderMap,
    body: bytes::Bytes,
    limit: usize,
    quiet: Duration,
    reach: Reach,
    moved: Arc<Moved>,
    chunks: Option<Sender<Streamed>>,
}
impl Sending {
    async fn run(mut self) -> Result<FetchResponse> {
        let mut hops = 0;
        let mut response = loop {
            let mut request = client(&self.url, self.reach)?
                .request(self.method.clone(), self.url.clone())
                .headers(self.headers.clone());
            if !self.body.is_empty() {
                let body = Outgoing { rest: self.body.clone(), moved: self.moved.clone() };
                request = request.body(reqwest::Body::wrap(body));
            }
            let response = moving(self.quiet, request.send()).await?.map_err(|e| failed(e, &self.url))?;
            let Some(next) = self.next(&response) else { break response };
            hops += 1;
            let (to, reach) = (next.to_string(), self.reach);
            let allowed = tokio::task::spawn_blocking(move || hop(hops, &to, reach));
            allowed.await.map_err(|e| Error::Host(e.to_string()))??;
            self.follow(response.status(), next);
        };
        let status = response.status().as_u16();
        if let Some(chunks) = &self.chunks {
            let _ = chunks.send(Streamed::Status(status));
        }
        // A declared size over the limit stops before any body arrives.
        if response.content_length().is_some_and(|length| length > self.limit as u64) {
            return Err(Error::Quota("response bytes"));
        }
        let (mut body, mut received) = (vec![], 0);
        while let Some(piece) = moving(self.quiet, response.chunk()).await?.map_err(|e| failed(e, &self.url))? {
            received += piece.len();
            if received > self.limit {
                return Err(Error::Quota("response bytes"));
            }
            self.moved.received.store(received as u64, Ordering::Relaxed);
            match &self.chunks {
                // Counted against the limit, never kept.
                Some(chunks) => drop(chunks.send(Streamed::Data(piece.into()))),
                None => body.extend_from_slice(&piece),
            }
        }
        let text = |value: &HeaderValue| String::from_utf8_lossy(value.as_bytes()).into_owned();
        Ok(FetchResponse {
            status,
            url: self.url.into(),
            headers: response.headers().iter().map(|(name, value)| (name.to_string(), text(value))).collect(),
            body,
        })
    }
    /// Where `response` sends the request on to.
    fn next(&self, response: &reqwest::Response) -> Option<Url> {
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return None;
        }
        self.url.join(response.headers().get(LOCATION)?.to_str().ok()?).ok()
    }
    fn follow(&mut self, status: StatusCode, next: Url) {
        let reads = match status {
            StatusCode::SEE_OTHER => self.method != Method::HEAD,
            StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND => self.method == Method::POST,
            _ => false,
        };
        if reads {
            self.method = Method::GET;
            self.body = Default::default();
            self.headers.remove(reqwest::header::CONTENT_TYPE);
        }
        if !same_origin(self.url.as_str(), next.as_str()) {
            for name in [AUTHORIZATION, COOKIE, PROXY_AUTHORIZATION] {
                self.headers.remove(name);
            }
        }
        self.moved.sent.store(0, Ordering::Relaxed);
        self.url = next;
    }
}
async fn moving<T>(quiet: Duration, work: impl Future<Output = T>) -> Result<T> {
    let late = |_| Error::Host("Request timed out".into());
    tokio::time::timeout(quiet, work).await.map_err(late)
}
