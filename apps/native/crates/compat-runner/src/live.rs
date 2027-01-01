//! The line on which the cloud says that something changed. It only hints at
//! what: whoever hears it looks, as they would by themselves. One per app, on
//! a thread of its own for as long as someone is signed in, over the system's
//! network like every other call. Nothing is sent on it but pings.
use pm_agents::inference::PowermoveAccount;
use serde_json::Value;
use std::{
    hash::{BuildHasher as _, Hasher as _},
    sync::{
        Arc,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Heard {
    /// The line is there, or was tried after a sleep or on another network:
    /// anything may have changed before.
    Open,
    /// It isn't there any more, and is tried again.
    Lost,
    /// The cloud ended the sign-in. It isn't tried again.
    SignedOut,
    Project(String),
    Workspace(String),
    /// A link to a watcher's video: a note on it, or how it stands.
    Review(String),
    /// Something of the person's own: their invites, notices, workspaces.
    You,
}
impl Heard {
    fn read(said: &str) -> Option<Self> {
        let said: Value = serde_json::from_str(said).ok()?;
        let id = |key: &str| said[key].as_str().map(str::to_owned);
        let you = || (said["you"] == true).then_some(Self::You);
        id("project").map(Self::Project).or_else(|| id("workspace").map(Self::Workspace)).or_else(|| id("review").map(Self::Review)).or_else(you)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Waits {
    /// Between pings.
    pub ping: Duration,
    /// For an answer to one, and for the line to open.
    pub answer: Duration,
    /// Before the first new try; then it doubles.
    pub again: Duration,
    /// The longest, also for a cloud that has no such line yet.
    pub longest: Duration,
}
impl Default for Waits {
    fn default() -> Self {
        Self {
            ping: Duration::from_secs(30),
            answer: Duration::from_secs(10),
            again: Duration::from_secs(1),
            longest: Duration::from_secs(15 * 60),
        }
    }
}

enum Event {
    /// Of the `n`th socket.
    Of(usize, Said),
    /// See [`Line::moved`].
    Moved(bool),
    End,
}
enum Said {
    Open,
    Text(String),
    Pong,
    Closed(i64),
    /// It broke, or something else answered: with what status, and how many
    /// seconds to wait.
    Over(Option<u16>, Option<u64>),
}
/// What became of one socket.
#[derive(Debug, PartialEq)]
enum Over {
    /// After it was open for this long, if it was.
    Lost(Option<Duration>),
    /// There is none for so long.
    None(Duration),
    SignedOut,
    End,
}

/// Ends when dropped.
pub struct Line(Sender<Event>);
impl Line {
    /// Keeps a line to `origin` for whom `account` has signed in. `heard` is
    /// called on its thread.
    pub fn keep(
        origin: &'static str,
        account: Arc<dyn PowermoveAccount>,
        version: &str,
        waits: Waits,
        heard: impl Fn(Heard) + Send + 'static,
    ) -> std::io::Result<Self> {
        let (tx, rx) = channel();
        let keeper = Keeper { origin, account, client: format!("desktop/{version}"), waits, heard, tx: tx.clone(), rx };
        std::thread::Builder::new().name("pm-live".into()).spawn(move || keeper.run())?;
        Ok(Self(tx))
    }
    /// The Mac slept or its network changed: whether the line is still there
    /// shows only when it is tried. One that answers has missed nothing; after
    /// a time without network (`away`), what looked meanwhile may have.
    pub fn moved(&self, away: bool) {
        let _ = self.0.send(Event::Moved(away));
    }
}
impl Drop for Line {
    fn drop(&mut self) {
        let _ = self.0.send(Event::End);
    }
}

struct Keeper<F> {
    origin: &'static str,
    account: Arc<dyn PowermoveAccount>,
    client: String,
    waits: Waits,
    heard: F,
    tx: Sender<Event>,
    rx: Receiver<Event>,
}
impl<F: Fn(Heard)> Keeper<F> {
    fn run(self) {
        let mut failed = 0;
        for n in 0.. {
            let address = format!("ws{}/v1/live", self.origin.trim_end_matches('/').trim_start_matches("http"));
            let tx = self.tx.clone();
            let said = move |said| drop(tx.send(Event::Of(n, said)));
            // A session for elsewhere is never sent here.
            let session = self.account.session().filter(|session| session.origin == self.origin);
            let socket = session.and_then(|session| {
                let bearer = format!("Bearer {}", session.token);
                system::Socket::open(&address, &[("X-Powermove-Client", &self.client), ("Authorization", &bearer)], said)
            });
            let over = socket.map_or(Over::Lost(None), |socket| self.listen(n, &socket));
            let rest = match over {
                Over::End => return,
                Over::SignedOut => return (self.heard)(Heard::SignedOut),
                Over::None(wait) => wait.min(self.waits.longest).mul_f64(2. - some()),
                Over::Lost(open) => {
                    if open.is_some() {
                        (self.heard)(Heard::Lost);
                    }
                    // One that never lasts is waited for as if it never came.
                    let lasted = open.is_some_and(|open| open > self.waits.ping);
                    failed = if lasted { 0 } else { failed + 1 };
                    let rest = self.waits.again * 2_u32.pow(failed.min(16));
                    rest.min(self.waits.longest).mul_f64(some())
                }
            };
            let until = Instant::now() + rest;
            loop {
                match self.rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                    Ok(Event::End) | Err(RecvTimeoutError::Disconnected) => return,
                    Ok(Event::Of(..)) => {}
                    Ok(Event::Moved(_)) => {
                        failed = 0;
                        break;
                    }
                    Err(RecvTimeoutError::Timeout) => break,
                }
            }
        }
    }
    fn listen(&self, n: usize, socket: &system::Socket) -> Over {
        let mut open: Option<Instant> = None;
        // Until when it has to answer, and whether that is news (`moved`).
        let mut asked = Some(Instant::now() + self.waits.answer);
        let mut moved = false;
        loop {
            let wait = asked.map_or(self.waits.ping, |until| until.saturating_duration_since(Instant::now()));
            let said = match self.rx.recv_timeout(wait) {
                Ok(Event::Of(of, said)) if of == n => said,
                Ok(Event::Of(..)) => continue,
                Ok(Event::Moved(away)) => {
                    if open.is_some() {
                        moved |= away;
                        asked = Some(Instant::now() + self.waits.answer / 2);
                        socket.ping();
                    }
                    continue;
                }
                Ok(Event::End) | Err(RecvTimeoutError::Disconnected) => return Over::End,
                Err(RecvTimeoutError::Timeout) if asked.is_some() => return Over::Lost(open.map(|at| at.elapsed())),
                Err(RecvTimeoutError::Timeout) => {
                    asked = Some(Instant::now() + self.waits.answer);
                    socket.ping();
                    continue;
                }
            };
            match said {
                Said::Open => {
                    (open, asked) = (Some(Instant::now()), None);
                    (self.heard)(Heard::Open);
                }
                Said::Pong => {
                    asked = None;
                    if std::mem::take(&mut moved) {
                        (self.heard)(Heard::Open);
                    }
                }
                Said::Text(text) => {
                    if let Some(heard) = Heard::read(&text) {
                        (self.heard)(heard);
                    }
                }
                Said::Closed(4401) | Said::Over(Some(401), _) => return Over::SignedOut,
                // This cloud has no such line yet.
                Said::Over(Some(404), _) => return Over::None(self.waits.longest),
                Said::Over(_, Some(seconds)) => return Over::None(Duration::from_secs(seconds)),
                Said::Closed(_) | Said::Over(..) => return Over::Lost(open.map(|at| at.elapsed())),
            }
        }
    }
}
/// Something from a half to one: not every Mac comes back at once.
fn some() -> f64 {
    let any = std::hash::RandomState::new().build_hasher().finish();
    0.5 + (any % 1000) as f64 / 2000.
}

#[cfg(target_os = "macos")]
mod system {
    use super::Said;
    use block2::{DynBlock, RcBlock};
    use objc2::{
        AnyThread, DefinedClass, define_class, msg_send,
        rc::Retained,
        runtime::{AnyObject, NSObject, ProtocolObject},
    };
    use objc2_foundation::{
        NSData, NSError, NSHTTPURLResponse, NSMutableURLRequest, NSObjectProtocol, NSOperationQueue, NSString, NSURL,
        NSURLRequest, NSURLSession, NSURLSessionDelegate, NSURLSessionTask, NSURLSessionTaskDelegate,
        NSURLSessionWebSocketCloseCode, NSURLSessionWebSocketDelegate, NSURLSessionWebSocketMessage,
        NSURLSessionWebSocketTask,
    };
    use std::sync::Arc;

    type Tell = Arc<dyn Fn(Said) + Send + Sync>;
    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "PMLiveDelegate"]
        #[ivars = Tell]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}
        unsafe impl NSURLSessionDelegate for Delegate {}
        unsafe impl NSURLSessionTaskDelegate for Delegate {
            // The sign-in goes nowhere else.
            #[unsafe(method(URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:))]
            unsafe fn redirected(
                &self,
                _: &NSURLSession,
                _: &NSURLSessionTask,
                _: &NSHTTPURLResponse,
                _: &NSURLRequest,
                done: &DynBlock<dyn Fn(*mut NSURLRequest)>,
            ) {
                done.call((std::ptr::null_mut(),));
            }
            #[unsafe(method(URLSession:task:didCompleteWithError:))]
            fn completed(&self, _: &NSURLSession, task: &NSURLSessionTask, _: Option<&NSError>) {
                let response = task.response();
                let response = response.as_deref().and_then(|response| {
                    let object: &AnyObject = response.as_ref();
                    object.downcast_ref::<NSHTTPURLResponse>()
                });
                let wait = response.and_then(|response| {
                    response.valueForHTTPHeaderField(&NSString::from_str("Retry-After"))?.to_string().trim().parse().ok()
                });
                self.ivars()(Said::Over(response.map(|response| response.statusCode() as u16), wait));
            }
        }
        unsafe impl NSURLSessionWebSocketDelegate for Delegate {
            #[unsafe(method(URLSession:webSocketTask:didOpenWithProtocol:))]
            fn opened(&self, _: &NSURLSession, task: &NSURLSessionWebSocketTask, _: Option<&NSString>) {
                self.ivars()(Said::Open);
                next(task, self.ivars());
            }
            #[unsafe(method(URLSession:webSocketTask:didCloseWithCode:reason:))]
            fn closed(
                &self,
                _: &NSURLSession,
                _: &NSURLSessionWebSocketTask,
                code: NSURLSessionWebSocketCloseCode,
                _: Option<&NSData>,
            ) {
                self.ivars()(Said::Closed(code.0 as i64));
            }
        }
    );
    /// Waits for what is said next, and then for what comes after it. That it
    /// broke is said by [`Delegate`].
    fn next(task: &NSURLSessionWebSocketTask, tell: &Tell) {
        let (again, tell) = (objc2::Message::retain(task), tell.clone());
        let heard = RcBlock::new(move |message: *mut NSURLSessionWebSocketMessage, _: *mut NSError| {
            // SAFETY: the system passes a message that lives for the call, or none.
            let Some(message) = (unsafe { message.as_ref() }) else { return };
            if let Some(text) = message.string() {
                tell(Said::Text(text.to_string()));
            }
            next(&again, &tell);
        });
        // SAFETY: what the block holds may be used from any thread.
        unsafe { task.receiveMessageWithCompletionHandler(&heard) };
    }

    /// Closed when dropped.
    pub struct Socket {
        session: Retained<NSURLSession>,
        task: Retained<NSURLSessionWebSocketTask>,
        tell: Tell,
    }
    impl Socket {
        /// `None` where `address` is none. What becomes of it is told.
        pub fn open(address: &str, headers: &[(&str, &str)], tell: impl Fn(Said) + Send + Sync + 'static) -> Option<Self> {
            let request = NSMutableURLRequest::requestWithURL(&*NSURL::URLWithString(&NSString::from_str(address))?);
            // It is quiet for hours: whether it is there the pings tell.
            request.setTimeoutInterval(7. * 24. * 60. * 60.);
            for (name, value) in headers {
                request.setValue_forHTTPHeaderField(Some(&NSString::from_str(value)), &NSString::from_str(name));
            }
            let tell: Tell = Arc::new(tell);
            let delegate: Retained<Delegate> = {
                let this = Delegate::alloc().set_ivars(tell.clone());
                // SAFETY: NSObject's designated initializer on a freshly allocated object.
                unsafe { msg_send![super(this), init] }
            };
            // SAFETY: the session retains its delegate until it is invalidated,
            // and that only tells, which any thread may.
            let session = unsafe {
                NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
                    &crate::net::forgetful(),
                    Some(ProtocolObject::from_ref(&*delegate)),
                    None::<&NSOperationQueue>,
                )
            };
            let task = session.webSocketTaskWithRequest(&request);
            task.setMaximumMessageSize(64 * 1024);
            task.resume();
            Some(Self { session, task, tell })
        }
        pub fn ping(&self) {
            let tell = self.tell.clone();
            let answered = RcBlock::new(move |error: *mut NSError| {
                if error.is_null() {
                    tell(Said::Pong);
                }
            });
            // SAFETY: what the block holds may be used from any thread.
            unsafe { self.task.sendPingWithPongReceiveHandler(&answered) };
        }
    }
    impl Drop for Socket {
        fn drop(&mut self) {
            self.task.cancelWithCloseCode_reason(NSURLSessionWebSocketCloseCode::GoingAway, None);
            self.session.invalidateAndCancel();
        }
    }
}
/// Web sockets aren't on Linux yet: no line, and the app asks again itself.
#[cfg(not(target_os = "macos"))]
mod system {
    pub struct Socket;
    impl Socket {
        pub fn open(_: &str, _: &[(&str, &str)], _: impl Fn(super::Said) + Send + Sync + 'static) -> Option<Self> {
            None
        }
        pub fn ping(&self) {}
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use base64::Engine as _;
    use pm_agents::inference::Session;
    use std::{
        io::{BufRead as _, BufReader, Read as _, Write as _},
        net::{TcpListener, TcpStream},
        sync::Mutex,
    };

