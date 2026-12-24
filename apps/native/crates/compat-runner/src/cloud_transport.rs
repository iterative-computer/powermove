//! Shared projects' requests: the app's one session, to its own origin only,
//! over the one system HTTP stack.
use crate::net::{Reach, send_watched};
use pm_agents::inference::PowermoveAccount;
use pm_cloud_client::{Failed, Moved, Reply, Request, Transport};
use pm_runtime_v8::{Error, FetchRequest};
use std::{sync::Arc, time::Instant};

pub struct AccountTransport {
    origin: &'static str,
    account: Arc<dyn PowermoveAccount>,
    client: String,
}
impl AccountTransport {
    /// `version`: the app's, which the cloud may ask to be newer.
    pub fn new(origin: &'static str, account: Arc<dyn PowermoveAccount>, version: &str) -> Self {
        Self {
            origin,
            account,
            client: format!("desktop/{version}"),
        }
    }
}
impl Transport for AccountTransport {
    fn send(
        &self,
        request: Request,
        watch: &mut dyn FnMut(Moved) -> bool,
    ) -> Result<Reply, Failed> {
        // An address that isn't a path would be read as part of the host.
        if !request.path.starts_with('/') {
            return Err(Failed::Offline);
        }
        let mut headers = vec![("X-Powermove-Client".to_owned(), self.client.clone())];
        headers.extend(request.headers.into_iter().map(|(k, v)| (k.to_owned(), v)));
        if let Some(kind) = request.body.kind {
            headers.push(("Content-Type".into(), kind));
        }
        let session = if request.signed_in {
            let session = self.account.session().ok_or(Failed::SignedOut)?;
            // A session for elsewhere is never sent here.
            if session.origin != self.origin {
                return Err(Failed::SignedOut);
            }
            headers.push(("Authorization".into(), format!("Bearer {}", session.token)));
            Some(session)
        } else {
            None
        };
        let answer = send_watched(
            FetchRequest {
                url: format!("{}{}", self.origin.trim_end_matches('/'), request.path),
                method: request.method.into(),
                headers,
                body: request.body.bytes,
                max_response_bytes: request.limit,
                deadline: Instant::now() + request.timeout,
            },
            Reach::Origin(self.origin),
            &mut |sent, received| watch(Moved { sent, received }),
        )
        .map_err(|e| match e {
            Error::Terminated => Failed::Stopped,
            _ => Failed::Offline,
        })?;
        if let Some(session) = session.filter(|_| answer.status == 401) {
            self.account.ended_for(&session);
        }
        let retry_after = answer
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("retry-after"))
            .and_then(|(_, seconds)| seconds.trim().parse().ok());
        Ok(Reply {
            status: answer.status,
            retry_after,
            body: answer.body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_agents::inference::Session;
    use std::{
        io::{Read, Write},
        sync::Mutex,
        time::Duration,
    };
    #[derive(Debug)]
    struct Account(Mutex<Option<Session>>);
    impl PowermoveAccount for Account {
        fn session(&self) -> Option<Session> {
            self.0.lock().unwrap().clone()
        }
        fn ended(&self) {
            *self.0.lock().unwrap() = None;
        }
    }
    fn asked(path: &str, signed_in: bool) -> Request {
        Request {
            method: "GET",
            path: path.into(),
            body: Default::default(),
            headers: vec![],
            signed_in,
            limit: 1024,
            timeout: Duration::from_secs(10),
        }
    }
    #[test]
    fn the_sign_in_goes_only_where_it_belongs_and_ends_when_refused() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = &*Box::leak(format!("http://{}", listener.local_addr().unwrap()).into());
        let server = std::thread::spawn(move || {
            [200, 401].map(|status| {
                let (mut stream, _) = listener.accept().unwrap();
                let mut head = [0; 4096];
                let n = stream.read(&mut head).unwrap();
                write!(stream, "HTTP/1.1 {status} X\r\nRetry-After: 7\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").unwrap();
                String::from_utf8_lossy(&head[..n]).into_owned()
            })
        });
        let session = |origin: &str| {
            Some(Session {
                origin: origin.into(),
                token: "synthetic".into(),
            })
        };
        let account = Arc::new(Account(Mutex::new(session(origin))));
        let cloud = AccountTransport::new(origin, account.clone(), "9.9.9");
        let go = &mut |_: Moved| true;
        // A download's own address goes without the sign-in.
        let reply = cloud.send(asked("/v2/file", false), go).unwrap();
        assert_eq!((reply.status, reply.retry_after), (200, Some(7)));
        assert_eq!(cloud.send(asked("/v2/refs", true), go).unwrap().status, 401);
        let [plain, signed] = server.join().unwrap();
        assert!(!plain.contains("synthetic") && plain.contains("desktop/9.9.9"));
        assert!(signed.contains("Bearer synthetic"));
        // Refused: signed out, and nothing more is sent.
        assert_eq!(cloud.send(asked("/v2/refs", true), go).unwrap_err(), Failed::SignedOut);
        // Another cloud's session, or an address that would change the host.
        *account.0.lock().unwrap() = session("https://elsewhere.example");
        assert_eq!(cloud.send(asked("/v2/refs", true), go).unwrap_err(), Failed::SignedOut);
        assert_eq!(
            cloud.send(asked("@elsewhere.example/", false), go).unwrap_err(),
            Failed::Offline
        );
    }
    #[test]
    fn a_request_stops_when_told_to() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = &*Box::leak(format!("http://{}", listener.local_addr().unwrap()).into());
        let cloud = AccountTransport::new(origin, Arc::new(Account(Mutex::new(None))), "1");
        let started = Instant::now();
        let stopped = cloud.send(asked("/never", false), &mut |_| {
            started.elapsed() < Duration::from_millis(50)
        });
        assert_eq!(stopped.unwrap_err(), Failed::Stopped);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
