//! The files of a render: brought by hash, named by hash, and only kept when
//! they are what the hash says. And the video, sent back.

use std::fs::{self, File};
use std::io::{Read, Result as Io};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::thread;

use aws_lc_rs::digest::{Context, SHA256};
use serde::Deserialize;
use serde_json::json;
use ureq::http::Method;

use crate::server::{No, Order, Server};

/// Brought and sent at once.
const AT_ONCE: usize = 8;
/// What one request brings at most.
const STRETCH: u64 = 32 << 20;

#[derive(Deserialize)]
struct Listed {
    sha256: String,
    size: u64,
}

#[derive(Deserialize)]
struct Page {
    files: Vec<Listed>,
    more: bool,
}

fn is_hash(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The list, exactly as long as the order said, with nothing on it twice.
fn list(server: &Server, order: &Order) -> Result<Vec<Listed>, No> {
    let mut all: Vec<Listed> = vec![];
    loop {
        let after = all.last().map_or(String::new(), |last| format!("?after={}", last.sha256));
        let page = server.tell(Method::GET, &format!("/files{after}"), None)?;
        let page: Page = serde_json::from_value(page).map_err(|_| No::Refused(0))?;
        for file in page.files {
            let next = all.last().is_none_or(|last| last.sha256 < file.sha256);
            if !is_hash(&file.sha256) || !next || all.len() as u64 == order.files {
                return Err(No::Refused(0));
            }
            all.push(file);
        }
        if !page.more {
            break;
        }
    }
    let bytes = all.iter().try_fold(0u64, |sum, file| sum.checked_add(file.size));
    let there = all.iter().any(|file| file.sha256 == order.manifest);
    if all.len() as u64 != order.files || bytes != Some(order.bytes) || !there {
        return Err(No::Refused(0));
    }
    Ok(all)
}

/// Fills `folder` with everything the render is drawn from.
pub fn bring(server: &Server, order: &Order, folder: &Path) -> Result<(), No> {
    struct Coming {
        listed: Listed,
        path: PathBuf,
        left: AtomicU64,
    }
    let listed = list(server, order)?;
    let full = |_| No::Refused(507);
    fs::create_dir(folder.join("files")).map_err(full)?;
    let mut coming = vec![];
    for listed in listed {
        let path = match &listed.sha256 {
            name if *name == order.manifest => folder.join("manifest.json"),
            name => folder.join("files").join(name),
        };
        File::create_new(&path).and_then(|file| file.set_len(listed.size)).map_err(full)?;
        let left = AtomicU64::new(listed.size.div_ceil(STRETCH).max(1));
        coming.push(Coming { listed, path, left });
    }
    let stretches: Vec<(usize, u64)> = coming
        .iter()
        .enumerate()
        .flat_map(|(n, one)| (0..one.listed.size.div_ceil(STRETCH).max(1)).map(move |at| (n, at * STRETCH)))
        .collect();
    at_once(stretches.len(), |n| {
        let (which, at) = stretches[n];
        let Coming { listed, path, left } = &coming[which];
        // Only now: there may be more files than one may have open.
        let file = File::options().read(true).write(true).open(path).map_err(full)?;
        for attempt in 0.. {
            let length = STRETCH.min(listed.size - at);
            if length > 0 {
                stretch(server, &listed.sha256, &file, at, length, listed.size)?;
            }
            // Whoever brings the last of a file sees that it is right. If it
            // isn't, it is brought once more from the beginning.
            if left.fetch_sub(1, Ordering::AcqRel) != 1 || hash(&file, listed.size).is_ok_and(|h| h == listed.sha256) {
                break;
            }
            if attempt == 1 || listed.size > STRETCH {
                let _ = fs::remove_file(path);
                return Err(No::Refused(422));
            }
            left.store(1, Ordering::Release);
        }
        Ok(())
    })
}

/// One stretch of a file, in its place.
fn stretch(server: &Server, name: &str, file: &File, at: u64, length: u64, size: u64) -> Result<(), No> {
    let range = [("range", format!("bytes={at}-{}", at + length - 1))];
    server.ask(Method::GET, &format!("/files/{name}"), &range, || (), |answer| {
        let status = answer.status().as_u16();
        if status != 206 && !(status == 200 && length == size) {
            return Err(Some(No::Refused(0)));
        }
        let mut body = answer.into_body().into_reader().take(length + 1);
        let (mut buffer, mut done) = (vec![0; 1 << 20], 0);
        loop {
            match body.read(&mut buffer) {
                Ok(0) if done == length => return Ok(()),
                // It broke off.
                Ok(0) | Err(_) => return Err(None),
                Ok(n) if done + n as u64 > length => return Err(Some(No::Refused(0))),
                Ok(n) => {
                    file.write_all_at(&buffer[..n], at + done).map_err(|_| Some(No::Refused(507)))?;
                    done += n as u64;
                }
            }
        }
    })
}

/// The hash of the first `size` bytes.
fn hash(file: &File, size: u64) -> Io<String> {
    let mut hasher = Context::new(&SHA256);
    let mut all = Part { file, at: 0, left: size };
    let mut buffer = vec![0; 1 << 20];
    loop {
        match all.read(&mut buffer)? {
            0 => break,
            n => hasher.update(&buffer[..n]),
        }
    }
    Ok(hasher.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect())
}

/// A part of a file, read without moving anybody else's place in it.
struct Part<'a> {
    file: &'a File,
    at: u64,
    left: u64,
}