    #[derive(Debug)]
    struct Account(Mutex<Option<Session>>);
    impl PowermoveAccount for Account {
        fn session(&self) -> Option<Session> {
            self.0.lock().unwrap().clone()
        }
    }
    /// One end of a line, as the cloud has it.
    struct End(TcpStream);
    impl End {
        fn says(&mut self, text: &str) {
            self.frame(1, text.as_bytes());
        }
        fn frame(&mut self, kind: u8, body: &[u8]) {
            let mut frame = vec![0x80 | kind, body.len() as u8];
            frame.extend(body);
            self.0.write_all(&frame).unwrap();
        }
        /// What kind of frame comes next; `None` once the app is gone.
        fn hears(&mut self) -> Option<(u8, Vec<u8>)> {
            let mut head = [0; 6];
            self.0.read_exact(&mut head).ok()?;
            let mut body = vec![0; usize::from(head[1] & 0x7f)];
            self.0.read_exact(&mut body).ok()?;
            body.iter_mut().zip(head[2..].iter().cycle()).for_each(|(byte, mask)| *byte ^= mask);
            Some((head[0] & 0x0f, body))
        }
        /// Answers pings until the app is gone; how many there were.
        fn answers(mut self) -> usize {
            let mut pings = 0;
            while let Some((kind, body)) = self.hears() {
                if kind == 9 {
                    pings += 1;
                    self.frame(10, &body);
                }
            }
            pings
        }
    }
    struct Cloud {
        listener: TcpListener,
        line: Line,
        heard: Receiver<Heard>,
    }
    const SOON: Duration = Duration::from_secs(10);
    impl Cloud {
        fn start(waits: Waits) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = &*Box::leak(format!("http://{}", listener.local_addr().unwrap()).into());
            let account = Account(Mutex::new(Some(Session { origin: String::from(origin), token: "synthetic".into() })));
            let (tx, heard) = channel();
            let line = Line::keep(origin, Arc::new(account), "9.9.9", waits, move |said| drop(tx.send(said)));
            Self { listener, line: line.unwrap(), heard }
        }
        fn asked(&self) -> (TcpStream, String) {
            let (stream, _) = self.listener.accept().unwrap();
            let (mut head, mut lines) = (String::new(), BufReader::new(stream.try_clone().unwrap()));
            while !head.ends_with("\r\n\r\n") {
                lines.read_line(&mut head).unwrap();
            }
            (stream, head)
        }
        fn refuses(&self, status: u16, more: &str) {
            let (mut stream, _) = self.asked();
            write!(stream, "HTTP/1.1 {status} X\r\n{more}Content-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        }
        fn opens(&self) -> End {
            let (mut stream, head) = self.asked();
            assert!(head.starts_with("GET /v1/live HTTP/1.1\r\n"), "{head}");
            let field = |name: &str| {
                let mut lines = head.lines().filter_map(|line| line.split_once(": "));
                lines.find(|(is, _)| is.eq_ignore_ascii_case(name)).map(|(_, value)| value).unwrap_or_default()
            };
            assert_eq!((field("authorization"), field("x-powermove-client")), ("Bearer synthetic", "desktop/9.9.9"));
            let key = format!("{}258EAFA5-E914-47DA-95CA-C5AB0DC85B11", field("sec-websocket-key"));
            let key = base64::engine::general_purpose::STANDARD.encode(<sha1::Sha1 as sha1::Digest>::digest(key));
            write!(stream, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {key}\r\n\r\n").unwrap();
            End(stream)
        }
        fn hears(&self) -> Heard {
            self.heard.recv_timeout(SOON).unwrap()
        }
        fn hears_nothing(&self) {
            let heard = self.heard.recv_timeout(Duration::from_millis(400));
            assert_eq!(heard, Err(RecvTimeoutError::Timeout));
        }
        /// Whether it is tried again within a moment.
        fn tried(&self) -> bool {
            self.listener.set_nonblocking(true).unwrap();
            let until = Instant::now() + Duration::from_millis(400);
            while Instant::now() < until {
                if self.listener.accept().is_ok() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            self.listener.set_nonblocking(false).unwrap();
            false
        }
    }
    fn waits() -> Waits {
        Waits { again: Duration::from_millis(20), ..Waits::default() }
    }

    #[test]
    fn what_the_cloud_says_is_heard_and_a_lost_line_comes_back() {
        let cloud = Cloud::start(waits());
        let mut end = cloud.opens();
        assert_eq!(cloud.hears(), Heard::Open);
        for said in ["not json", r#"{"other":"p"}"#, r#"{"you":false}"#, r#"{"project":"p"}"#, r#"{"workspace":"w"}"#, r#"{"review":"r"}"#, r#"{"you":true}"#] {
            end.says(said);
        }
        let heard = [cloud.hears(), cloud.hears(), cloud.hears(), cloud.hears()];
        assert_eq!(heard, [Heard::Project("p".into()), Heard::Workspace("w".into()), Heard::Review("r".into()), Heard::You]);
        drop(end);
        assert_eq!(cloud.hears(), Heard::Lost);
        let mut end = cloud.opens();
        assert_eq!(cloud.hears(), Heard::Open);
        // Nobody is signed in any more: it is hung up.
        drop(cloud.line);
        while end.hears().is_some() {}
    }

    #[test]
    fn a_line_that_stays_silent_is_dead_and_one_that_answers_is_kept() {
        let (ping, answer) = (Duration::from_millis(30), Duration::from_secs(1));
        let cloud = Cloud::start(Waits { ping, answer, ..waits() });
        let silent = cloud.opens();
        assert_eq!((cloud.hears(), cloud.hears()), (Heard::Open, Heard::Lost));
        drop(silent);
        let end = cloud.opens();
        let end = std::thread::spawn(move || end.answers());
        assert_eq!(cloud.hears(), Heard::Open);
        cloud.hears_nothing();
        // On another network it missed nothing; after a sleep it is looked again, on the same line.
        cloud.line.moved(false);
        cloud.hears_nothing();
        cloud.line.moved(true);
        assert_eq!(cloud.hears(), Heard::Open);
        assert!(!cloud.tried());
        drop(cloud.line);
        assert!(end.join().unwrap() > 3);
    }

    #[test]
    fn a_line_that_did_not_survive_a_sleep_is_made_again_at_once() {
        let cloud = Cloud::start(Waits { answer: Duration::from_millis(600), ..waits() });
        let _silent = cloud.opens();
        assert_eq!(cloud.hears(), Heard::Open);
        cloud.line.moved(true);
        assert_eq!(cloud.hears(), Heard::Lost);
        cloud.opens();
        assert_eq!(cloud.hears(), Heard::Open);
    }

    #[test]
    fn a_sign_in_the_cloud_ended_is_not_tried_again() {
        for opened in [true, false] {
            let cloud = Cloud::start(waits());
            let _end = opened.then(|| {
                let mut end = cloud.opens();
                assert_eq!(cloud.hears(), Heard::Open);
                end.frame(8, &4401_u16.to_be_bytes());
                end
            });
            if !opened {
                cloud.refuses(401, "");
            }
            assert_eq!(cloud.hears(), Heard::SignedOut, "opened {opened}");
            assert!(!cloud.tried(), "opened {opened}");
        }
    }

    #[test]
    fn a_cloud_without_a_line_is_left_alone_and_one_in_trouble_asked_again() {
        let cloud = Cloud::start(waits());
        cloud.refuses(503, "");
        cloud.refuses(426, "");
        for (status, more) in [(429, "Retry-After: 60\r\n"), (404, "")] {
            cloud.refuses(status, more);
            assert!(!cloud.tried(), "{status}");
            cloud.hears_nothing();
            // On another network there may be one.
            cloud.line.moved(false);
        }
        let _end = cloud.opens();
        assert_eq!(cloud.hears(), Heard::Open);
    }
}
