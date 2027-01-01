//! One job, from its ticket to its end.

use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use pm_box::control;
use serde_json::{Value, json};
use ureq::http::Method;

use crate::files;
use crate::lines::{Stopped, Told, listen};
use crate::server::{No, Server};

/// How often the server hears that this machine is alive.
const ALIVE: Duration = Duration::from_secs(5);

const FETCHING: u8 = 0;
const DRAWING: u8 = 1;
const CHECKING: u8 = 2;

/// Why there is no video: what the server is told, and what this ends with.
enum Stop {
    /// Its word for it.
    Because(&'static str),
    /// The same, of a renderer that said where it was.
    At(&'static str, Stopped),
    /// The server ended it, or can't be reached. There is nobody to tell.
    Gone,
}

impl From<No> for Stop {
    fn from(no: No) -> Stop {
        match no {
            No::Over | No::Silence => Stop::Gone,
            No::Refused(507) => Stop::Because("disk"),
            No::Refused(_) => Stop::Because("lost"),
        }
    }
}

pub fn main() -> i32 {
    let order = |name| std::env::var(name).unwrap_or_default();
    let Some(server) = Server::new(order("POWERMOVE_ORIGIN"), order("POWERMOVE_TICKET")) else {
        return 2;
    };
    // SAFETY: `pm-machine` starts this with these two handles, and nothing
    // else has them.
    let [machine, lines] = [control::SOCKET, control::LINES].map(|n| unsafe { OwnedFd::from_raw_fd(n) });
    match job(&Arc::new(server), &machine, lines) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

fn job(server: &Arc<Server>, machine: &OwnedFd, lines: OwnedFd) -> Result<(), Stop> {
    let order = server.exchange()?;
    let (told, stage) = (Arc::new(Mutex::new(Told::default())), Arc::new(AtomicU8::new(FETCHING)));
    {
        let (server, told, stage) = (server.clone(), told.clone(), stage.clone());
        thread::spawn(move || {
            loop {
                let now = *told.lock().expect("no thread panics with it");
                if now.checking {
                    stage.fetch_max(CHECKING, Ordering::Relaxed);
                }
                if alive(&server, stage.load(Ordering::Relaxed), now.drawn) == Err(No::Over) {
                    // Nobody wants the video any more, and everything here
                    // ends with this.
                    std::process::exit(0);
                }
                thread::sleep(ALIVE);
            }
        });
    }
    let made = (|| {
        ask(machine, &format!("room {} {}", order.bytes, order.room))?;
        ask(machine, &["try".into(), server.addresses()?.join(" ")].join(" "))?;
        files::bring(server, &order, Path::new(control::INPUT))?;
        ask(machine, &format!("draw {} {}", order.engine, order.seconds))?;
        stage.store(DRAWING, Ordering::Relaxed);
        alive(server, DRAWING, 0)?;
        let listener = {
            let told = told.clone();
            thread::spawn(move || listen(File::from(lines), &told))
        };
        let (ended, video) = control::receive(machine).map_err(|_| Stop::Gone)?;
        // Whoever wrote them is gone.
        let _ = listener.join();
        let video = File::from(video.ok_or_else(|| why(&ended, &told.lock().expect("nobody has it now")))?);
        let size = video.metadata().map_err(|_| Stop::Because("lost"))?.len();
        if size == 0 || size > order.room {
            return Err(Stop::Because("broken"));
        }
        // The server takes a video only from one that said this.
        stage.store(CHECKING, Ordering::Relaxed);
        alive(server, CHECKING, 1000)?;
        let id = files::send(server, &video, size)?;
        server.tell(Method::POST, "/finish", Some(json!({ "uploadId": id })))?;
        Ok(())
    })();
    let (reason, at) = match &made {
        Err(Stop::Because(reason)) => (reason, Stopped::default()),
        Err(Stop::At(reason, at)) => (reason, *at),
        _ => return made,
    };
    let mut body = json!({ "reason": reason });
    if let Some(frame) = at.frame {
        body["frame"] = Value::from(frame);
    }
    for (name, id) in ["composition", "layer", "asset"].into_iter().zip(at.places) {
        if let Some(id) = id {
            body[name] = Value::from(format!("{id:016x}"));
        }
    }
    server.tell(Method::POST, "/stop", Some(body))?;
    made
}

fn alive(server: &Server, stage: u8, drawn: u32) -> Result<(), No> {
    let stage = ["fetching", "drawing", "checking"][usize::from(stage)];
    server.tell(Method::POST, "/alive", Some(json!({ "stage": stage, "drawn": drawn }))).map(drop)
}

/// Asks `pm-machine` for something, and waits for its word.
fn ask(machine: &impl AsRawFd, line: &str) -> Result<(), Stop> {
    control::send(machine, line, None).map_err(|_| Stop::Gone)?;
    let (answer, _) = control::receive(machine).map_err(|_| Stop::Gone)?;
    match answer.as_str() {
        "ready" => Ok(()),
        "full" => Err(Stop::Because("disk")),
        // A wall that isn't there, or doesn't hold. Its number stays here.
        other => {
            eprintln!("pm-fetch {other}");
            Err(Stop::Because("walls"))
        }
    }
}

/// The server's word for how it ended.
fn why(ended: &str, told: &Told) -> Stop {
    let at = told.stopped.unwrap_or_default();
    let words: Vec<&str> = ended.split(' ').collect();
    let reason = match words.as_slice() {
        [_, _, "memory", _] => "memory",
        // `pm_frames::movie::Code`.
        ["ended", "draw", "exit", _] => match at.code {
            10 | 11 => "folder",
            12 | 20 | 22 | 23 => "cannot_draw",
            21 => "missing",
            45 | 46 => "memory",
            51 => "disk",
            60 => "broken",
            _ => "crashed",
        },
        _ => "crashed",
    };
    Stop::At(reason, at)
}
