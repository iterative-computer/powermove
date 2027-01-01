//! The system HTTP stack for extension `fetch` and Store downloads. Starting a
//! request only enqueues it; a worker polls or waits, AppKit never does.
//!
//! The host process has no sandbox, so a Store extension's fetch is held to the
//! shipped connect policy (HTTPS only) and may not reach this Mac or its network.
//! Trusted extensions and agents keep full freedom. A hostname is resolved and
//! checked at the request and at every redirect. Where the request is ours to
//! connect (Linux) it goes to just the addresses that were checked; on the Mac a
//! name that changes its answer between that check and NSURLSession's own lookup
//! is not caught.
use pm_runtime_v8::{Cancellation, Error, FetchRequest, FetchResponse, HostRequest, Result};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use url::{Host, Url};

const MAX_REDIRECTS: usize = 8;

/// Who a request is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reach {
    /// Trusted code and the app's own downloads.
    Open,
    /// Confined code: public HTTPS hosts only, also across redirects.
    Public,
    /// `assets.importUrl`, as the shipped app downloads media: public HTTPS
    /// only, across at most five redirects, without credentials.
    Media,
    /// The app's reads of one service (the Store): that origin only, at the
    /// request and before every redirect hop, so a foreign hop is never
    /// contacted and a scheme downgrade is refused.
    Origin(&'static str),
}
/// Media downloads follow at most this many redirects.
const MEDIA_REDIRECTS: usize = 5;

fn local_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || a == 0
        || (a == 100 && (64..128).contains(&b))
        || (a == 198 && (b == 18 || b == 19))
}
/// The IPv4 address `ip` carries, which is where it leads: mapped (`::ffff:`),
/// compatible (`::`), behind a translator (64:ff9b::, 64:ff9b:1::), 6to4.
fn inner_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let v4 = |high: u16, low: u16| Ipv4Addr::from((u32::from(high) << 16) | u32::from(low));
    match ip.segments() {
        [0, 0, 0, 0, 0, 0 | 0xffff, high, low]
        | [0x64, 0xff9b, 0, 0, 0, 0, high, low]
        | [0x64, 0xff9b, 1, _, _, _, high, low]
        | [0x2002, high, low, ..] => Some(v4(high, low)),
        _ => None,
    }
}
fn local_v6(ip: Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || first & 0xfe00 == 0xfc00
        || first & 0xffc0 == 0xfe80
        || first & 0xffc0 == 0xfec0
        || inner_v4(ip).is_some_and(local_v4)
}
fn local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => local_v4(ip),
        IpAddr::V6(ip) => local_v6(ip),
    }
}
/// A name's addresses, as the system finds them. It blocks.
fn addresses(name: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
    #[cfg(test)]
    if let Some(answer) = tests::answer(name) {
        return Ok(vec![SocketAddr::new(answer, port)]);
    }
    Ok((name, port).to_socket_addrs()?.collect())
}
fn refused(what: &str) -> Error {
    Error::Host(format!("Extensions cannot reach {what}"))
}
/// Worker-only: a hostname is looked up here.
fn admit(url: &str, reach: Reach) -> Result<()> {
    if reach == Reach::Open {
        return Ok(());
    }
    if let Reach::Origin(origin) = reach {
        let origin = Url::parse(origin).map_err(|_| Error::Invalid("origin"))?;
        return match Url::parse(url) {
            Ok(url) if url.origin() == origin.origin() => Ok(()),
            _ => Err(Error::Host(format!(
                "A request to {} was sent elsewhere",
                origin.origin().ascii_serialization()
            ))),
        };
    }
    let refused = || refused(url);
    let parsed = Url::parse(url).map_err(|_| Error::Invalid("request URL"))?;
    if parsed.scheme() != "https" {
        return Err(refused());
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    match parsed.host().ok_or_else(refused)? {
        Host::Ipv4(ip) if local_v4(ip) => Err(refused()),
        Host::Ipv6(ip) if local_v6(ip) => Err(refused()),
        Host::Ipv4(_) | Host::Ipv6(_) => Ok(()),
        Host::Domain(name) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            if name == "localhost" || name.ends_with(".localhost") || name.ends_with(".local") {
                return Err(refused());
            }
            // An unresolvable name fails in the system stack with its own message.
            if addresses(&name, port).is_ok_and(|found| found.iter().any(|a| local(a.ip()))) {
                return Err(refused());
            }
            Ok(())
        }
    }
}

