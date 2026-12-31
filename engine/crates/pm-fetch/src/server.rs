//! Our server, as a machine knows it (`/v2/machine`, wire/cloud-renders.ts):
//! by a pass it gets for its ticket and for a key it makes itself.

use std::sync::RwLock;
use std::thread::sleep;
use std::time::{Duration, Instant};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use serde_json::{Value, json};
use ureq::http::{Method, Request, Response};
use ureq::{Agent, AsSendBody, Body};

/// Why there is no answer to go on with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum No {
    /// The render doesn't need this machine any more.
    Over,
    /// The server doesn't take what was said, and this is its number for it.
    Refused(u16),
    /// Nobody answered for so long that it is of no use now.
    Silence,
}

/// What this machine is to do.
#[derive(Debug, Deserialize)]
pub struct Order {
    pass: String,
    pub engine: String,
    pub manifest: String,
    pub files: u64,
    pub bytes: u64,
    pub seconds: u64,
    pub room: u64,
}

pub struct Server {
    agent: Agent,
    origin: String,
    ticket: String,
    key: EcdsaKeyPair,
    pass: RwLock<String>,
}

const PASS: &str = "x-powermove-pass";
/// How long the same thing is tried again. A pass holds for less.
const PATIENCE: Duration = Duration::from_secs(600);
/// The longest answer that isn't a file.
const ANSWER: u64 = 4 << 20;
/// The longest one request may take: a stretch of a file on a slow line.
const REQUEST: Duration = Duration::from_secs(300);

impl Server {
    /// None when the order isn't one.
    pub fn new(origin: String, ticket: String) -> Option<Server> {
        // Only a server on this machine is spoken to in the open.
        let here = origin.starts_with("http://127.0.0.1:");
        if !(here || origin.starts_with("https://")) || ticket.len() != 43 {
            return None;
        }
        let agent = Agent::config_builder()
            .https_only(!here)
            .max_redirects(0)
            .http_status_as_error(false)
            .proxy(None)
            .user_agent("powermove")
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_global(Some(REQUEST))
            .build();
        let random = SystemRandom::new();
        let kind = &ECDSA_P256_SHA256_FIXED_SIGNING;
        let key = EcdsaKeyPair::generate_pkcs8(kind, &random).ok()?;
        let key = EcdsaKeyPair::from_pkcs8(kind, key.as_ref()).ok()?;
        Some(Server { agent: agent.into(), origin, ticket, key, pass: RwLock::default() })
    }

    /// The ticket, for a pass and the work. Asked again, the same key gets
    /// the same.
    pub fn exchange(&self) -> Result<Order, No> {
        let text = |bytes: &[u8]| URL_SAFE_NO_PAD.encode(bytes);
        let key = text(self.key.public_key().as_ref());
        let message = format!("powermove-machine\n1\n{}\n{key}", self.ticket);
        let signature = self.key.sign(&SystemRandom::new(), message.as_bytes());
        let signature = text(signature.map_err(|_| No::Silence)?.as_ref());
        let body = json!({ "ticket": self.ticket, "key": key, "signature": signature }).to_string();
        let order = again(|| {
            let request = self.request(Method::POST, "/exchange", "").header("content-type", "application/json");
            match self.send(request, body.as_bytes()) {
                // The server doesn't know yet which machine it got.
                Err(Some(No::Refused(409))) => Err(None),
                other => other,
            }
        })?;
        let order: Order = read(order)?;
        self.pass.write().expect("no thread panics with it").clone_from(&order.pass);
        Ok(order)
    }

    fn request(&self, method: Method, path: &str, pass: &str) -> ureq::http::request::Builder {
        let request = Request::builder().method(method).uri(format!("{}/v2/machine{path}", self.origin));
        if pass.is_empty() { request } else { request.header(PASS, pass) }
    }

