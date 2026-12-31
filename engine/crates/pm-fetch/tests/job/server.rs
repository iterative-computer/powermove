//! Stands in for our server (`/v2/machine`, wire/cloud-renders.ts), for one
//! render and one machine.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

pub const TICKET: &str = "dGlja2V0dGlja2V0dGlja2V0dGlja2V0dGlja2V0dGk";
const PASS: &str = "cGFzc3Bhc3NwYXNzcGFzc3Bhc3NwYXNzcGFzc3Bhc3M";
const UPLOAD: &str = "01234567-89ab-cdef-0123-456789abcdef";

#[derive(Default)]
struct State {
    files: BTreeMap<String, Vec<u8>>,
    said: Vec<String>,
    key: Option<String>,
    parts: BTreeMap<usize, Vec<u8>>,
    sha: String,
    film: Option<Vec<u8>>,
    done: bool,
    stopped: Option<String>,
    /// What went wrong once already.
    stumbled: Option<BTreeSet<String>>,
    over_at: Option<String>,
    over: bool,
}

pub struct Server {
    pub origin: String,
    state: Arc<Mutex<State>>,
    order: Arc<Mutex<Value>>,
}

fn hash(bytes: &[u8]) -> String {
    digest(&SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

impl Server {
    /// A folder that a Mac packed (`docs/engine/sent-folder.md`).
    pub fn of(folder: &std::path::Path) -> Server {
        let files = std::fs::read_dir(folder.join("files")).unwrap();
        let files: Vec<_> = files.map(|file| std::fs::read(file.unwrap().path()).unwrap()).collect();
        let manifest = std::fs::read_to_string(folder.join("manifest.json")).unwrap();
        Server::new(&manifest, &files.iter().map(Vec::as_slice).collect::<Vec<_>>())
    }

    /// `manifest`, and what else the render is drawn from.
    pub fn new(manifest: &str, files: &[&[u8]]) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let mut state = State::default();
        for file in files.iter().copied().chain([manifest.as_bytes()]) {
            state.files.insert(hash(file), file.to_vec());
        }
        let bytes: usize = state.files.values().map(Vec::len).sum();
        let order = json!({
            "pass": PASS, "holds": 180, "engine": "trial", "manifest": hash(manifest.as_bytes()),
            "files": state.files.len(), "bytes": bytes, "seconds": if ["stays", "opener dies"].contains(&manifest) { 1 } else { 60 }, "room": 64 << 20,
        });
        let server =
            Server { origin, state: Arc::new(Mutex::new(state)), order: Arc::new(Mutex::new(order)) };
        let (state, order) = (server.state.clone(), server.order.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (state, order) = (state.clone(), order.clone());
                std::thread::spawn(move || while answer(&stream, &state, &order).is_some() {});
            }
        });
        server
    }

    /// How large the video may be.
    pub fn room(&self, bytes: u64) {
        self.order.lock().unwrap()["room"] = json!(bytes);
    }

    /// How long it may be drawn.
    pub fn seconds(&self, n: u32) {
        self.order.lock().unwrap()["seconds"] = json!(n);
    }

    fn with<T>(&self, of: impl Fn(&mut State) -> T) -> T {
        of(&mut self.state.lock().unwrap())
    }

    /// Everything goes wrong once.
    pub fn stumbles(&self) {
        self.with(|s| s.stumbled = Some(BTreeSet::new()));
    }

    /// A file isn't what its name says.
    pub fn lies(&self, how: &str) {
        self.with(|s| {
            let name = s.files.iter().find(|(_, bytes)| *bytes == b"one file").unwrap().0.clone();
            let mut bytes = s.files.remove(&name).unwrap();
            let mut called = name;
            match how {
                "other bytes" => bytes[0] ^= 1,
                "longer" => bytes.push(0),
                _ => called = "../../../../../../../../../../../../../../../tmp/a-file-out-of-its-place".into(),
            }
            s.files.insert(called, bytes);
        });
        // The order still says how much it is.
    }

    pub fn over_at(&self, step: &str) {
        self.with(|s| s.over_at = Some(step.into()));
    }

    /// Waits until the machine is there.
    pub fn reaches(&self, step: &str) {
        let until = Instant::now() + Duration::from_secs(60);
        while !self.said().iter().any(|s| s.starts_with(step)) {
            assert!(Instant::now() < until, "no {step}: {:?}", self.said());
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    pub fn said(&self) -> Vec<String> {
        self.with(|s| s.said.clone())
    }
    /// The video, once the machine said that it was all.
    pub fn done(&self) -> Option<Vec<u8>> {
        self.with(|s| s.film.clone().filter(|_| s.done))
    }
    pub fn stopped(&self) -> Option<String> {
        self.with(|s| s.stopped.clone())
    }
}

/// One request and its answer. None when that was the last.
fn answer(stream: &TcpStream, state: &Mutex<State>, order: &Mutex<Value>) -> Option<()> {
    let mut reader = BufReader::with_capacity(1, stream);
    let mut line = || {
        let mut line = String::new();
        reader.read_line(&mut line).ok().filter(|&n| n > 0).map(|_| line.trim_end().to_owned())
    };
    let first = line()?;
    let mut words = first.split(' ');
    let (method, path) = (words.next()?.to_owned(), words.next()?.strip_prefix("/v2/machine")?.to_owned());
    let mut headers = BTreeMap::new();
    while let Some(line) = line().filter(|line| !line.is_empty()) {
        let (name, value) = line.split_once(": ")?;
        headers.insert(name.to_lowercase(), value.to_owned());
    }
    let length: usize = headers.get("content-length").map_or(0, |n| n.parse().unwrap());
    let mut body = vec![0; length];
    (&*stream).read_exact(&mut body).ok()?;
    let json = || serde_json::from_slice::<Value>(&body).unwrap();
    let (path, query) = path.split_once('?').unwrap_or((&path, ""));
    let mut s = state.lock().unwrap();
    let mut out = stream;
    let mut reply = |status: u16, kind: &str, bytes: &[u8]| {
        let head = format!(
            "HTTP/1.1 {status} .\r\ncontent-length: {}\r\n{}\r\n",
            bytes.len(),
            if kind.is_empty() { String::new() } else { format!("content-type: {kind}\r\n") }
        );
        out.write_all(head.as_bytes()).and_then(|()| out.write_all(bytes)).ok()
    };
    let step = match (method.as_str(), path.trim_start_matches('/').split('/').collect::<Vec<_>>().as_slice()) {
        (_, ["alive"]) => {
            let body = json();
            format!("alive {} {}", body["stage"].as_str().unwrap(), body["drawn"])
        }
        (_, ["files", _]) => "file".into(),
        (_, ["uploads", _, "parts", _]) => "part".into(),
        (_, ["uploads", _, "finish"]) => "finished".into(),
        (_, [one, ..]) => (*one).to_owned(),
        (_, []) => return None,
    };
    s.said.push(step.clone());
    s.over |= s.over_at.as_ref() == Some(&step);
    if s.over {
        return reply(410, "application/json", br#"{"error":"over"}"#);
    }
    if s.stumbled.as_mut().is_some_and(|before| before.insert(step.clone())) {
        match step.as_str() {
            "exchange" => return reply(409, "application/json", br#"{"error":"not_yet"}"#),
            "files" => return reply(429, "", b""),
            // Half an answer.
            "file" => {
                let _ = out.write_all(b"HTTP/1.1 206 .\r\ncontent-length: 100\r\n\r\nhalf");
                return None;
            }
            // It held too long without a word.
            "uploads" | "part" => return reply(401, "", b""),
            // Done, and the answer lost.
            "finish" => {
                s.done = true;
                return None;
            }
            _ => return reply(503, "", b""),
        }
    }
    if step != "exchange" && headers.get("x-powermove-pass").map(String::as_str) != Some(PASS) {
        return reply(401, "", b"");
    }
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match (method.as_str(), parts.as_slice()) {
        ("POST", ["exchange"]) => {
            let body = json();
            let text = |name: &str| body[name].as_str().unwrap().to_owned();
            let (key, signature) = (text("key"), text("signature"));
            assert_eq!((text("ticket").as_str(), key.len(), signature.len()), (TICKET, 87, 86));
            let bytes = |text: &str| URL_SAFE_NO_PAD.decode(text).unwrap();
            let message = format!("powermove-machine\n1\n{TICKET}\n{key}");
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, bytes(&key))
                .verify(message.as_bytes(), &bytes(&signature))
                .expect("its own signature");
            assert_eq!(*s.key.get_or_insert(key.clone()), key, "one key for all of it");
            reply(200, "application/json", order.lock().unwrap().to_string().as_bytes())
        }
        ("GET", ["files"]) => {
            // Two a page.
            let after = query.strip_prefix("after=").unwrap_or("");
            let all: Vec<_> = s.files.iter().filter(|(name, _)| name.as_str() > after).collect();
            let page: Vec<_> = all.iter().take(2).map(|(n, b)| json!({ "sha256": n, "size": listed(b) })).collect();
            let page = json!({ "files": page, "more": all.len() > 2 });
            reply(200, "application/json", page.to_string().as_bytes())
        }
        ("GET", ["files", name]) => {
            let bytes = &s.files[*name];
            let (from, to) = headers["range"].strip_prefix("bytes=").unwrap().split_once('-').unwrap();
            let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
            let to = if bytes.starts_with(b"one file") { bytes.len() } else { to + 1 };
            reply(206, "", &bytes[from..to])
        }
        ("POST", ["alive"]) => reply(204, "", b""),
        ("POST", ["uploads"]) => {
            let body = json();
            let size = body["size"].as_u64().unwrap() as usize;
            s.sha = body["sha"].as_str().unwrap().into();
            let part = size.div_ceil(5);
            let there: Vec<usize> = s.parts.keys().copied().collect();
            let open = json!({
                "state": "open", "id": UPLOAD, "partBytes": part, "partCount": size.div_ceil(part), "parts": there,
                "expiresAt": "2027-01-01T00:00:00.000Z",
            });
            reply(200, "application/json", open.to_string().as_bytes())
        }
        ("PUT", ["uploads", UPLOAD, "parts", n]) => {
            s.parts.insert(n.parse().unwrap(), body);
            reply(204, "", b"")
        }
        ("POST", ["uploads", UPLOAD, "finish"]) => {
            let film: Vec<u8> = s.parts.values().flatten().copied().collect();
            assert_eq!(hash(&film), s.sha);
            let state = if s.film.is_some() { json!({ "state": "stored" }) } else { json!({ "state": "checking", "checked": 0, "size": film.len() }) };
            s.film = Some(film);
            reply(200, "application/json", state.to_string().as_bytes())
        }
        ("POST", ["finish"]) => {
            assert!(s.said.iter().any(|s| s.starts_with("alive checking")), "{:?}", s.said);
            assert_eq!(json()["uploadId"], UPLOAD);
            s.done = true;
            reply(204, "", b"")
        }
        ("POST", ["stop"]) => {
            let body = json();
            let mut stopped = body["reason"].as_str().unwrap().to_owned();
            stopped += &body["frame"].as_u64().map_or(String::new(), |n| format!(" {n}"));
            for name in ["composition", "layer", "asset"] {
                stopped += &body[name].as_str().map_or(String::new(), |id| format!(" {name}:{id}"));
            }
            s.stopped = Some(stopped);
            reply(204, "", b"")
        }
        other => panic!("{other:?}"),
    }
}

/// The length a file is listed with: what it was before anyone lied.
fn listed(bytes: &[u8]) -> usize {
    if bytes.starts_with(b"one file") { 8 } else { bytes.len() }
}