/// Whether a redirect may go on to `next`, its `count`th hop: each hop is held
/// to the request's own rules before it is contacted.
fn hop(count: usize, next: &str, reach: Reach) -> Result<()> {
    let limit = if reach == Reach::Media {
        MEDIA_REDIRECTS
    } else {
        MAX_REDIRECTS
    };
    if count > limit {
        return Err(Error::Host("Too many redirects".into()));
    }
    admit(next, reach)
}

/// Credentials set for one origin never follow a redirect to another.
fn same_origin(a: &str, b: &str) -> bool {
    match (Url::parse(a), Url::parse(b)) {
        (Ok(a), Ok(b)) => a.origin() == b.origin(),
        _ => false,
    }
}

type Slot = Arc<Mutex<Option<Result<FetchResponse>>>>;

#[cfg(not(target_os = "macos"))]
#[path = "net_linux.rs"]
mod system;
#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use block2::DynBlock;
    use objc2::{
        AnyThread, DefinedClass, define_class, msg_send,
        rc::Retained,
        runtime::{AnyObject, NSObject, ProtocolObject},
    };
    use objc2_foundation::{
        NSData, NSError, NSHTTPURLResponse, NSMutableCopying, NSMutableURLRequest,
        NSObjectProtocol, NSOperationQueue, NSString, NSTimeInterval, NSURL, NSURLRequest,
        NSURLResponse, NSURLSession, NSURLSessionConfiguration, NSURLSessionDataDelegate,
        NSURLSessionDataTask, NSURLSessionDelegate, NSURLSessionResponseDisposition,
        NSURLSessionTask, NSURLSessionTaskDelegate,
    };

    pub struct Task(Retained<NSURLSessionDataTask>);
    // SAFETY: NSURLSessionTask is documented thread-safe for resume and cancel.
    unsafe impl Send for Task {}
    impl Task {
        pub fn cancel(&self) {
            self.0.cancel();
        }
        /// Body bytes sent and received so far.
        pub fn moved(&self) -> (u64, u64) {
            let count = |n: i64| n.max(0) as u64;
            (
                count(self.0.countOfBytesSent()),
                count(self.0.countOfBytesReceived()),
            )
        }
    }

    struct Delivery {
        limit: usize,
        reach: Reach,
        body: Mutex<Vec<u8>>,
        /// Why the task was cancelled from in here, ahead of its generic error.
        failure: Mutex<Option<Error>>,
        redirects: Mutex<usize>,
        fallback: String,
        result: Slot,
        /// Streamed requests: the status, then body bytes as they arrive.
        chunks: Option<std::sync::mpsc::Sender<Streamed>>,
        streamed: Mutex<usize>,
    }
    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "PMCompatFetchDelegate"]
        #[ivars = Delivery]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}
        unsafe impl NSURLSessionDelegate for Delegate {}
        unsafe impl NSURLSessionTaskDelegate for Delegate {
            #[unsafe(method(URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:))]
            unsafe fn redirected(
                &self,
                _: &NSURLSession,
                task: &NSURLSessionTask,
                _: &NSHTTPURLResponse,
                request: &NSURLRequest,
                done: &DynBlock<dyn Fn(*mut NSURLRequest)>,
            ) {
                let next = request.URL().and_then(|url| url.absoluteString());
                let next = next.map(|url| url.to_string()).unwrap_or_default();
                let delivery = self.ivars();
                let mut count = delivery.redirects.lock().unwrap();
                *count += 1;
                let allowed = hop(*count, &next, delivery.reach);
                drop(count);
                if let Err(error) = allowed {
                    *delivery.failure.lock().unwrap() = Some(error);
                    task.cancel();
                    done.call((std::ptr::null_mut(),));
                    return;
                }
                let previous = task
                    .currentRequest()
                    .and_then(|r| r.URL())
                    .and_then(|url| url.absoluteString())
                    .map(|url| url.to_string())
                    .unwrap_or_default();
                let next_request = request.mutableCopy();
                if !same_origin(&previous, &next) {
                    for name in ["Authorization", "Cookie", "Proxy-Authorization"] {
                        next_request.setValue_forHTTPHeaderField(None, &NSString::from_str(name));
                    }
                }
                done.call((Retained::as_ptr(&next_request) as *mut NSURLRequest,));
            }

            #[unsafe(method(URLSession:task:didCompleteWithError:))]
            fn completed(
                &self,
                session: &NSURLSession,
                task: &NSURLSessionTask,
                error: Option<&NSError>,
            ) {
                let delivery = self.ivars();
                let outcome = match (delivery.failure.lock().unwrap().take(), error) {
                    (Some(failure), _) => Err(failure),
                    (None, Some(error)) => {
                        Err(Error::Host(error.localizedDescription().to_string()))
                    }
                    (None, None) => {
                        let body = std::mem::take(&mut *delivery.body.lock().unwrap());
                        let response = task.response();
                        Ok(response_of(response.as_deref(), &delivery.fallback, body))
                    }
                };
                *delivery.result.lock().unwrap() = Some(outcome);
                session.finishTasksAndInvalidate();
            }
        }
        unsafe impl NSURLSessionDataDelegate for Delegate {
            #[unsafe(method(URLSession:dataTask:didReceiveResponse:completionHandler:))]
            unsafe fn responded(
                &self,
                _: &NSURLSession,
                task: &NSURLSessionDataTask,
                response: &NSURLResponse,
                done: &DynBlock<dyn Fn(NSURLSessionResponseDisposition)>,
            ) {
                // A declared size over the limit stops before any body arrives.
                let delivery = self.ivars();
                if let Some(chunks) = &delivery.chunks {
                    let object: &AnyObject = response.as_ref();
                    let status = object
                        .downcast_ref::<NSHTTPURLResponse>()
                        .map_or(200, |http| http.statusCode() as u16);
                    let _ = chunks.send(Streamed::Status(status));
                }
                if response.expectedContentLength() > delivery.limit as i64 {
                    *delivery.failure.lock().unwrap() = Some(Error::Quota("response bytes"));
                    task.cancel();
                    done.call((NSURLSessionResponseDisposition::Cancel,));
                } else {
                    done.call((NSURLSessionResponseDisposition::Allow,));
                }
            }

            #[unsafe(method(URLSession:dataTask:didReceiveData:))]
            fn received(&self, _: &NSURLSession, task: &NSURLSessionDataTask, data: &NSData) {
                let delivery = self.ivars();
                let mut body = delivery.body.lock().unwrap();
                let mut streamed = delivery.streamed.lock().unwrap();
                *streamed = streamed.saturating_add(data.len());
                if body.len().saturating_add(data.len()) > delivery.limit
                    || *streamed > delivery.limit
                {
                    body.clear();
                    *delivery.failure.lock().unwrap() = Some(Error::Quota("response bytes"));
                    task.cancel();
                } else if let Some(chunks) = &delivery.chunks {
                    // Counted against the limit, never kept.
                    let _ = chunks.send(Streamed::Data(data.to_vec()));
                } else {
                    body.extend_from_slice(&data.to_vec());
                }
            }
        }
    );

    fn response_of(
        response: Option<&NSURLResponse>,
        fallback: &str,
        body: Vec<u8>,
    ) -> FetchResponse {
        let http = response.and_then(|r| {
            let object: &AnyObject = r.as_ref();
            object.downcast_ref::<NSHTTPURLResponse>()
        });
        let Some(http) = http else {
            return FetchResponse {
                status: 200,
                url: fallback.to_owned(),
                headers: vec![],
                body,
            };
        };
        let fields = http.allHeaderFields();
        let mut headers = vec![];
        for key in fields.allKeys() {
            if let Some(value) = fields.objectForKey(&*key) {
                let name = key.downcast_ref::<NSString>().map(|s| s.to_string());
                let value = value.downcast_ref::<NSString>().map(|s| s.to_string());
                if let (Some(name), Some(value)) = (name, value) {
                    headers.push((name, value));
                }
            }
        }
        FetchResponse {
            status: http.statusCode() as u16,
            url: http
                .URL()
                .and_then(|u| u.absoluteString())
                .map_or(fallback.to_owned(), |u| u.to_string()),
            headers,
            body,
        }
    }

    /// Nowhere to keep or find cookies, cached bodies or credentials.
    pub fn forgetful() -> Retained<NSURLSessionConfiguration> {
        let configuration = NSURLSessionConfiguration::ephemeralSessionConfiguration();
        configuration.setHTTPCookieStorage(None);
        configuration.setURLCredentialStorage(None);
        configuration.setURLCache(None);
        configuration.setHTTPShouldSetCookies(false);
        configuration
    }
    /// One session per request. It is invalidated when its task completes.
    pub fn start(
        input: &FetchRequest,
        reach: Reach,
        result: Slot,
        chunks: Option<std::sync::mpsc::Sender<Streamed>>,
    ) -> Result<Task> {
        let url = NSURL::URLWithString(&NSString::from_str(&input.url))
            .ok_or(Error::Invalid("request URL"))?;
        let request = NSMutableURLRequest::requestWithURL(&url);
        request.setHTTPMethod(&NSString::from_str(&input.method));
        let timeout = input
            .deadline
            .saturating_duration_since(std::time::Instant::now());
        request.setTimeoutInterval(timeout.as_secs_f64() as NSTimeInterval);
        for (name, value) in &input.headers {
            request.setValue_forHTTPHeaderField(
                Some(&NSString::from_str(value)),
                &NSString::from_str(name),
            );
        }
        if !input.body.is_empty() {
            request.setHTTPBody(Some(&NSData::with_bytes(&input.body)));
        }
        let delegate: Retained<Delegate> = {
            let this = Delegate::alloc().set_ivars(Delivery {
                limit: input.max_response_bytes,
                reach,
                body: Mutex::default(),
                failure: Mutex::default(),
                redirects: Mutex::default(),
                fallback: input.url.clone(),
                result,
                chunks,
                streamed: Mutex::default(),
            });
            // SAFETY: NSObject's designated initializer on a freshly allocated object.
            unsafe { msg_send![super(this), init] }
        };
        // SAFETY: the session retains its delegate until invalidated, and Delegate
        // only touches its own locked state, from the session's serial queue.
        let session = unsafe {
            NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
                &forgetful(),
                Some(ProtocolObject::from_ref(&*delegate)),
                None::<&NSOperationQueue>,
            )
        };
        let task = session.dataTaskWithRequest(&request);
        task.resume();
        Ok(Task(task))
    }
}

