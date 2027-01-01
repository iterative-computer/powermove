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
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc;
use std::time::Duration;

static STOP: std::sync::OnceLock<mpsc::SyncSender<Option<Vec<u8>>>> = std::sync::OnceLock::new();

/// How long a signalled host has to close before it ends anyway (a script
/// holding the host, or an export, can outlast the signal's sender).
const CLOSE_LIMIT: Duration = Duration::from_secs(15);

/// Call first in `main`: TERM, INT and HUP go to one thread, which logs who
/// sent them and closes the input. A client proxy (a process that never takes
/// [`stdin`], or one inside a [`proxied_call`]) ends at once.
pub fn route_signals() {
    crate::platform::ignore_user_signals();
    // A handler that notes the signal and who sent it (`si_pid`, w227: an
    // eval host got TERM mid-run and nothing said from where) and wakes the
    // thread below through a pipe; everything else happens on that thread.
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: a plain pipe; the handler below only writes one byte to it.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return;
    }
    WAKE.store(fds[1], Ordering::SeqCst);
    // SAFETY: installs an async-signal-safe handler (atomics and write(2)).
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_signal as *const () as usize;
        action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
    let read = fds[0];
    let _ = std::thread::Builder::new()
        .name("pm-host-signals".into())
        .spawn(move || {
            loop {
                let mut byte = 0u8;
                // SAFETY: reads one byte from the pipe made above.
                let n = unsafe { libc::read(read, (&raw mut byte).cast(), 1) };
                if n != 1 {
                    continue;
                }
                let signal = SIGNAL.load(Ordering::SeqCst);
                let sender = SENDER.load(Ordering::SeqCst);
                // A second signal, or nothing to close: end now. So does a
                // call the app is running: it halts and rolls back a script
                // whose client is gone, and closing the input would wait.
                // Set before looking for a call, which looks for it in turn.
                let heard = HEARD.swap(true, Ordering::SeqCst);
                stop_others();
                let proxying = PROXIED.load(Ordering::SeqCst);
                let Some(stop) = STOP.get().filter(|_| !heard && !proxying) else {
                    eprintln!(
                        "Powermove host: signal {signal} from {}; ending now",
                        who(sender)
                    );
                    crate::quit_limit::stop_jobs_and_exit(0);
                };
                eprintln!(
                    "Powermove host: signal {signal} from {}, closing its projects",
                    who(sender)
                );
                let _ = stop.try_send(None);
                std::thread::spawn(|| {
                    std::thread::sleep(CLOSE_LIMIT);
                    eprintln!("Powermove host: still closing after {CLOSE_LIMIT:?}; ending");
                    crate::quit_limit::stop_jobs_and_exit(1);
                });
            }
        });
}
static OTHERS: std::sync::Mutex<Option<std::sync::Arc<pm_mcp::transport::Clients>>> =
    std::sync::Mutex::new(None);
