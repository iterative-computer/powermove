//! Input of a headless host (`--listen`, `--powermove-mcp`): its stdin, ended
//! by SIGTERM, SIGINT or SIGHUP as end-of-file ends it.
//!
//! Agent harnesses stop the processes they started with SIGTERM (then SIGKILL
//! a few seconds later), and a terminal's hang-up sends SIGHUP. By default each
//! killed a host on the spot: its clients' half-finished sessions were never
//! rolled back and its projects never closed, so the next open asked for
//! recovery. Here a signal closes the input, and the host takes the path it
//! takes at end-of-file: clients rolled back, exports drained, projects closed.
use std::io::Read;
use std::sync::mpsc;
use std::time::Duration;

static STOP: std::sync::OnceLock<mpsc::SyncSender<Option<Vec<u8>>>> = std::sync::OnceLock::new();

/// How long a signalled host has to close before it ends anyway (a script
/// holding the host, or an export, can outlast the signal's sender).
const CLOSE_LIMIT: Duration = Duration::from_secs(15);

/// Call first in `main`, before any thread exists: every thread inherits the
/// signals blocked, and one waits for them. A process that never takes
/// [`stdin`] (a client proxy) still ends at once, as before.
pub fn route_signals() {
    crate::platform::ignore_user_signals();
    // SAFETY: plain signal-set calls on a local set, before other threads.
    let set = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut set, signal);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    };
    let _ = std::thread::Builder::new()
        .name("pm-host-signals".into())
        .spawn(move || {
            let mut heard = false;
            loop {
                let mut signal = 0;
                // SAFETY: waits on the blocked set built above.
                if unsafe { libc::sigwait(&set, &mut signal) } != 0 {
                    continue;
                }
                // A second signal, or nothing to close: end now.
                let Some(stop) = STOP.get().filter(|_| !heard) else {
                    crate::quit_limit::stop_jobs_and_exit(0);
                };
                heard = true;
                eprintln!("Powermove host: signal {signal}, closing its projects");
                let _ = stop.try_send(None);
                std::thread::spawn(|| {
                    std::thread::sleep(CLOSE_LIMIT);
                    eprintln!("Powermove host: still closing after {CLOSE_LIMIT:?}; ending");
                    crate::quit_limit::stop_jobs_and_exit(1);
                });
            }
        });
}

/// The host's stdin. It reads as end-of-file once stdin ends or a signal
/// [`route_signals`] waits for arrives.
pub fn stdin() -> std::io::BufReader<Input> {
    let (tx, rx) = mpsc::sync_channel(8);
    let forward = tx.clone();
    // One input per process: a second would never see the signal.
    let _ = STOP.set(tx);
    let _ = std::thread::Builder::new()
        .name("pm-host-stdin".into())
        .spawn(move || {
            let mut stdin = std::io::stdin().lock();
            loop {
                let mut chunk = vec![0; 64 * 1024];
                match stdin.read(&mut chunk) {
                    Ok(0) | Err(_) => {
                        let _ = forward.send(None);
                        return;
                    }
                    Ok(n) => {
                        chunk.truncate(n);
                        if forward.send(Some(chunk)).is_err() {
                            return;
                        }
                    }
                }
            }
        });
    std::io::BufReader::new(Input {
        chunks: rx,
        chunk: Vec::new(),
        at: 0,
        ended: false,
    })
}

pub struct Input {
    chunks: mpsc::Receiver<Option<Vec<u8>>>,
    chunk: Vec<u8>,
    at: usize,
    ended: bool,
}
impl Read for Input {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.at == self.chunk.len() {
            if self.ended {
                return Ok(0);
            }
            match self.chunks.recv() {
                Ok(Some(chunk)) => {
                    self.chunk = chunk;
                    self.at = 0;
                }
                Ok(None) | Err(_) => self.ended = true,
            }
        }
        let n = out.len().min(self.chunk.len() - self.at);
        out[..n].copy_from_slice(&self.chunk[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;

    #[test]
    fn a_stop_reads_as_end_of_file_after_what_came_before() {
        let (tx, rx) = mpsc::sync_channel(4);
        let mut input = std::io::BufReader::new(Input {
            chunks: rx,
            chunk: Vec::new(),
            at: 0,
            ended: false,
        });
        tx.send(Some(b"{\"a\":1}\n{\"b\"".to_vec())).unwrap();
        tx.send(Some(b":2}\n".to_vec())).unwrap();
        tx.send(None).unwrap();
        tx.send(Some(b"after\n".to_vec())).unwrap();
        let lines: Vec<String> = (&mut input).lines().map(Result::unwrap).collect();
        assert_eq!(lines, ["{\"a\":1}", "{\"b\":2}"]);
        let mut rest = String::new();
        assert_eq!(input.read_line(&mut rest).unwrap(), 0);
    }
}