#[cfg(target_os = "macos")]
pub(crate) use system::forgetful;
#[cfg(not(target_os = "macos"))]
pub(crate) use system::{line, runtime};

struct Http {
    result: Slot,
    task: Arc<Mutex<Option<system::Task>>>,
    cancelled: Arc<AtomicBool>,
}
impl HostRequest for Http {
    fn poll(&mut self) -> Option<Result<FetchResponse>> {
        self.result.lock().unwrap().take()
    }
    fn cancel(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(task) = &*self.task.lock().unwrap() {
            task.cancel();
        }
    }
}

/// Starts `request` and returns at once. The body stops at the caller's limit
/// while it arrives; it is never buffered past it.
pub fn fetch(request: FetchRequest, reach: Reach, _: Cancellation) -> Result<Box<dyn HostRequest>> {
    Ok(Box::new(begin(request, reach, None)))
}
/// What a streamed request delivers before it completes.
#[derive(Debug)]
pub enum Streamed {
    Status(u16),
    Data(Vec<u8>),
}
/// Starts `request`, sending its status and then its body bytes to `chunks`
/// as they arrive (nothing is buffered); polling settles it with an empty body.
pub fn stream(
    request: FetchRequest,
    reach: Reach,
    chunks: std::sync::mpsc::Sender<Streamed>,
) -> Result<Box<dyn HostRequest>> {
    Ok(Box::new(begin(request, reach, Some(chunks))))
}
fn begin(
    request: FetchRequest,
    reach: Reach,
    chunks: Option<std::sync::mpsc::Sender<Streamed>>,
) -> Http {
    let http = Http {
        result: Arc::default(),
        task: Arc::default(),
        cancelled: Arc::default(),
    };
    let (result, task, cancelled) = (
        http.result.clone(),
        http.task.clone(),
        http.cancelled.clone(),
    );
    // Name resolution blocks, and the caller may be serving other requests.
    std::thread::spawn(move || {
        let started = admit(&request.url, reach)
            .and_then(|()| system::start(&request, reach, result.clone(), chunks));
        match started {
            Ok(started) => {
                let mut slot = task.lock().unwrap();
                if cancelled.load(Ordering::Acquire) {
                    started.cancel();
                }
                *slot = Some(started);
            }
            Err(error) => *result.lock().unwrap() = Some(Err(error)),
        }
    });
    http
}