    /// One request, once. `Err(None)`: it may be tried again.
    fn send(
        &self,
        request: ureq::http::request::Builder,
        body: impl AsSendBody,
    ) -> Result<Response<Body>, Option<No>> {
        let request = request.body(body).map_err(|_| Some(No::Refused(0)))?;
        let answer = self.agent.run(request).map_err(|_| None)?;
        match answer.status().as_u16() {
            200..=299 => Ok(answer),
            410 => Err(Some(No::Over)),
            408 | 425 | 429 | 500.. => Err(None),
            n => Err(Some(No::Refused(n))),
        }
    }

    /// Asks until there is an answer. `body` makes what is sent, each time
    /// anew. `take` has the answer in hand, and may say that it broke off.
    pub fn ask<B: AsSendBody, T>(
        &self,
        method: Method,
        path: &str,
        headers: &[(&str, String)],
        body: impl Fn() -> B,
        take: impl Fn(Response<Body>) -> Result<T, Option<No>>,
    ) -> Result<T, No> {
        again(|| {
            let pass = self.pass.read().expect("no thread panics with it").clone();
            let request = self.request(method.clone(), path, &pass);
            let request = headers.iter().fold(request, |all, (name, value)| all.header(*name, value));
            match self.send(request, body()) {
                Ok(answer) => take(answer),
                // It held too long without a word: the key gets it anew.
                Err(Some(No::Refused(401))) => Err(self.exchange().err()),
                Err(no) => Err(no),
            }
        })
    }

    /// Says `body`, and reads the answer, if there is one.
    pub fn tell(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, No> {
        let body = body.map_or(String::new(), |body| body.to_string());
        let kind = [("content-type", "application/json".to_string())];
        let headers = if body.is_empty() { &[][..] } else { &kind };
        self.ask(method, path, headers, || body.as_bytes(), |answer| match answer.status().as_u16() {
            204 => Ok(Value::Null),
            _ => read(answer).map_err(Some),
        })
    }

    /// Where the server is, for the walls to be tried against. Never nowhere.
    pub fn addresses(&self) -> Result<Vec<String>, No> {
        use std::net::ToSocketAddrs;
        let (kind, rest) = self.origin.split_once("://").ok_or(No::Refused(0))?;
        let host = rest.split('/').next().unwrap_or(rest);
        let found = if host.contains(':') {
            host.to_socket_addrs()
        } else {
            (host, if kind == "http" { 80 } else { 443 }).to_socket_addrs()
        };
        let found: Vec<_> = found.into_iter().flatten().take(4).map(|at| at.to_string()).collect();
        if found.is_empty() { Err(No::Refused(0)) } else { Ok(found) }
    }
}

fn read<T: for<'a> Deserialize<'a>>(answer: Response<Body>) -> Result<T, No> {
    let mut body = answer.into_body();
    let bytes = body.with_config().limit(ANSWER).read_to_vec().map_err(|_| No::Silence)?;
    serde_json::from_slice(&bytes).map_err(|_| No::Refused(0))
}

/// Tries until it works, it is clear that it won't, or it took too long.
fn again<T>(mut attempt: impl FnMut() -> Result<T, Option<No>>) -> Result<T, No> {
    let (started, mut wait) = (Instant::now(), Duration::from_millis(500));
    loop {
        match attempt() {
            Ok(done) => return Ok(done),
            Err(Some(no)) => return Err(no),
            Err(None) if started.elapsed() > PATIENCE => return Err(No::Silence),
            Err(None) => sleep(wait),
        }
        wait = (wait * 2).min(Duration::from_secs(15));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_that_is_nowhere_is_no_address() {
        let addresses = |origin: &str| Server::new(origin.into(), "t".repeat(43)).unwrap().addresses();
        assert_eq!(addresses("https://no such name"), Err(No::Refused(0)));
        assert_eq!(addresses("http://127.0.0.1:81/"), Ok(vec!["127.0.0.1:81".into()]));
        assert_eq!(addresses("https://127.0.0.1"), Ok(vec!["127.0.0.1:443".into()]));
    }
}