/// The other clients of this host. A signal's sender doesn't wait for their
/// calls, which then halt and roll back rather than end with the process.
pub fn serves(others: std::sync::Arc<pm_mcp::transport::Clients>) {
    *OTHERS.lock().unwrap_or_else(|e| e.into_inner()) = Some(others);
    if HEARD.load(Ordering::SeqCst) {
        stop_others();
    }
}
fn stop_others() {
    if let Some(others) = &*OTHERS.lock().unwrap_or_else(|e| e.into_inner()) {
        others.leave();
    }
}
/// The client is gone: it closed this process's input and no longer reads its
/// output. Input that merely ended may be a batch whose answers are awaited.
struct Client {
    gone: bool,
    /// Set for the call that is running, which halts and rolls back.
    running: Option<std::sync::Arc<AtomicBool>>,
    /// When the person had this process's work stopped. What the client had
    /// already sent behind it doesn't run either, for as long as the app waits.
    stopped: Option<std::time::Instant>,
}
static CLIENT: std::sync::Mutex<Client> = std::sync::Mutex::new(Client {
    gone: false,
    running: None,
    stopped: None,
});
impl Client {
    fn stopping(&self) -> bool {
        self.stopped
            .is_some_and(|at| at.elapsed() < pm_mcp::transport::STOP_WAIT)
    }
}
/// Held while this process works on a call itself.
pub struct HostedCall(());
/// Refused shortly after a stop.
pub fn hosted_call(lost: Option<std::sync::Arc<AtomicBool>>) -> pm_mcp::Result<HostedCall> {
    let mut client = CLIENT.lock().unwrap_or_else(|e| e.into_inner());
    if client.stopping() {
        return Err(pm_mcp::Error::invalid(
            "The person stopped this agent's task in Powermove, so this call did not run.",
        ));
    }
    if let Some(lost) = &lost {
        // Set or cleared: the flag outlives the call that was stopped.
        lost.store(client.gone, Ordering::Release);
    }
    client.running = lost;
    Ok(HostedCall(()))
}
impl Drop for HostedCall {
    fn drop(&mut self) {
        CLIENT.lock().unwrap_or_else(|e| e.into_inner()).running = None;
    }
}
/// The person has the app stop what this process works on for its client,
/// which stays: a script halts and rolls back.
pub fn stop_hosted_call() {
    let mut client = CLIENT.lock().unwrap_or_else(|e| e.into_inner());
    client.stopped = Some(std::time::Instant::now());
    if let Some(lost) = &client.running {
        eprintln!("Powermove host: the app was told not to wait; stopping the call");
        lost.store(true, Ordering::Release);
    }
}
/// Whether the person just had this process's work stopped.
pub fn stopping() -> bool {
    CLIENT.lock().unwrap_or_else(|e| e.into_inner()).stopping()
}
/// The library was let go of: a stop says nothing about work after that.
pub fn stop_is_over() {
    CLIENT.lock().unwrap_or_else(|e| e.into_inner()).stopped = None;
}
/// Whether nobody reads what is written to `fd`, a pipe or a socket.
fn unread(fd: libc::c_int) -> bool {
    let mut poll = libc::pollfd {
        fd,
        // macOS reports no closed reader when asked for nothing, and takes a
        // half-closed socket for a closed one when asked for POLLHUP.
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: one valid pollfd, and no wait.
    unsafe { libc::poll(&raw mut poll, 1, 0) == 1 && poll.revents & (libc::POLLHUP | libc::POLLERR) != 0 }
}
/// After the input ended, until this process does.
fn watch_client() {
    while !unread(libc::STDOUT_FILENO) {
        std::thread::sleep(Duration::from_millis(500));
    }
    let mut client = CLIENT.lock().unwrap_or_else(|e| e.into_inner());
    client.gone = true;
    if let Some(lost) = &client.running {
        eprintln!("Powermove host: the MCP client is gone; stopping its call");
        lost.store(true, Ordering::Release);
    }
}
static WAKE: AtomicI32 = AtomicI32::new(-1);
static PROXIED: AtomicBool = AtomicBool::new(false);
static HEARD: AtomicBool = AtomicBool::new(false);

/// Held while this process waits for the running app: to work on a call, or
/// only to answer. Not nested.
pub struct ProxiedCall(());
pub fn proxied_call() -> ProxiedCall {
    PROXIED.store(true, Ordering::SeqCst);
    // Told to end already: the app never gets this call.
    if HEARD.load(Ordering::SeqCst) {
        crate::quit_limit::stop_jobs_and_exit(0);
    }
    ProxiedCall(())
}
impl Drop for ProxiedCall {
    fn drop(&mut self) {
        PROXIED.store(false, Ordering::SeqCst);
    }
}
static SIGNAL: AtomicI32 = AtomicI32::new(0);
static SENDER: AtomicI32 = AtomicI32::new(0);
extern "C" fn on_signal(signal: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
    // SAFETY: the kernel passes a valid siginfo for an SA_SIGINFO handler.
    let pid = if info.is_null() {
        0
    } else {
        #[cfg(target_os = "macos")]
        let pid = unsafe { (*info).si_pid };
        #[cfg(not(target_os = "macos"))]
        let pid = unsafe { (*info).si_pid() };
        pid
    };
    SIGNAL.store(signal, Ordering::SeqCst);
    SENDER.store(pid, Ordering::SeqCst);
    let byte = 1u8;
    // SAFETY: write(2) is async-signal-safe; the pipe outlives the process.
    unsafe { libc::write(WAKE.load(Ordering::SeqCst), (&raw const byte).cast(), 1) };
}
/// "pid 123 (/path/of/it, parent 45)" for a signal's sender, as far as it
/// can still be read.
fn who(pid: libc::c_int) -> String {
    if pid <= 0 {
        return "an unknown sender (the kernel or a terminal)".into();
    }
    #[cfg(target_os = "macos")]
    let (name, parent) = {
        let mut path = [0u8; 4096];
        // SAFETY: proc_pidpath writes at most the buffer's length.
        let n = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
        let name = if n > 0 {
            String::from_utf8_lossy(&path[..n as usize]).into_owned()
        } else {
            "gone".into()
        };
        // SAFETY: a plain struct out-parameter for proc_pidinfo.
        let parent = unsafe {
            let mut info: libc::proc_bsdinfo = std::mem::zeroed();
            let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
            (libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) == size)
                .then_some(info.pbi_ppid)
        };
        (name, parent)
    };
    #[cfg(not(target_os = "macos"))]
    let (name, parent) = {
        let of = std::path::Path::new("/proc").join(pid.to_string());
        let name = std::fs::read_link(of.join("exe")).map_or_else(|_| "gone".into(), |path| path.to_string_lossy().into_owned());
        let status = std::fs::read_to_string(of.join("status")).unwrap_or_default();
        let parent = status.lines().find_map(|line| line.strip_prefix("PPid:")?.trim().parse::<u32>().ok());
        (name, parent)
    };
    match parent {
        Some(ppid) => format!("pid {pid} ({name}, parent {ppid})"),
        None => format!("pid {pid} ({name})"),
    }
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
                        // Calls sent before may fill the queue for long.
                        let _ = std::thread::Builder::new()
                            .name("pm-host-client".into())
                            .spawn(watch_client);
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
pub(crate) mod tests {
    use super::*;
    use std::io::BufRead;

    /// Runs `test` (its full name) again in a process of its own, for what a
    /// process has once: true in that one. Here, how it ended.
    pub(crate) fn alone(test: &str) -> Result<(), std::process::ExitStatus> {
        const ALONE: &str = "PM_TEST_ALONE";
        if std::env::var(ALONE).is_ok_and(|name| name == test) {
            return Ok(());
        }
        Err(std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(ALONE, test)
            .status()
            .unwrap())
    }
    /// A signal heard just before a call: the app never gets that call, and
    /// this process doesn't wait for its answer.
    #[test]
    fn a_signal_heard_before_a_proxied_call_ends_the_process_first() {
        const SENT: i32 = 101;
        match alone("headless_input::tests::a_signal_heard_before_a_proxied_call_ends_the_process_first") {
            Ok(()) => {
                HEARD.store(true, Ordering::SeqCst);
                let _call = proxied_call();
                std::process::exit(SENT);
            }
            Err(ended) => assert_eq!(ended.code(), Some(0), "the call was sent"),
        }
    }
    /// The person stops an agent's task and quits the app before it had the
    /// library: the agent's connection stays, and works again.
    #[test]
    fn a_stop_ends_what_was_sent_and_no_later_call() {
        const NAME: &str = "headless_input::tests::a_stop_ends_what_was_sent_and_no_later_call";
        if let Err(ended) = alone(NAME) {
            return assert!(ended.success());
        }
        let lost = std::sync::Arc::new(AtomicBool::new(false));
        let runs = || hosted_call(Some(lost.clone())).is_ok_and(|_call| !lost.load(Ordering::Acquire));
        assert!(runs());
        let running = hosted_call(Some(lost.clone())).unwrap();
        stop_hosted_call();
        assert!(lost.load(Ordering::Acquire), "the running call");
        drop(running);
        assert!(hosted_call(None).is_err(), "one sent behind it, of any kind");
        // The app gave up, or quit.
        let before = std::time::Instant::now().checked_sub(pm_mcp::transport::STOP_WAIT);
        CLIENT.lock().unwrap().stopped = Some(before.unwrap());
        assert!(runs(), "a later one");
        // The app has the library.
        stop_hosted_call();
        stop_is_over();
        assert!(runs(), "one after the library was let go of");
        CLIENT.lock().unwrap().gone = true;
        assert!(!runs(), "nobody reads its answer");
    }
    #[test]
    fn output_is_unread_only_once_its_reader_closed() {
        use std::os::fd::AsRawFd as _;
        let (reader, writer) = std::io::pipe().unwrap();
        assert!(!unread(writer.as_raw_fd()));
        drop(reader);
        assert!(unread(writer.as_raw_fd()));
        let (theirs, ours) = std::os::unix::net::UnixStream::pair().unwrap();
        theirs.shutdown(std::net::Shutdown::Write).unwrap();
        assert!(!unread(ours.as_raw_fd()), "it still reads the answers");
        drop(theirs);
        assert!(unread(ours.as_raw_fd()));
    }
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