/// Worker-only: the whole response, or the first failure.
pub fn get(url: &str, max_bytes: usize, seconds: u64) -> Result<FetchResponse> {
    request(url, max_bytes, seconds, Reach::Open)
}
/// Worker-only: a read that may not leave `origin`, even by redirect.
pub fn get_within(
    origin: &'static str,
    url: &str,
    max_bytes: usize,
    seconds: u64,
) -> Result<FetchResponse> {
    request(url, max_bytes, seconds, Reach::Origin(origin))
}
/// Worker-only: `assets.importUrl`'s download (`Reach::Media`).
pub fn download(url: &str, max_bytes: usize, seconds: u64) -> Result<FetchResponse> {
    request(url, max_bytes, seconds, Reach::Media)
}
fn request(url: &str, max_bytes: usize, seconds: u64, reach: Reach) -> Result<FetchResponse> {
    send(
        FetchRequest {
            url: url.to_owned(),
            method: "GET".into(),
            headers: vec![],
            body: vec![],
            max_response_bytes: max_bytes,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(seconds),
        },
        reach,
    )
}
/// Worker-only: any method, headers and body, waited for until its deadline.
pub fn send(request: FetchRequest, reach: Reach) -> Result<FetchResponse> {
    send_watched(request, reach, &mut |_, _| true)
}
/// [`send`], telling `watch` the bytes sent and received so far while it
/// waits; it stops ([`Error::Terminated`]) once `watch` says false.
pub fn send_watched(
    request: FetchRequest,
    reach: Reach,
    watch: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<FetchResponse> {
    let deadline = request.deadline;
    let mut request = begin(request, reach, None);
    loop {
        if let Some(result) = request.poll() {
            return result;
        }
        let (sent, received) = request
            .task
            .lock()
            .unwrap()
            .as_ref()
            .map_or((0, 0), system::Task::moved);
        if !watch(sent, received) {
            request.cancel();
            return Err(Error::Terminated);
        }
        if std::time::Instant::now() >= deadline {
            request.cancel();
            return Err(Error::Host("Request timed out".into()));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    /// What a name answers, one look-up after another (the last one stays).
    static ANSWERS: Mutex<Vec<(&str, Vec<IpAddr>)>> = Mutex::new(vec![]);
    pub(super) fn answer(name: &str) -> Option<IpAddr> {
        let mut answers = ANSWERS.lock().unwrap();
        let (_, left) = answers.iter_mut().find(|(of, _)| *of == name)?;
        Some(if left.len() > 1 { left.remove(0) } else { left[0] })
    }
    fn serve(replies: Vec<Vec<u8>>) -> (u16, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut seen = vec![];
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buffer = [0; 2048];
                let read = stream.read(&mut buffer).unwrap_or(0);
                seen.push(String::from_utf8_lossy(&buffer[..read]).into_owned());
                let _ = stream.write_all(&reply);
            }
            seen
        });
        (port, server)
    }
    #[test]
    fn the_system_stack_returns_status_headers_and_body_and_enforces_the_limit() {
        let reply = b"HTTP/1.1 201 Created\r\nX-Synthetic: yes\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_vec();
        let (port, server) = serve(vec![reply.clone(), reply]);
        let url = format!("http://127.0.0.1:{port}/synthetic");
        let reply = get(&url, 1024, 10).unwrap();
        assert_eq!((reply.status, &reply.body[..]), (201, &b"hello"[..]));
        assert!(
            reply
                .headers
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("X-Synthetic") && v == "yes")
        );
        assert!(matches!(
            get(&url, 2, 10),
            Err(Error::Quota("response bytes"))
        ));
        server.join().unwrap();
    }
    #[test]
    fn a_body_without_a_declared_size_stops_at_the_limit_while_it_arrives() {
        let mut reply =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
        for _ in 0..64 {
            reply.extend_from_slice(b"1000\r\n");
            reply.extend_from_slice(&[b'x'; 4096]);
            reply.extend_from_slice(b"\r\n");
        }
        reply.extend_from_slice(b"0\r\n\r\n");
        let (port, server) = serve(vec![reply]);
        let url = format!("http://127.0.0.1:{port}/chunked");
        assert!(matches!(
            get(&url, 8192, 10),
            Err(Error::Quota("response bytes"))
        ));
        server.join().unwrap();
    }
    #[test]
    fn a_redirect_drops_credentials_across_origins() {
        let (target, target_server) = serve(vec![
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        ]);
        let redirect = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{target}/end\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let (port, server) = serve(vec![redirect.into_bytes()]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut request = fetch(
            FetchRequest {
                url: format!("http://127.0.0.1:{port}/start"),
                method: "GET".into(),
                headers: vec![("Authorization".into(), "Bearer synthetic".into())],
                body: vec![],
                max_response_bytes: 1024,
                deadline,
            },
            Reach::Open,
            Cancellation::default(),
        )
        .unwrap();
        let reply = loop {
            if let Some(result) = request.poll() {
                break result.unwrap();
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(reply.body, b"ok");
        assert!(server.join().unwrap()[0].contains("Bearer synthetic"));
        assert!(!target_server.join().unwrap()[0].contains("Bearer synthetic"));
    }
    fn leak(s: String) -> &'static str {
        Box::leak(s.into_boxed_str())
    }
    #[test]
    fn origin_reads_follow_redirects_only_within_the_origin() {
        // A hop to another origin is refused before it is contacted.
        let (foreign, foreign_server) = serve(vec![]);
        let redirect = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{foreign}/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let (port, server) = serve(vec![redirect.into_bytes()]);
        let origin = leak(format!("http://127.0.0.1:{port}"));
        let refused = get_within(origin, &format!("{origin}/v1/store/a"), 1024, 10);
        assert!(
            matches!(&refused, Err(Error::Host(m)) if m.contains("sent elsewhere")),
            "{refused:?}"
        );
        server.join().unwrap();
        drop(foreign_server);
        // A chain that stays on the origin is followed.
        let (port, server) = serve(vec![
            b"HTTP/1.1 302 Found\r\nLocation: /v1/store/b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        ]);
        let origin = leak(format!("http://127.0.0.1:{port}"));
        let reply = get_within(origin, &format!("{origin}/v1/store/a"), 1024, 10).unwrap();
        assert_eq!(reply.body, b"ok");
        server.join().unwrap();
        // A start elsewhere, or the same host on another scheme or port, is refused.
        let store = "https://store.example";
        for url in [
            "http://store.example/v1/store/a",
            "https://store.example:8443/v1/store/a",
            "https://other.example/v1/store/a",
            "https://store.example.evil/v1/store/a",
        ] {
            assert!(admit(url, Reach::Origin(store)).is_err(), "{url}");
        }
        assert!(admit("https://store.example/v1/store/a", Reach::Origin(store)).is_ok());
    }
    #[test]
    fn confined_requests_stay_on_public_https() {
        for url in [
            "http://example.com/",
            "file:///etc/hosts",
            "https://localhost/",
            "https://printer.local/",
            "https://127.0.0.1:8443/",
            "https://[::1]/",
            "https://[::ffff:10.0.0.1]/",
            "https://10.0.0.1/",
            "https://172.16.0.1/",
            "https://192.168.1.1/",
            "https://169.254.169.254/latest/meta-data",
            "https://100.64.0.1/",
            "https://[fd00::1]/",
            "https://[fe80::1]/",
            "https://[::127.0.0.1]/",
            "https://[64:ff9b::10.0.0.1]/",
            "https://[64:ff9b:1::192.168.1.1]/",
            "https://[2002:a9fe:a9fe::1]/",
        ] {
            assert!(admit(url, Reach::Public).is_err(), "{url}");
        }
        for url in [
            "https://93.184.216.34/",
            "https://[2606:2800:220::1]/",
            "https://[64:ff9b::93.184.216.34]/",
            "https://[2002:5db8:d822::1]/",
        ] {
            assert!(admit(url, Reach::Public).is_ok(), "{url}");
        }
        assert!(admit("http://127.0.0.1/", Reach::Open).is_ok());
    }
    /// A public start that redirects into this Mac or its network is refused
    /// at that hop, before the hop is contacted.
    #[test]
    fn a_confined_redirect_into_a_local_address_is_refused() {
        for next in [
            "https://127.0.0.1/admin",
            "https://localhost:8443/",
            "https://10.0.0.1/",
            "https://192.168.1.20/printer",
            "https://169.254.169.254/latest/meta-data",
            "http://93.184.216.34/",
        ] {
            let refused = hop(1, next, Reach::Public);
            assert!(
                matches!(&refused, Err(Error::Host(m)) if m.contains("Extensions cannot reach")),
                "{next}: {refused:?}"
            );
        }
        hop(1, "https://93.184.216.34/next", Reach::Public).unwrap();
        assert!(hop(MAX_REDIRECTS + 1, "https://93.184.216.34/", Reach::Public).is_err());
        // Trusted code follows a redirect anywhere.
        hop(1, "http://127.0.0.1/", Reach::Open).unwrap();
    }
    /// A confined request to this Mac or a private address fails before it
    /// connects; the same request from trusted code goes through.
    #[test]
    fn a_confined_request_to_a_local_address_never_connects() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let request = |url: String| FetchRequest {
            url,
            method: "GET".into(),
            headers: vec![],
            body: vec![],
            max_response_bytes: 1024,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(10),
        };
        for url in [
            format!("https://127.0.0.1:{port}/"),
            format!("http://127.0.0.1:{port}/"),
            format!("https://localhost:{port}/"),
            "https://10.255.255.1/".to_owned(),
            "https://192.168.0.1/".to_owned(),
        ] {
            let refused = send(request(url.clone()), Reach::Public);
            assert!(
                matches!(&refused, Err(Error::Host(m)) if m.contains("Extensions cannot reach")),
                "{url}: {refused:?}"
            );
        }
        assert!(listener.accept().is_err(), "a refused request connected");
        let (port, server) = serve(vec![
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        ]);
        let reply = send(request(format!("http://127.0.0.1:{port}/")), Reach::Open).unwrap();
        assert_eq!(reply.body, b"ok");
        server.join().unwrap();
    }

    /// A name that answers with a public address when it is checked and with
    /// this computer when it is connected to. (The Mac connects by itself.)
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_name_that_changes_its_answer_never_connects() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let public: IpAddr = "93.184.216.34".parse().unwrap();
        for (name, then) in [
            ("turns.example", "127.0.0.1"),
            ("mapped.example", "::ffff:127.0.0.1"),
            ("turns.media.example", "127.0.0.1"),
        ] {
            ANSWERS.lock().unwrap().push((name, vec![public, then.parse().unwrap()]));
            let reach = if name.contains("media") { Reach::Media } else { Reach::Public };
            let refused = request(&format!("https://{name}:{port}/"), 1024, 10, reach);
            assert!(
                matches!(&refused, Err(Error::Host(m)) if m.contains("Extensions cannot reach")),
                "{name}: {refused:?}"
            );
        }
        assert!(listener.accept().is_err(), "a refused request connected");
        // So at a redirect's hop, and for a mapped address the first time.
        ANSWERS.lock().unwrap().push(("hop.example", vec!["::ffff:10.0.0.1".parse().unwrap()]));
        assert!(hop(1, "https://hop.example/", Reach::Public).is_err());
    }
    /// A small packed body that unpacks past the limit stops there.
    #[test]
    fn a_packed_body_is_read_and_counted_unpacked() {
        let packed = |bytes: &[u8]| {
            let mut out = flate2::write::GzEncoder::new(vec![], flate2::Compression::best());
            out.write_all(bytes).unwrap();
            let body = out.finish().unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            [head.into_bytes(), body].concat()
        };
        let (port, server) = serve(vec![packed(b"hello"), packed(&[b'x'; 1 << 20])]);
        let url = format!("http://127.0.0.1:{port}/packed");
        assert_eq!(get(&url, 8192, 10).unwrap().body, b"hello");
        assert!(matches!(get(&url, 8192, 10), Err(Error::Quota("response bytes"))));
        server.join().unwrap();
    }
    /// A server's cookie is not sent back, and a form's answer that redirects
    /// is read without the form.
    #[test]
    fn nothing_is_kept_between_requests() {
        let (port, server) = serve(vec![
            b"HTTP/1.1 302 Found\r\nSet-Cookie: seen=1\r\nLocation: /end\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        ]);
        let (mut most, body) = (0, vec![b'x'; 300]);
        let form = FetchRequest {
            url: format!("http://127.0.0.1:{port}/form"),
            method: "POST".into(),
            headers: vec![("Content-Type".into(), "text/plain".into())],
            body,
            max_response_bytes: 1024,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(10),
        };
        let reply = send_watched(form, Reach::Open, &mut |sent, _| {
            most = most.max(sent);
            true
        });
        assert!(reply.unwrap().url.ends_with("/end"));
        assert!(most <= 300, "{most}");
        get(&format!("http://127.0.0.1:{port}/again"), 1024, 10).unwrap();
        let seen = server.join().unwrap();
        assert!(seen[0].starts_with("POST /form") && seen[1].starts_with("GET /end"), "{seen:?}");
        assert!(seen.iter().all(|s| !s.to_lowercase().contains("cookie:")), "{seen:?}");
    }
}