impl Read for Part<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> Io<usize> {
        let most = buffer.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let n = self.file.read_at(&mut buffer[..most], self.at)?;
        self.at += n as u64;
        self.left -= n as u64;
        Ok(n)
    }
}

/// Sends the video, and answers with the server's name for it.
pub fn send(server: &Server, video: &File, size: u64) -> Result<String, No> {
    #[derive(Deserialize)]
    #[serde(tag = "state", rename_all = "camelCase", rename_all_fields = "camelCase")]
    enum Sent {
        Open { id: String, part_bytes: u64, part_count: u64, parts: Vec<u64> },
        Checking { id: Option<String> },
        Stored,
    }
    let state = |answer| serde_json::from_value::<Sent>(answer).map_err(|_| No::Refused(0));
    let sha = hash(video, size).map_err(|_| No::Refused(507))?;
    let (id, bytes, count, there) =
        match state(server.tell(Method::POST, "/uploads", Some(json!({ "sha": sha, "size": size })))?)? {
            Sent::Open { id, part_bytes, part_count, parts } => (id, part_bytes, part_count, parts),
            Sent::Checking { id: Some(id) } => (id, 0, 0, vec![]),
            Sent::Checking { id: None } | Sent::Stored => return Err(No::Refused(409)),
        };
    let name = id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
    if !name || count > 0 && (bytes == 0 || size.div_ceil(bytes) != count) {
        return Err(No::Refused(0));
    }
    let missing: Vec<u64> = (1..=count).filter(|n| !there.contains(n)).collect();
    at_once(missing.len(), |n| {
        let at = (missing[n] - 1) * bytes;
        let left = bytes.min(size - at);
        let length = [("content-length", left.to_string())];
        let part = || ureq::SendBody::from_owned_reader(Whole { file: video.try_clone(), at, left });
        server.ask(Method::PUT, &format!("/uploads/{id}/parts/{}", missing[n]), &length, part, |_| Ok(()))
    })?;
    while !matches!(state(server.tell(Method::POST, &format!("/uploads/{id}/finish"), None)?)?, Sent::Stored) {}
    Ok(id)
}

/// A [`Part`] with a handle of its own.
struct Whole {
    file: Io<File>,
    at: u64,
    left: u64,
}

impl Read for Whole {
    fn read(&mut self, buffer: &mut [u8]) -> Io<usize> {
        let file = self.file.as_ref().map_err(|e| std::io::Error::from(e.kind()))?;
        let mut part = Part { file, at: self.at, left: self.left };
        let n = part.read(buffer)?;
        (self.at, self.left) = (part.at, part.left);
        Ok(n)
    }
}

/// Does `one` for each number below `count`, a few at a time, until one says
/// no.
fn at_once(count: usize, one: impl Fn(usize) -> Result<(), No> + Sync) -> Result<(), No> {
    let (next, no) = (AtomicUsize::new(0), OnceLock::new());
    thread::scope(|scope| {
        for _ in 0..AT_ONCE.min(count) {
            scope.spawn(|| {
                while no.get().is_none() {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    if n >= count {
                        break;
                    }
                    if let Err(why) = one(n) {
                        let _ = no.set(why);
                    }
                }
            });
        }
    });
    no.into_inner().map_or(Ok(()), Err)
}
