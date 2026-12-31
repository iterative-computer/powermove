//! Newline-delimited JSON-RPC stdio and the shipped authenticated IPv4
//! loopback bridge ({id,method,name,arguments}, discovered by connection.json).
use crate::{Automation, Error, McpSession, Result, failure};
use serde_json::{Value, json};
use std::os::unix::{
    fs::{DirBuilderExt, OpenOptionsExt},
    net::{UnixListener, UnixStream},
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
pub(crate) const MAX_LINE: usize = 2 * 1024 * 1024;

/// macOS `sun_path` holds 104 bytes, its terminator included.
const SUN_PATH: usize = 104;
static WORKING_DIRECTORY: Mutex<()> = Mutex::new(());

/// Binds or connects the socket at `path`. A path too long for `sun_path`
/// (the eval runner's run folders are deep, and its sandbox allows sockets
/// only inside them) is reached by its name from its own folder; the working
/// directory changes only under a process-wide lock and is put back at once.
fn at_socket<T>(path: &Path, op: impl FnOnce(&Path) -> std::io::Result<T>) -> std::io::Result<T> {
    if path.as_os_str().len() < SUN_PATH {
        return op(path);
    }
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return op(path);
    };
    let _held = WORKING_DIRECTORY.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::current_dir()?;
    std::env::set_current_dir(folder)?;
    let result = op(Path::new(name));
    std::env::set_current_dir(previous)?;
    result
}

enum Listener {
    Tcp(TcpListener),
    Unix(UnixListener),
}

#[cfg(unix)]
impl Listener {
    fn raw_fd(&self) -> std::os::unix::io::RawFd {
        use std::os::unix::io::AsRawFd;
        match self {
            Self::Tcp(l) => l.as_raw_fd(),
            Self::Unix(l) => l.as_raw_fd(),
        }
    }
}

/// Self-pipe used to wake `libc::poll` on shutdown or handoff with zero idle
/// polling wakeups (replaces the old 100 Hz `park_timeout(10ms)` loop).
#[cfg(unix)]
struct WakePipe {
    read_fd: std::os::unix::io::RawFd,
    write_fd: std::os::unix::io::RawFd,
}

#[cfg(unix)]
impl WakePipe {
    fn new() -> std::io::Result<Self> {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` is a valid 2-element array for POSIX `pipe`.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        for &fd in &fds {
            // SAFETY: valid freshly opened pipe fds.
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                if flags >= 0 {
                    let _ = libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                }
                let fd_flags = libc::fcntl(fd, libc::F_GETFD);
                if fd_flags >= 0 {
                    let _ = libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC);
                }
            }
        }
        Ok(Self {
            read_fd: fds[0],
            write_fd: fds[1],
        })
    }

    fn wake(&self) {
        let byte: u8 = 1;
        // SAFETY: writing 1 byte to a nonblocking pipe fd is async-signal-safe and lock-free.
        unsafe {
            let _ = libc::write(self.write_fd, &byte as *const u8 as *const libc::c_void, 1);
        }
    }

    fn drain(&self) {
        let mut buf = [0u8; 32];
        // SAFETY: nonblocking read from our owned pipe read end.
        while unsafe { libc::read(self.read_fd, buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
    }

    fn wait_ready(&self, listener_fd: std::os::unix::io::RawFd) {
        let mut fds = [
            libc::pollfd {
                fd: listener_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: self.read_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: `fds` points to 2 valid `pollfd` structs; blocks until a
        // client connects or `wake()` writes to the self-pipe.
        let _ = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
        if fds[1].revents & libc::POLLIN != 0 {
            self.drain();
        }
    }
}

#[cfg(unix)]
impl Drop for WakePipe {
    fn drop(&mut self) {
        // SAFETY: we exclusively own both descriptors for the lifetime of `WakePipe`.
        unsafe {
            let _ = libc::close(self.read_fd);
            let _ = libc::close(self.write_fd);
        }
    }
}

enum Stream {
    Tcp(TcpStream),
    Unix(UnixStream),
}

macro_rules! socket {
    ($socket:expr, $stream:ident => $call:expr) => {
        match $socket {
            Stream::Tcp($stream) => $call,
            Stream::Unix($stream) => $call,
        }
    };
}

impl Stream {
    fn try_clone(&self) -> std::io::Result<Self> {
        match self {
            Self::Tcp(stream) => stream.try_clone().map(Self::Tcp),
            Self::Unix(stream) => stream.try_clone().map(Self::Unix),
        }
    }

    fn set_nonblocking(&self, enabled: bool) -> std::io::Result<()> {
        socket!(self, stream => stream.set_nonblocking(enabled))
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        socket!(self, stream => stream.set_read_timeout(timeout))
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        socket!(self, stream => stream.set_write_timeout(timeout))
    }

    fn shutdown(&self, how: std::net::Shutdown) -> std::io::Result<()> {
        socket!(self, stream => stream.shutdown(how))
    }

    fn fd(&self) -> std::os::fd::RawFd {
        use std::os::fd::AsRawFd;
        socket!(self, stream => stream.as_raw_fd())
    }

    /// Whether the other end has closed. Nothing is read, and an open
    /// connection with nothing to say answers at once.
    fn peer_closed(&self) -> bool {
        let mut byte = 0u8;
        loop {
            // SAFETY: peeks at most one byte into a local; nothing is consumed.
            let n = unsafe {
                libc::recv(self.fd(), (&raw mut byte).cast(), 1, libc::MSG_PEEK | libc::MSG_DONTWAIT)
            };
            if n >= 0 {
                return n == 0;
            }
            match std::io::Error::last_os_error().kind() {
                std::io::ErrorKind::Interrupted => {}
                kind => return kind != std::io::ErrorKind::WouldBlock,
            }
        }
    }
}

/// While a call runs, watches its client: an end of its socket (the agent's
/// process died, or its harness killed it) sets `lost`, which halts a running
/// script so it rolls back as a failed one does (w223). Data from the client
/// ends the watch; nothing is read. Dropping the watch ends it.
///
/// The watch waits on the client and on its own `wake` socket, so a finished
/// call ends it at once. (It used to poll in 200 ms slices, and every tool
/// call's reply waited for the slice to run out.)
struct ClientWatch {
    wake: Option<UnixStream>,
    worker: Option<thread::JoinHandle<()>>,
}
impl ClientWatch {
    fn start(stream: &Stream, lost: Arc<AtomicBool>) -> Self {
        let fd = stream.fd();
        let Ok((wake, woken)) = UnixStream::pair() else {
            return Self { wake: None, worker: None };
        };
        // The fd outlives the watch: the connection keeps its stream until
        // after the call this watch belongs to returns and joins it.
        let worker = thread::Builder::new()
            .name("mcp-client-watch".into())
            .spawn(move || {
                use std::os::fd::AsRawFd as _;
                loop {
                    let mut polls = [fd, woken.as_raw_fd()].map(|fd| libc::pollfd {
                        fd,
                        events: libc::POLLIN,
                        revents: 0,
                    });
                    // SAFETY: two valid pollfds; the connection holds `fd`
                    // open and this thread owns `woken`.
                    let ready = unsafe { libc::poll(polls.as_mut_ptr(), 2, -1) };
                    if ready < 0
                        && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
                    {
                        continue;
                    }
                    // The call returned (its end of `wake` closed).
                    if ready < 0 || polls[1].revents != 0 {
                        return;
                    }
                    let mut byte = 0u8;
                    // SAFETY: peeks at most one byte into a local; nothing is consumed.
                    let n = unsafe {
                        libc::recv(fd, (&raw mut byte).cast(), 1, libc::MSG_PEEK | libc::MSG_DONTWAIT)
                    };
                    let would_block = n < 0
                        && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock;
                    if n == 0 || (n < 0 && !would_block) {
                        lost.store(true, Ordering::Release);
                    }
                    if !would_block {
                        return;
                    }
                }
            })
            .ok();
        Self { wake: Some(wake), worker }
    }
}
impl Drop for ClientWatch {
    fn drop(&mut self) {
        drop(self.wake.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        socket!(self, stream => stream.read(buf))
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        socket!(self, stream => stream.write(buf))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        socket!(self, stream => stream.flush())
    }
}

impl Listener {
    fn accept(&self) -> std::io::Result<Stream> {
        match self {
            Self::Tcp(listener) => listener.accept().map(|(stream, _)| Stream::Tcp(stream)),
            Self::Unix(listener) => listener.accept().map(|(stream, _)| Stream::Unix(stream)),
        }
    }
}

fn descriptor_lock(directory: &Path) -> std::io::Result<std::fs::File> {
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(directory.join("connection.lock"))?;
    // Serialize recovery and publication across processes. The OS releases this
    // lock on a crash; leave the lock file in place so all starters lock one inode.
    lock.lock()?;
    Ok(lock)
}

/// Held by a helper from the moment it agrees to hand the library over, or
/// its client left, until it has let go: a call or an export it is working on
/// can take minutes. It no longer listens
/// then, and without this would pass for one that never learned to hand over.
/// The OS releases it on a crash.
fn handoff_lock(directory: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(directory.join("handoff.lock"))
}

/// Marks this process as handing `profile`'s library over, or finishing with
/// it, until the result is dropped. Someone asking holds the lock for a moment,
/// so this tries again; another part of this process that hands over may hold
/// it for long, and marks it for both. `stop` runs if the person has the app
/// stop what still keeps the library ([`stop_headless_host`]).
pub fn mark_handing_over(profile: &Path, stop: impl Fn() + Send + 'static) -> Option<HandingOver> {
    let directory = profile.join("mcp");
    let lock = handoff_lock(&directory).ok()?;
    for _ in 0..20 {
        match lock.try_lock() {
            Ok(()) => {
                let (over, ended) = std::sync::mpsc::channel::<()>();
                let _ = thread::Builder::new()
                    .name("mcp-stop-watch".into())
                    .spawn(move || {
                        while ended.recv_timeout(Duration::from_millis(100))
                            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                        {
                            if take_stop_request(&directory) {
                                stop();
                            }
                        }
                    });
                return Some(HandingOver {
                    _lock: lock,
                    _over: over,
                });
            }
            Err(std::fs::TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
            Err(std::fs::TryLockError::Error(_)) => return None,
        }
    }
    None
}

/// See [`mark_handing_over`].
pub struct HandingOver {
    _lock: std::fs::File,
    /// Ends the watch for a request to stop.
    _over: std::sync::mpsc::Sender<()>,
}

/// Names the helper that is to stop its work. A file, because a helper that
/// hands over no longer listens.
const STOP_REQUEST: &str = "handoff.stop";
/// A request the app left behind says nothing about later work.
const STOP_REQUEST_AGE: Duration = Duration::from_secs(30);

fn stop_request_is_for(file: &Path, pid: u32) -> bool {
    std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .is_some_and(|request| request["pid"] == pid)
}

/// Whether this process was asked to stop its work, once per request.
fn take_stop_request(directory: &Path) -> bool {
    let file = directory.join(STOP_REQUEST);
    if !stop_request_is_for(&file, std::process::id()) {
        return false;
    }
    let recent = std::fs::metadata(&file)
        .and_then(|meta| meta.modified())
        .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < STOP_REQUEST_AGE));
    std::fs::remove_file(&file).is_ok() && recent
}

fn is_handing_over(directory: &Path) -> bool {
    handoff_lock(directory)
        .is_ok_and(|lock| matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
}

fn pid_is_dead(pid: i32) -> bool {
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    // SAFETY: a positive pid and signal zero only probe existence. ESRCH is 3
    // on both supported hosts (Darwin and Linux). EPERM/unknown errors are live.
    unsafe { kill(pid, 0) == -1 && std::io::Error::last_os_error().raw_os_error() == Some(3) }
}

fn descriptor_is_stale(bytes: &[u8]) -> bool {
    let Ok(descriptor) = serde_json::from_slice::<Value>(bytes) else {
        return true;
    };
    let pid = descriptor["pid"]
        .as_u64()
        .and_then(|n| i32::try_from(n).ok())
        .filter(|pid| *pid > 0);
    if pid.is_some_and(pid_is_dead) {
        return true;
    }
    let port = descriptor["port"]
        .as_u64()
        .and_then(|n| u16::try_from(n).ok())
        .filter(|port| *port > 0);
    if let Some(port) = port {
        let address = (std::net::Ipv4Addr::LOCALHOST, port).into();
        // N3/N7: only an explicit refusal proves a recorded endpoint is gone.
        // Timeouts and other uncertain failures must not evict a possible owner.
        return TcpStream::connect_timeout(&address, Duration::from_millis(250))
            .is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused);
    }
    // An unusable record with neither owner nor endpoint cannot serve clients.
    // A recognizable live/unknown pid is preserved even if its port is corrupt.
    pid.is_none()
}

fn recover_descriptor(file: &Path) -> Result<()> {
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if !descriptor_is_stale(&bytes) {
        return Err(Error::invalid(
            "MCP descriptor already exists; stop its owner before starting another host",
        ));
    }
    let directory = file.parent().expect("descriptor directory");
    let mut timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    loop {
        let archive = directory.join(format!("connection.stale-{timestamp}.json"));
        // N4: preserve the exact bytes, including corrupt records, and never
        // overwrite a prior archive even if the clock repeats or moves backwards.
        match std::fs::hard_link(file, archive) {
            Ok(()) => break,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => timestamp += 1,
            Err(e) => return Err(e.into()),
        }
    }
    std::fs::File::open(directory)?.sync_all()?;
    std::fs::remove_file(file)?;
    Ok(())
}

/// Probe before choosing proxy versus headless mode. A leftover descriptor is
/// not evidence of a running app. Use the same publication lock and conservative
/// PID/socket checks as server startup; uncertain owners are left untouched.
pub fn has_running_host(profile: &Path) -> Result<bool> {
    let directory = profile.join("mcp");
    if !directory.try_exists()? {
        return Ok(false);
    }
    let _publication = descriptor_lock(&directory)?;
    let file = directory.join("connection.json");
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    if !descriptor_is_stale(&bytes) {
        return Ok(true);
    }
    recover_descriptor(&file)?;
    Ok(false)
}

/// What `initialize` tells a client's model: every agent's instructions, and
/// for Codex the call it can't see. A run Powermove launched has them in its
/// prompt already, and would be sent them twice with every request.
pub fn client_instructions(agent_run: bool, client: Option<&str>) -> Option<String> {
    if agent_run {
        return None;
    }
    Some(if client.is_some_and(|name| name.to_lowercase().starts_with("codex")) {
        format!("{}\n{}", pm_agents::AGENT_INSTRUCTIONS, pm_agents::codex_calls())
    } else {
        pm_agents::AGENT_INSTRUCTIONS.to_owned()
    })
}
pub trait ToolConnection {
    /// The grant token of the provider run whose tool server this is, if any.
    fn bind_agent_run(&mut self, _token: &str) {}
    /// The client's own name and version (`initialize`'s `clientInfo`).
    fn bind_client(&mut self, _name: &str, _version: &str) {}
    /// What `initialize` tells the client's model.
    fn instructions(&self) -> Option<String> {
        Some(pm_agents::AGENT_INSTRUCTIONS.to_owned())
    }
    fn list(&mut self) -> Result<Value>;
    fn invoke(&mut self, name: &str, args: Value) -> Result<Value>;
    /// [`Self::invoke`], with the call's progress lines (`pm.progress`)
    /// handed to `on` while it runs, where the connection carries them.
    fn invoke_progress(&mut self, name: &str, args: Value, _on: &mut dyn FnMut(Value)) -> Result<Value> {
        self.invoke(name, args)
    }
    /// Where the next calls' progress lines go (None: nowhere).
    fn set_progress(&mut self, _sink: Option<Box<dyn FnMut(Value) + Send>>) {}
    fn disconnect(&mut self) -> Result<()>;
    /// Set when the client is gone while a call runs: a script halts and
    /// rolls back. `None`: this connection does not watch.
    fn lost_flag(&self) -> Option<Arc<AtomicBool>> {
        None
    }
}
impl ToolConnection for McpSession {
    fn bind_agent_run(&mut self, run: &str) {
        self.set_agent_run(run);
    }
    fn bind_client(&mut self, name: &str, version: &str) {
        self.set_client(name, version);
    }
    fn instructions(&self) -> Option<String> {
        self.client_instructions()
    }
    fn list(&mut self) -> Result<Value> {
        Ok(self.tools())
    }
    fn invoke(&mut self, name: &str, args: Value) -> Result<Value> {
        Ok(self.call(name, args))
    }
    fn set_progress(&mut self, sink: Option<Box<dyn FnMut(Value) + Send>>) {
        self.progress_sink = sink;
    }
    fn disconnect(&mut self) -> Result<()> {
        self.close()
    }
    fn lost_flag(&self) -> Option<Arc<AtomicBool>> {
        Some(self.connection_lost())
    }
}
pub struct Rpc<T: ToolConnection = McpSession> {
    session: T,
    initialized: bool,
}
impl<T: ToolConnection> Rpc<T> {
    pub fn new(session: T) -> Self {
        Self {
            session,
            initialized: false,
        }
    }
    pub fn handle(&mut self, m: Value) -> Option<Value> {
        self.handle_with(m, &mut |_| {})
    }
    /// [`Self::handle`], writing a `tools/call`'s progress notifications
    /// through `notify` while it runs when the client asked for them
    /// (`_meta.progressToken`).
    pub fn handle_with(&mut self, m: Value, notify: &mut dyn FnMut(Value)) -> Option<Value> {
        let error = |id: Value, code: i32, message: &str| {
            Some(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
        };
        if !m.is_object() || m["jsonrpc"] != "2.0" || !m["method"].is_string() {
            return error(
                m.get("id").cloned().unwrap_or(Value::Null),
                -32600,
                "Invalid Request",
            );
        }
        let id = m.get("id")?.clone();
        if !id.is_string() && !id.is_number() {
            return error(Value::Null, -32600, "Invalid request id");
        }
        let result = match m["method"].as_str().unwrap() {
            "initialize" => {
                if self.initialized {
                    return error(id, -32600, "Already initialized");
                }
                self.initialized = true;
                let client = &m["params"]["clientInfo"];
                if let Some(name) = client["name"].as_str() {
                    self.session.bind_client(name, client["version"].as_str().unwrap_or_default());
                }
                let versions = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
                let version = m["params"]["protocolVersion"]
                    .as_str()
                    .filter(|v| versions.contains(v))
                    .unwrap_or(versions[0]);
                let mut opened = json!({"protocolVersion":version,"capabilities":{"tools":{"listChanged":false}},"serverInfo":{"name":"powermove","version":"1.0.0"}});
                if let Some(instructions) = self.session.instructions() {
                    opened["instructions"] = json!(instructions);
                }
                opened
            }
            "ping" => json!({}),
            _ if !self.initialized => {
                return error(id, -32000, "Initialize Powermove before using tools");
            }
            "tools/list" => match self.session.list() {
                Ok(tools) => json!({"tools":tools}),
                Err(e) => return error(id, -32603, &e.message),
            },
            "tools/call" => {
                let args = m["params"]
                    .get("arguments")
                    .filter(|v| !v.is_null())
                    .cloned()
                    .unwrap_or(json!({}));
                if !args.is_object() || !m["params"]["name"].is_string() {
                    return error(id, -32602, "Invalid tool arguments");
                }
                let name = m["params"]["name"].as_str().unwrap();
                let token = m["params"]["_meta"]["progressToken"].clone();
                let outcome = if token.is_string() || token.is_number() {
                    let mut n = 0u64;
                    self.session.invoke_progress(name, args, &mut |p| {
                        n += 1;
                        notify(json!({"jsonrpc":"2.0","method":"notifications/progress",
                            "params":{"progressToken":token,"progress":n,"message":p["message"]}}));
                    })
                } else {
                    self.session.invoke(name, args)
                };
                match outcome
                {
                    Ok(v) => v,
                    Err(e) => failure(e),
                }
            }
            _ => return error(id, -32601, "Method not found"),
        };
        Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
    }
    pub(crate) fn initialized(&self) -> bool {
        self.initialized
    }
    pub(crate) fn session_mut(&mut self) -> &mut T {
        &mut self.session
    }

    pub fn close(&mut self) -> Result<()> {
        self.session.disconnect()
    }
}
pub(crate) fn line(reader: &mut impl BufRead) -> std::io::Result<Option<Vec<u8>>> {
    line_within(reader, MAX_LINE, "MCP request exceeds 2 MiB")
}
/// The host's replies carry images (render_frames, contact sheets, panel
/// captures) and are bounded by the tools that make them, not by the 2 MiB
/// request cap: two 960 px renders overflowed it, and the bridge then dropped
/// the agent's session.
pub(crate) const MAX_REPLY: usize = 256 * 1024 * 1024;
pub(crate) fn reply_line(reader: &mut impl BufRead) -> std::io::Result<Option<Vec<u8>>> {
    line_within(reader, MAX_REPLY, "MCP reply exceeds 256 MiB")
}
fn line_within(
    reader: &mut impl BufRead,
    limit: usize,
    too_long: &str,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut bytes = vec![];
    let n = reader
        .take((limit + 1) as u64)
        .read_until(b'\n', &mut bytes)?;
    if n == 0 {
        return Ok(None);
    }
    if bytes.len() > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            too_long.to_owned(),
        ));
    }
    Ok(Some(bytes))
}
pub(crate) fn write_json(writer: &mut impl Write, value: &Value) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    writer.write_all(&bytes)?;
    writer.flush()
}
pub fn serve_stdio<T: ToolConnection>(
    reader: impl BufRead,
    mut writer: impl Write,
    session: T,
) -> Result<()> {
    let mut reader = reader;
    let mut rpc = Rpc::new(session);
    loop {
        let bytes = match line(&mut reader) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => break,
            Err(e) => {
                write_json(
                    &mut writer,
                    &json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"MCP request exceeds 2 MiB"}}),
                )?;
                return Err(e.into());
            }
        };
        if bytes.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let response = match serde_json::from_slice(&bytes) {
            Ok(m) => rpc.handle_with(m, &mut |n| {
                let _ = write_json(&mut writer, &n);
            }),
            Err(_) => Some(
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
            ),
        };
        if let Some(value) = response {
            write_json(&mut writer, &value)?;
        }
    }
    rpc.close()
}
fn random_hex() -> Result<String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
fn constant_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |diff, (a, b)| diff | (a ^ b))
        == 0
}
/// Role advertised in `mcp/connection.json`. Only a `HeadlessMcp` host
/// accepts authenticated library-lock handoff requests from the GUI app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostRole {
    App,
    HeadlessMcp,
}
impl HostRole {
    const fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::HeadlessMcp => "mcp-headless",
        }
    }
}

/// Callbacks run when the GUI app asks a headless MCP host to yield
/// `store/library.lock` and its MCP descriptor.
pub trait HandoffHandler: Send + Sync + 'static {
    /// Checked before stopping the listener; returning `Err` refuses handoff
    /// without disconnecting existing clients or removing `connection.json`.
    fn check(&self) -> Result<()> {
        Ok(())
    }
    /// The person chose not to wait for what [`Self::check`] refuses over or
    /// [`Self::release`] waits for: stop it. Runs beside either.
    fn stop(&self) {}
    /// Called after the listener has stopped accepting and all other client
    /// connections have finished their call and disconnected, to flush state and release `library.lock`.
    fn release(&self) -> Result<()>;
}

/// Outcome of asking a headless MCP host to hand off ownership to the GUI app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffOutcome {
    /// No live headless MCP host owns the descriptor (either none is running
    /// or a full GUI app already owns it).
    NoHeadlessHost,
    /// A headless MCP host released `library.lock` and removed its descriptor.
    HandedOff,
    /// A headless MCP host's call or export is still running, or the host
    /// doesn't answer. It keeps the library until that ends and must be left alone, unless the person says
    /// otherwise ([`stop_headless_host`]).
    StillWorking,
}

fn remove_own_descriptor(file: &Path, instance: &str) {
    if let Ok(_publication) = descriptor_lock(file.parent().expect("descriptor directory"))
        && std::fs::read(file)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .is_some_and(|v| v["instanceId"] == instance)
    {
        let _ = std::fs::remove_file(file);
    }
}

/// The connections of a host. A helper that lets go of the library, or whose
/// own client left, first lets the others finish the call they are in.
pub struct Clients {
    state: Mutex<ClientsState>,
    /// Not in the app: what runs in it must never keep it from quitting.
    finishes: bool,
}
#[derive(Default)]
struct ClientsState {
    served: std::collections::HashMap<u64, Served>,
    /// No further call begins.
    closing: bool,
    /// When the person had this host's work stopped ([`Clients::stop`]).
    stopped: Option<Instant>,
}
fn changing_hands() -> Error {
    Error::invalid(
        "Powermove's library is changing hands, so this call did not run. Try again once the other agents' calls are done.",
    )
}
struct Served {
    stream: Stream,
    call: Option<Call>,
}
enum Call {
    /// With what halts it.
    Running(Option<Arc<AtomicBool>>),
    /// Its answer is on the way, to a client that may never read it.
    Answering,
}
impl Clients {
    fn state(&self) -> std::sync::MutexGuard<'_, ClientsState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Refused once the library goes, and shortly after a stop.
    fn begin(&self, id: u64, lost: Option<Arc<AtomicBool>>) -> Result<()> {
        if !self.finishes {
            return Ok(());
        }
        let mut state = self.state();
        if state.closing {
            return Err(changing_hands());
        }
        if state.stopped.is_some_and(|at| at.elapsed() < STOP_WAIT) {
            return Err(Error::invalid(
                "The person stopped this agent's task in Powermove, so this call did not run.",
            ));
        }
        // It says nothing about this call ([`Self::finish`]).
        state.stopped = None;
        if let Some(lost) = &lost {
            // It outlives the call that was stopped.
            lost.store(false, Ordering::Release);
        }
        if let Some(served) = state.served.get_mut(&id) {
            served.call = Some(Call::Running(lost));
        }
        Ok(())
    }
    fn answering(&self, id: u64) {
        if let Some(served) = self.state().served.get_mut(&id)
            && served.call.is_some()
        {
            served.call = Some(Call::Answering);
        }
    }
    /// The answer is sent. Whether the connection ends with it.
    fn end(&self, id: u64) -> bool {
        let mut state = self.state();
        if let Some(served) = state.served.get_mut(&id) {
            served.call = None;
        }
        self.finishes && state.closing
    }
    /// Ends every connection but `keep`: now, or with the call it is in.
    fn close(&self, keep: u64) {
        let mut state = self.state();
        state.closing = true;
        for (id, served) in &state.served {
            if *id != keep && !(self.finishes && served.call.is_some()) {
                let _ = served.stream.shutdown(std::net::Shutdown::Both);
            }
        }
    }
    /// After [`Self::close`]: waits for the calls, however long they take, but
    /// not for a client that doesn't take its answer.
    fn finish(&self, keep: u64) {
        let mut ended = Instant::now();
        while self.finishes {
            if self.working() {
                ended = Instant::now();
            }
            if self.state().served.keys().all(|id| *id == keep) {
                return;
            }
            // A stopped call that goes on may be telling its progress to a
            // client that doesn't read.
            let stuck = self.state().stopped.is_some_and(|at| at.elapsed() > STOP_WAIT / 2);
            if stuck || ended.elapsed() > Duration::from_secs(3) {
                for (id, served) in &self.state().served {
                    if *id != keep {
                        let _ = served.stream.shutdown(std::net::Shutdown::Both);
                    }
                }
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    fn working(&self) -> bool {
        self.state().served.values().any(|served| matches!(served.call, Some(Call::Running(_))))
    }
    /// The library goes once another client's call is done. The host's own
    /// client begins no call meanwhile either.
    pub fn finishing(&self) -> Result<()> {
        let closing = self.state().closing;
        if closing && self.working() {
            return Err(changing_hands());
        }
        Ok(())
    }
    /// This process was told to end: as [`Self::stop`], for good.
    pub fn leave(&self) {
        self.state().closing = true;
        self.stop();
    }
    /// The person chose not to wait: running scripts halt and roll back, and
    /// what was sent behind them is refused.
    pub fn stop(&self) {
        let mut state = self.state();
        state.stopped = Some(Instant::now());
        for served in state.served.values() {
            if let Some(Call::Running(Some(lost))) = &served.call {
                lost.store(true, Ordering::Release);
            }
        }
    }
}

struct ServerHandoff {
    handler: Arc<dyn HandoffHandler>,
    clients: Arc<Clients>,
    gate: Mutex<bool>,
    stop: Arc<AtomicBool>,
    #[cfg(unix)]
    wake_pipe: Arc<WakePipe>,
    handoff_client: Arc<AtomicU64>,
    accept_thread: Arc<OnceLock<thread::Thread>>,
    accept_done: Arc<(Mutex<bool>, Condvar)>,
    active_clients: Arc<(Mutex<usize>, Condvar)>,
    file: PathBuf,
    instance: String,
    socket: Option<PathBuf>,
}

impl ServerHandoff {
    fn check(&self) -> Result<()> {
        if self.file.parent().is_some_and(take_stop_request) {
            self.handler.stop();
            self.clients.stop();
        }
        self.handler.check()
    }

    fn perform(&self, client_id: u64) -> Result<()> {
        let mut done = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        if *done {
            return Ok(());
        }
        self.handler.check()?;
        let _handing_over = self
            .file
            .parent()
            .and_then(Path::parent)
            .and_then(|profile| {
                let (handler, clients) = (self.handler.clone(), self.clients.clone());
                mark_handing_over(profile, move || {
                    handler.stop();
                    clients.stop();
                })
            });
        self.handoff_client.store(client_id, Ordering::Release);
        self.stop.store(true, Ordering::Release);
        #[cfg(unix)]
        self.wake_pipe.wake();
        if let Some(thread) = self.accept_thread.get() {
            thread.unpark();
        }
        {
            let (lock, condvar) = &*self.accept_done;
            let mut stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
            let deadline = Instant::now() + Duration::from_secs(2);
            while !*stopped {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                let (next, _) = condvar
                    .wait_timeout(stopped, left)
                    .unwrap_or_else(|e| e.into_inner());
                stopped = next;
            }
        }
        {
            let (lock, condvar) = &*self.active_clients;
            let mut active = lock.lock().unwrap_or_else(|e| e.into_inner());
            // However long a call takes; one that is over has a moment to
            // close its session.
            let mut deadline = Instant::now() + Duration::from_secs(5);
            while *active > 1 {
                if self.clients.working() {
                    deadline = Instant::now() + Duration::from_secs(5);
                } else if Instant::now() >= deadline {
                    break;
                }
                let (next, _) = condvar
                    .wait_timeout(active, Duration::from_millis(100))
                    .unwrap_or_else(|e| e.into_inner());
                active = next;
            }
        }
        let release = self.handler.release();
        if let Some(path) = &self.socket {
            let _ = std::fs::remove_file(path);
        }
        remove_own_descriptor(&self.file, &self.instance);
        *done = true;
        release
    }
}

struct ActiveClientGuard {
    client_id: u64,
    clients: Arc<Clients>,
    active_clients: Arc<(Mutex<usize>, Condvar)>,
}
impl Drop for ActiveClientGuard {
    fn drop(&mut self) {
        self.clients.state().served.remove(&self.client_id);
        let (lock, condvar) = &*self.active_clients;
        let mut active = lock.lock().unwrap_or_else(|e| e.into_inner());
        *active = active.saturating_sub(1);
        condvar.notify_all();
    }
}

#[cfg(test)]
fn connection<T: ToolConnection + Send + 'static>(
    stream: Stream,
    token: String,
    session: T,
) -> Result<()> {
    let clients = Clients { state: Mutex::default(), finishes: false };
    connection_with_handoff(stream, token, Some(session), 0, &clients, None, || unreachable!())
}

fn connection_with_handoff<T: ToolConnection + Send + 'static>(
    mut stream: Stream,
    token: String,
    mut session: Option<T>,
    client_id: u64,
    clients: &Clients,
    handoff: Option<Arc<ServerHandoff>>,
    factory: impl Fn() -> T,
) -> Result<()> {
    let mut provider = None;
    let mut client = None;
    let turn = Arc::new(Mutex::new(None::<T>));
    // macOS accepted sockets inherit the listener's nonblocking flag.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut authorized = false;
    let outcome = (|| -> Result<()> {
        while let Some(bytes) = line(&mut reader)? {
            if bytes.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let m: Value = match serde_json::from_slice(&bytes) {
                Ok(m) => m,
                Err(_) => {
                    write_json(&mut stream, &json!({"id":null,"error":"Parse error"}))?;
                    if !authorized {
                        break;
                    }
                    continue;
                }
            };
            let id = m.get("id").cloned().unwrap_or(Value::Null);
            if !authorized {
                if m["method"] != "connect"
                    || !m["token"].as_str().is_some_and(|t| constant_eq(t, &token))
                {
                    write_json(
                        &mut stream,
                        &json!({"id":id,"error":"Unauthorized Powermove MCP connection."}),
                    )?;
                    break;
                }
                authorized = true;
                if let Some(run) = m["agentRun"].as_str()
                    && let Some(active) = session.as_mut()
                {
                    provider = pm_agents::transport::AgentConnection::claim(run);
                    active.bind_agent_run(run);
                }
                if let Some(name) = m["client"]["name"].as_str()
                    && let Some(active) = session.as_mut()
                {
                    let version = m["client"]["version"].as_str().unwrap_or_default();
                    client = Some((name.to_owned(), version.to_owned()));
                    active.bind_client(name, version);
                }
                reader.get_ref().set_read_timeout(None)?;
                write_json(&mut stream, &json!({"id":id,"result":{"connected":true}}))?;
                continue;
            }
            if m["method"].as_str() == Some("handoff") {
                let Some(handoff) = &handoff else {
                    write_json(
                        &mut stream,
                        &json!({"id":id,"error":"Host does not accept library handoff."}),
                    )?;
                    continue;
                };
                if let Err(error) = handoff.check() {
                    // It keeps serving, and can be asked again.
                    write_json(
                        &mut stream,
                        &json!({"id":id,"error":error.message,"busy":true}),
                    )?;
                    continue;
                }
                if let Some(mut active) = session.take() {
                    let _ = active.disconnect();
                }
                let reply = match handoff.perform(client_id) {
                    Ok(()) => json!({"id":id,"result":{"handedOff":true}}),
                    Err(error) => json!({"id":id,"error":error.message}),
                };
                write_json(&mut stream, &reply)?;
                break;
            }
            let reply = match m["method"].as_str() {
                // The client's own name and version, once it says them.
                Some("client") => {
                    if let (Some(name), Some(active)) = (m["params"]["name"].as_str(), session.as_mut()) {
                        let version = m["params"]["version"].as_str().unwrap_or_default();
                        client = Some((name.to_owned(), version.to_owned()));
                        active.bind_client(name, version);
                    }
                    json!({"id":id,"result":{}})
                }
                Some("tools/list") => {
                    let active = session
                        .as_mut()
                        .ok_or_else(|| Error::invalid("MCP session closed"))?;
                    json!({"id":id,"result":active.list()?})
                }
                Some("tools/call") => {
                    // The socket outlives a turn, but its edits, presence and
                    // cancellation flag belong to a single grant.
                    let mut held;
                    let active = if let Some(provider) = &provider {
                        held = turn.lock().unwrap();
                        let ending = turn.clone();
                        let Some(token) = provider.admit(move || {
                            // Never wait for a running tool. Retire the process
                            // instead, letting the socket's lost flag halt it.
                            let Ok(mut held) = ending.try_lock() else {
                                return false;
                            };
                            held.take()
                                .is_none_or(|mut session| session.disconnect().is_ok())
                        }) else {
                            write_json(
                                &mut stream,
                                &json!({"id":id,"error":"This agent run is no longer active."}),
                            )?;
                            continue;
                        };
                        held.get_or_insert_with(|| {
                            let mut fresh = factory();
                            fresh.bind_agent_run(&token);
                            if let Some((name, version)) = &client {
                                fresh.bind_client(name, version);
                            }
                            fresh
                        })
                    } else {
                        session
                            .as_mut()
                            .ok_or_else(|| Error::invalid("MCP session closed"))?
                    };
                    if let (Some(name), true) = (m["name"].as_str(), m["arguments"].is_object()) {
                        if let Err(refused) = clients.begin(client_id, active.lost_flag()) {
                            write_json(&mut stream, &json!({"id":id,"error":refused.message}))?;
                            continue;
                        }
                        let _watch = active
                            .lost_flag()
                            .map(|lost| ClientWatch::start(&stream, lost));
                        // Progress lines go back on this connection as the
                        // call runs, under its id, when the client asked.
                        if m["progress"] == true {
                            let mut out = stream.try_clone()?;
                            let call = id.clone();
                            active.set_progress(Some(Box::new(move |p| {
                                let _ = write_json(&mut out, &json!({"id":call,"progress":p}));
                            })));
                        }
                        let result = active.invoke(name, m["arguments"].clone());
                        active.set_progress(None);
                        json!({"id":id,"result":result?})
                    } else {
                        json!({"id":id,"error":"Invalid tool arguments."})
                    }
                }
                _ => json!({"id":id,"error":"Unknown MCP bridge method."}),
            };
            clients.answering(client_id);
            write_json(&mut stream, &reply)?;
            if clients.end(client_id) {
                break;
            }
        }
        Ok(())
    })();
    if let Some(mut active) = turn.lock().unwrap().take() {
        let _ = active.disconnect();
    }
    let cleanup = match session.take() {
        Some(mut active) => active.disconnect(),
        None => Ok(()),
    };
    match outcome {
        Err(primary) => Err(primary),
        Ok(()) => cleanup,
    }
}
/// Lifetime guard. Explicit shutdown joins clients, rolls their sessions back,
/// and removes only this instance's descriptor. It never logs the credential.
pub struct LoopbackServer {
    stop: Arc<AtomicBool>,
    #[cfg(unix)]
    wake_pipe: Arc<WakePipe>,
    clients: Arc<Clients>,
    socket: Option<PathBuf>,
    worker: Option<thread::JoinHandle<()>>,
    file: PathBuf,
    instance: String,
}
impl LoopbackServer {
    pub fn start(profile: &Path, host: Arc<Mutex<Automation>>) -> Result<Self> {
        Self::start_with(profile, move || McpSession::new(host.clone()))
    }
    /// A run-folder socket works inside replay sandboxes that allow only the
    /// recorded model's port over TCP.
    pub fn start_unix(profile: &Path, host: Arc<Mutex<Automation>>) -> Result<Self> {
        Self::start_unix_with(profile, move || McpSession::new(host.clone()))
    }
    pub fn start_unix_with<T: ToolConnection + Send + 'static>(
        profile: &Path,
        factory: impl Fn() -> T + Send + Sync + 'static,
    ) -> Result<Self> {
        Self::bind(profile, true, HostRole::App, None, factory)
    }
    /// Bind an existing application actor without introducing another kernel.
    /// The factory and all connection operations run exclusively on workers.
    pub fn start_with<T: ToolConnection + Send + 'static>(
        profile: &Path,
        factory: impl Fn() -> T + Send + Sync + 'static,
    ) -> Result<Self> {
        Self::bind(profile, false, HostRole::App, None, factory)
    }
    /// Bind a headless `--powermove-mcp` host that advertises `"role": "mcp-headless"`
    /// and yields `library.lock` cleanly when the GUI app requests handoff.
    pub fn start_headless_with<T: ToolConnection + Send + 'static>(
        profile: &Path,
        factory: impl Fn() -> T + Send + Sync + 'static,
        handoff: impl HandoffHandler,
    ) -> Result<Self> {
        Self::bind(
            profile,
            false,
            HostRole::HeadlessMcp,
            Some(Arc::new(handoff)),
            factory,
        )
    }

    fn bind<T: ToolConnection + Send + 'static>(
        profile: &Path,
        unix: bool,
        role: HostRole,
        handoff_handler: Option<Arc<dyn HandoffHandler>>,
        factory: impl Fn() -> T + Send + Sync + 'static,
    ) -> Result<Self> {
        let factory = Arc::new(factory);
        let token = random_hex()?;
        let instance = pm_kernel::new_id("mcp-instance");
        let directory = profile.join("mcp");
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&directory)?;
        let file = directory.join("connection.json");
        let _publication = descriptor_lock(&directory)?;
        recover_descriptor(&file)?;
        let mut descriptor = json!({
            "version": 1,
            "role": role.as_str(),
            "instanceId": instance,
            "pid": std::process::id(),
            "token": token,
        });
        let (listener, socket) = if unix {
            // A distinct name leaves a crashed instance's socket inert and
            // prevents shutdown from unlinking a replacement listener.
            let name = format!("{}.sock", std::process::id());
            let path = directory.join(&name);
            if path.exists() {
                return Err(Error::invalid("MCP socket path already exists"));
            }
            let listener = at_socket(&path, |path| UnixListener::bind(path))?;
            listener.set_nonblocking(true)?;
            descriptor["socket"] = json!(name);
            (Listener::Unix(listener), Some(path))
        } else {
            // Probe the old endpoint before choosing ours: the OS may reuse its port.
            let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
            listener.set_nonblocking(true)?;
            descriptor["port"] = json!(listener.local_addr()?.port());
            (Listener::Tcp(listener), None)
        };
        let temp = directory.join(format!("connection-{instance}.tmp"));
        let mut fd = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        fd.write_all(descriptor.to_string().as_bytes())?;
        fd.sync_all()?;
        // hard_link atomically refuses an existing descriptor (two starters).
        if let Err(e) = std::fs::hard_link(&temp, &file) {
            let _ = std::fs::remove_file(temp);
            return Err(e.into());
        }
        std::fs::remove_file(temp)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        #[cfg(unix)]
        let wake_pipe = Arc::new(WakePipe::new()?);
        #[cfg(unix)]
        let worker_wake_pipe = wake_pipe.clone();
        let clients = Arc::new(Clients {
            state: Mutex::default(),
            finishes: handoff_handler.is_some(),
        });
        let worker_clients = clients.clone();
        let handoff_client = Arc::new(AtomicU64::new(0));
        let accept_thread = Arc::new(OnceLock::new());
        let accept_done = Arc::new((Mutex::new(false), Condvar::new()));
        let active_clients = Arc::new((Mutex::new(0usize), Condvar::new()));
        let server_handoff = handoff_handler.map(|handler| {
            Arc::new(ServerHandoff {
                handler,
                clients: clients.clone(),
                gate: Mutex::new(false),
                stop: stop.clone(),
                #[cfg(unix)]
                wake_pipe: wake_pipe.clone(),
                handoff_client: handoff_client.clone(),
                accept_thread: accept_thread.clone(),
                accept_done: accept_done.clone(),
                active_clients: active_clients.clone(),
                file: file.clone(),
                instance: instance.clone(),
                socket: socket.clone(),
            })
        });
        let worker_handoff_client = handoff_client;
        let worker_accept_thread = accept_thread;
        let worker_accept_done = accept_done;
        let worker_active_clients = active_clients;
        let worker = thread::spawn(move || {
            let _ = worker_accept_thread.set(thread::current());
            let mut children: Vec<thread::JoinHandle<()>> = vec![];
            let mut next = 0u64;
            while !stopping.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok(stream) => {
                        let Ok(copy) = stream.try_clone() else {
                            continue;
                        };
                        next += 1;
                        let client_id = next;
                        let served = Served { stream: copy, call: None };
                        worker_clients.state().served.insert(client_id, served);
                        {
                            let mut active = worker_active_clients.0.lock().unwrap();
                            *active += 1;
                        }
                        let guard = ActiveClientGuard {
                            client_id,
                            clients: worker_clients.clone(),
                            active_clients: worker_active_clients.clone(),
                        };
                        children.retain(|child| !child.is_finished());
                        let token = token.clone();
                        let factory = factory.clone();
                        let handoff = server_handoff.clone();
                        let clients = worker_clients.clone();
                        children.push(thread::spawn(move || {
                            let _guard = guard;
                            if let Err(e) = connection_with_handoff(
                                stream,
                                token,
                                Some(factory()),
                                client_id,
                                &clients,
                                handoff,
                                || factory(),
                            ) {
                                eprintln!("MCP connection ended: {e}");
                            }
                        }));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        #[cfg(unix)]
                        worker_wake_pipe.wait_ready(listener.raw_fd());
                        #[cfg(not(unix))]
                        thread::park_timeout(Duration::from_millis(50));
                    }
                    Err(e) => {
                        eprintln!("MCP listener: {e}");
                        break;
                    }
                }
            }
            worker_clients.close(worker_handoff_client.load(Ordering::Acquire));
            drop(listener);
            {
                let (lock, condvar) = &*worker_accept_done;
                *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
                condvar.notify_all();
            }
            worker_clients.finish(worker_handoff_client.load(Ordering::Acquire));
            for child in children {
                let _ = child.join();
            }
        });
        Ok(Self {
            stop,
            #[cfg(unix)]
            wake_pipe,
            clients,
            socket,
            worker: Some(worker),
            file,
            instance,
        })
    }
    /// Its connections, which outlive the borrow [`Self::shutdown`] takes.
    pub fn clients(&self) -> Arc<Clients> {
        self.clients.clone()
    }
    pub fn descriptor_path(&self) -> &Path {
        &self.file
    }
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Release);
        #[cfg(unix)]
        self.wake_pipe.wake();
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
        self.clients.state().served.clear();
        if let Some(path) = self.socket.take() {
            let _ = std::fs::remove_file(path);
        }
        remove_own_descriptor(&self.file, &self.instance);
    }
}
impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}
fn is_headless_mcp_process(pid: i32) -> bool {
    if pid <= 0 || pid == std::process::id() as i32 {
        return false;
    }
    unsafe extern "C" {
        fn getuid() -> u32;
    }
    let my_uid = unsafe { getuid() };
    let Ok(output) = std::process::Command::new("ps")
        .args(["-ww", "-o", "uid=,args=", "-p", &pid.to_string()])
        .output()
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let line = String::from_utf8_lossy(&output.stdout);
    let mut parts = line.trim().split_whitespace();
    let Some(uid_str) = parts.next() else {
        return false;
    };
    let Ok(uid) = uid_str.parse::<u32>() else {
        return false;
    };
    uid == my_uid && parts.any(|arg| arg == "--powermove-mcp")
}

fn pid_is_zombie(pid: i32) -> bool {
    let Ok(output) = std::process::Command::new("ps")
        .args(["-o", "state=", "-p", &pid.to_string()])
        .output()
    else {
        return false;
    };
    output.status.success()
        && String::from_utf8_lossy(&output.stdout)
            .trim()
            .starts_with('Z')
}

fn pid_has_exited(pid: i32) -> bool {
    pid_is_dead(pid) || pid_is_zombie(pid)
}

fn terminate_legacy_headless_mcp(pid: i32, timeout: Duration) -> bool {
    if !is_headless_mcp_process(pid) {
        return false;
    }
    // SIGTERM = 15 on Darwin and Linux.
    signal_and_wait(pid, 15, timeout)
}

/// Whether `pid`, a process already known to be a helper, ended in time.
fn signal_and_wait(pid: i32, signal: i32, timeout: Duration) -> bool {
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    // SAFETY: a plain call; the caller checked what the pid is.
    let _ = unsafe { kill(pid, signal) };
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if pid_has_exited(pid) {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    pid_has_exited(pid)
}

/// Fallback when `store/library.lock` is held by a legacy pre-handoff
/// `--powermove-mcp` process whose descriptor is missing or lacks `"role"`.
/// Never touches a GUI app process (only same-UID processes with
/// `--powermove-mcp` in argv).
pub fn stop_legacy_headless_lock_holder(profile: &Path, timeout: Duration) -> Result<bool> {
    let Some(pid) = recorded_pid(&profile.join("store/library.lock")) else {
        return Ok(false);
    };
    if !terminate_legacy_headless_mcp(pid, timeout) {
        return Ok(false);
    }
    let _ = has_running_host(profile);
    Ok(true)
}

/// The `pid` a lock or descriptor file names.
fn recorded_pid(file: &Path) -> Option<i32> {
    let record: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    record["pid"]
        .as_u64()
        .and_then(|n| i32::try_from(n).ok())
        .filter(|pid| *pid > 0)
}

/// How long a helper asked to stop may take before the app ends it.
pub const STOP_WAIT: Duration = Duration::from_secs(10);

/// Stops what keeps a helper from letting go of the library, because the
/// person chose to: its script halts and rolls back, and its exports are
/// cancelled. The helper lives on for its client. One that hasn't let go
/// after `patience` is ended. Never touches the app. Returns once the helper
/// no longer keeps the library.
pub fn stop_headless_host(profile: &Path, patience: Duration) {
    let directory = profile.join("mcp");
    let library = profile.join("store/library.lock");
    let Some(pid) = recorded_pid(&library).filter(|pid| is_headless_mcp_process(*pid)) else {
        return;
    };
    // Its record stays in the library's lock after it let go.
    let keeps = || {
        recorded_pid(&library) == Some(pid)
            && !pid_is_dead(pid)
            && (is_handing_over(&directory)
                || recorded_pid(&directory.join("connection.json")) == Some(pid))
    };
    let request = directory.join(STOP_REQUEST);
    let asked = std::fs::remove_file(&request)
        .or_else(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(e)
            }
        })
        .and_then(|()| {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&request)?
                .write_all(json!({"pid":pid}).to_string().as_bytes())
        });
    // One that can't be asked is ended at once.
    let deadline = Instant::now()
        + if asked.is_ok() {
            patience
        } else {
            Duration::ZERO
        };
    while keeps() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    if keeps() && is_headless_mcp_process(pid) {
        eprintln!("The agent's helper (PID {pid}) didn't stop its work; ending it");
        // SIGTERM lets it close its projects if it can, SIGKILL doesn't ask.
        let _ = signal_and_wait(pid, 15, Duration::from_secs(2))
            || signal_and_wait(pid, 9, Duration::from_secs(2));
    }
    if stop_request_is_for(&request, pid as u32) {
        let _ = std::fs::remove_file(&request);
    }
}

/// How long a host that answers may take to finish the call it is working on
/// before it lets go of the library. The app says meanwhile that it waits for
/// an agent, and afterwards that the agent is still working.
pub const HANDOFF_WAIT: Duration = Duration::from_secs(60);

/// If a headless `--powermove-mcp` host currently owns this profile's MCP
/// descriptor (`"role": "mcp-headless"`, or a legacy pre-role `--powermove-mcp`
/// process), ask it to flush, release `store/library.lock`, and remove its
/// descriptor so the GUI app can attach. Each step is given `timeout`.
/// `waiting` is called once it was asked and only its call can be in the way,
/// or once it stays silent, as a frozen one does. Either is given `busy`.
pub fn request_headless_handoff(
    profile: &Path,
    timeout: Duration,
    busy: Duration,
    waiting: impl Fn(),
) -> Result<HandoffOutcome> {
    let directory = profile.join("mcp");
    if !directory.try_exists()? {
        return Ok(HandoffOutcome::NoHeadlessHost);
    }
    // Asked before, by an attempt that gave up or an app that quit since.
    if is_handing_over(&directory) {
        waiting();
        let deadline = Instant::now() + busy;
        while is_handing_over(&directory) {
            if Instant::now() >= deadline {
                return Ok(HandoffOutcome::StillWorking);
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
    let descriptor: Value = {
        let _publication = descriptor_lock(&directory)?;
        let file = directory.join("connection.json");
        let bytes = match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(HandoffOutcome::NoHeadlessHost);
            }
            Err(e) => return Err(e.into()),
        };
        if descriptor_is_stale(&bytes) {
            recover_descriptor(&file)?;
            return Ok(HandoffOutcome::NoHeadlessHost);
        }
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            return Ok(HandoffOutcome::NoHeadlessHost);
        };
        match value["role"].as_str() {
            Some(role) if role == HostRole::HeadlessMcp.as_str() => value,
            None => {
                // Legacy descriptor written by an older installed build before
                // `role` existed: only stop it if its PID is a same-user
                // `--powermove-mcp` process, never a GUI app.
                let pid = value["pid"]
                    .as_u64()
                    .and_then(|n| i32::try_from(n).ok())
                    .filter(|p| *p > 0);
                drop(_publication);
                if let Some(pid) = pid
                    && terminate_legacy_headless_mcp(pid, timeout.min(Duration::from_secs(2)))
                {
                    if let Ok(_pub_lock) = descriptor_lock(&directory)
                        && std::fs::read(&file)
                            .ok()
                            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                            .and_then(|v| v["pid"].as_u64())
                            == Some(pid as u64)
                    {
                        let _ = std::fs::remove_file(&file);
                    }
                    return Ok(HandoffOutcome::HandedOff);
                }
                return Ok(HandoffOutcome::NoHeadlessHost);
            }
            _ => return Ok(HandoffOutcome::NoHeadlessHost),
        }
    };
    let token = descriptor["token"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| Error::invalid("Invalid MCP credential"))?;
    if descriptor["version"] != 1 {
        return Err(Error::invalid("Invalid MCP descriptor version"));
    }
    let mut stream = if let Some(socket) = descriptor["socket"].as_str() {
        let valid = socket
            .strip_suffix(".sock")
            .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()));
        if !valid {
            return Err(Error::invalid("Invalid MCP socket name"));
        }
        match at_socket(&directory.join(socket), |path| UnixStream::connect(path)) {
            Ok(stream) => Stream::Unix(stream),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) =>
            {
                let _ = has_running_host(profile);
                return Ok(HandoffOutcome::HandedOff);
            }
            Err(e) => return Err(e.into()),
        }
    } else {
        let port = descriptor["port"]
            .as_u64()
            .filter(|n| *n > 0 && *n <= 65535)
            .ok_or_else(|| Error::invalid("Invalid MCP port"))? as u16;
        let addr = (std::net::Ipv4Addr::LOCALHOST, port).into();
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => Stream::Tcp(stream),
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                let _ = has_running_host(profile);
                return Ok(HandoffOutcome::HandedOff);
            }
            Err(e) => return Err(e.into()),
        }
    };
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    write_json(
        &mut stream,
        &json!({"id":0,"method":"connect","token":token}),
    )?;
    let mut reader = BufReader::new(stream.try_clone()?);
    // A thread of its own answers this, whatever the host works on. One that
    // stays silent is frozen, and still has the library: it is waited for like
    // one at work, so the person can have it stopped.
    let silent = |e: &std::io::Error| {
        matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
    };
    stream.set_read_timeout(Some(timeout.min(Duration::from_secs(1))))?;
    let deadline = Instant::now() + busy;
    let mut greeting = line(&mut reader);
    if greeting.as_ref().is_err_and(silent) {
        waiting();
        stream.set_read_timeout(Some(busy.max(Duration::from_millis(100))))?;
        greeting = line(&mut reader);
        if greeting.as_ref().is_err_and(silent) {
            return Ok(HandoffOutcome::StillWorking);
        }
        // It ended meanwhile.
        if !matches!(greeting, Ok(Some(_))) && !has_running_host(profile)? {
            return Ok(HandoffOutcome::HandedOff);
        }
    }
    stream.set_read_timeout(Some(timeout))?;
    let connect_reply: Value = serde_json::from_slice(
        &greeting?.ok_or_else(|| Error::invalid("MCP host closed during handoff"))?,
    )
    .map_err(|_| Error::invalid("Invalid MCP response"))?;
    if connect_reply["result"]["connected"] != true {
        return Err(Error::invalid("MCP host rejected handoff connection"));
    }
    let reply = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        stream.set_read_timeout(Some(left.max(Duration::from_millis(100))))?;
        write_json(&mut stream, &json!({"id":1,"method":"handoff"}))?;
        waiting();
        let reply = match line(&mut reader) {
            Err(e) if silent(&e) || is_handing_over(&directory) => {
                return Ok(HandoffOutcome::StillWorking);
            }
            reply => reply?,
        };
        // An export runs beside its calls, which it goes on answering.
        let exporting = reply
            .as_ref()
            .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
            .is_some_and(|reply| reply["busy"] == true);
        if !exporting {
            break reply;
        }
        if Instant::now() >= deadline {
            return Ok(HandoffOutcome::StillWorking);
        }
        thread::sleep(Duration::from_millis(250));
    };
    match reply {
        Some(bytes) => {
            let reply: Value = serde_json::from_slice(&bytes)
                .map_err(|_| Error::invalid("Invalid MCP handoff response"))?;
            if reply["result"]["handedOff"] == true {
                return Ok(HandoffOutcome::HandedOff);
            }
            let message = reply["error"]
                .as_str()
                .unwrap_or("Headless MCP host refused library handoff");
            Err(Error::invalid(message))
        }
        None => {
            if !has_running_host(profile)? {
                Ok(HandoffOutcome::HandedOff)
            } else {
                Err(Error::invalid("MCP host closed before confirming handoff"))
            }
        }
    }
}
/// Client mode for --powermove-mcp, matching the shipped proxy. Native profiles
/// are explicit. Never discover or start the Electron host implicitly.
/// `agent_run`: the grant token of the provider run whose tool server this is
/// (`--agent-run`); only that run's process is given it.
pub fn proxy_stdio(profile: &Path, agent_run: Option<String>) -> Result<()> {
    serve_stdio(
        std::io::stdin().lock(),
        std::io::stdout().lock(),
        Bridge::open(profile, agent_run)?,
    )
}
fn bridge_channel(
    profile: &Path,
    agent_run: Option<&str>,
    client: Option<&(String, String)>,
) -> Result<(Stream, BufReader<Stream>)> {
    let descriptor: Value =
        serde_json::from_slice(&std::fs::read(profile.join("mcp/connection.json"))?)
            .map_err(|_| Error::invalid("Invalid MCP descriptor"))?;
    let token = descriptor["token"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| Error::invalid("Invalid MCP credential"))?;
    if descriptor["version"] != 1 {
        return Err(Error::invalid("Invalid MCP descriptor version"));
    }
    let mut stream = if let Some(socket) = descriptor["socket"].as_str() {
        let valid = socket
            .strip_suffix(".sock")
            .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()));
        if !valid {
            return Err(Error::invalid("Invalid MCP socket name"));
        }
        Stream::Unix(at_socket(&profile.join("mcp").join(socket), |path| {
            UnixStream::connect(path)
        })?)
    } else {
        let port = descriptor["port"]
            .as_u64()
            .filter(|n| *n > 0 && *n <= 65535)
            .ok_or_else(|| Error::invalid("Invalid MCP port"))? as u16;
        Stream::Tcp(TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))?)
    };
    let mut connect = json!({"id":0,"method":"connect","token":token});
    if let Some(run) = agent_run {
        connect["agentRun"] = json!(run);
    }
    if let Some((name, version)) = client {
        connect["client"] = json!({"name":name,"version":version});
    }
    write_json(&mut stream, &connect)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let response: Value = serde_json::from_slice(
        &line(&mut reader)?.ok_or_else(|| Error::invalid("MCP host closed"))?,
    )
    .map_err(|_| Error::invalid("Invalid MCP response"))?;
    if response["result"]["connected"] != true {
        return Err(Error::invalid("MCP host rejected connection"));
    }
    Ok((stream, reader))
}
/// Whether the host holding a client's project is gone. The next host gives it
/// a new session with no project of its own, and an edit there could reach
/// whichever project that host shows.
#[derive(Default)]
pub struct HostLoss {
    lost: bool,
    /// An app session stands in for the project: the loss is back once it ends.
    in_app_session: bool,
}
/// What an admitted call settles about the client's project, if it succeeds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settles {
    Nothing,
    OpensProject,
    StartsAppSession,
    EndsSession,
}
impl HostLoss {
    pub fn note(&mut self) {
        *self = Self {
            lost: true,
            in_app_session: false,
        };
    }
    /// Takes over what `other` still has to tell.
    pub fn absorb(&mut self, other: &mut Self) {
        if std::mem::take(&mut other.lost) {
            self.note();
        }
    }
    /// Call before sending `name` to a new host. Calls that choose a project,
    /// or need none, go through; every other is refused, with a known outcome,
    /// until one that chooses has succeeded. A client may send several calls
    /// before it reads the first refusal.
    pub fn admit(&self, name: &str, args: &Value) -> Result<Settles> {
        let settles = match name {
            "open_project" | "create_project" => Settles::OpensProject,
            // Such a session has no project, whatever the host shows.
            "start_session" if args["context"] == "app" => Settles::StartsAppSession,
            "finish_session" => Settles::EndsSession,
            _ => Settles::Nothing,
        };
        if !self.lost
            || matches!(settles, Settles::OpensProject | Settles::StartsAppSession)
            || matches!(
                name,
                "list_projects" | "store_search" | "store_extension" | "store_source"
            )
            // The declarations a script can use, without a script.
            || (name == "run_script"
                && args["types"].is_array()
                && args["script"].is_null()
                && args["fix"].is_null())
        {
            return Ok(settles);
        }
        Err(Error::conflict(
            "This call was not sent and changed nothing: the Powermove you were connected to has closed or handed over since. Open your project again (list_projects, then open_project) and check it before you continue. For work that needs no project, start a session with context \"app\".",
        ))
    }
    /// Call with the answer to an admitted call: a project that opened is the
    /// client's own again. A failed open, or one waiting for a choice, is not.
    pub fn settle(&mut self, call: Settles, answer: &Result<Value>) {
        if (self.lost || self.in_app_session)
            && call != Settles::Nothing
            && let Ok(answer) = answer
            && answer["isError"] != true
            && !answer["content"][0]["text"]
                .as_str()
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
                .is_some_and(|opened| opened["recoveryRequired"] == true)
        {
            // After an app session, an edit would start one of its own in the
            // project the host shows.
            *self = Self {
                lost: self.in_app_session && call == Settles::EndsSession,
                in_app_session: call == Settles::StartsAppSession,
            };
        }
    }
}
pub struct Bridge {
    profile: PathBuf,
    agent_run: Option<String>,
    /// The client's name and version, said again on a reconnect.
    client: Option<(String, String)>,
    channel: Option<(Stream, BufReader<Stream>)>,
    loss: HostLoss,
    next: u64,
}
impl Bridge {
    pub fn open(profile: &Path, agent_run: Option<String>) -> Result<Self> {
        Ok(Self {
            profile: profile.to_path_buf(),
            channel: Some(bridge_channel(profile, agent_run.as_deref(), None)?),
            agent_run,
            client: None,
            loss: HostLoss::default(),
            next: 1,
        })
    }
    pub fn is_connected(&self) -> bool {
        self.channel.is_some()
    }
    /// Lets go of a channel whose host closed since the last request, which
    /// had its answer: nothing is in doubt.
    pub fn drop_closed(&mut self) {
        if self
            .channel
            .take_if(|(stream, _)| stream.peer_closed())
            .is_some()
        {
            self.loss.note();
        }
    }
    /// What this client still has to be told, for the host that follows.
    pub fn loss(&mut self) -> &mut HostLoss {
        &mut self.loss
    }
    fn request(&mut self, method: &str, name: Option<&str>, args: Value) -> Result<Value> {
        self.request_with(method, name, args, None)
    }
    fn request_with(
        &mut self,
        method: &str,
        name: Option<&str>,
        args: Value,
        mut on: Option<&mut dyn FnMut(Value)>,
    ) -> Result<Value> {
        // A host that closed since the last request never sees this one.
        self.drop_closed();
        let settles = match name {
            Some(name) => {
                let admitted = self.loss.admit(name, &args);
                // An app's own run works in its thread's project on any host,
                // so it only has to hear that its session is a new one.
                if self.agent_run.is_some() {
                    self.loss = HostLoss::default();
                }
                Some(admitted?)
            }
            None => None,
        };
        let id = self.next;
        self.next += 1;
        let mut request = json!({"id":id,"method":method});
        if let Some(name) = name {
            request["name"] = json!(name);
            request["arguments"] = args;
        } else if args.as_object().is_some_and(|o| !o.is_empty()) {
            request["params"] = args;
        }
        if on.is_some() {
            request["progress"] = json!(true);
        }
        // Reconnect only on a later explicit request. An uncertain mutation is
        // never replayed; a fresh channel creates a fresh server-side session.
        if self.channel.is_none() {
            self.channel = Some(bridge_channel(&self.profile, self.agent_run.as_deref(), self.client.as_ref())?);
        }
        let outcome = (|| {
            let (stream, reader) = self.channel.as_mut().expect("connected channel");
            write_json(stream, &request)?;
            let response: Value = loop {
                let line: Value =
                    serde_json::from_slice(&reply_line(reader)?.ok_or_else(|| {
                        Error::invalid("MCP host disconnected; inspect before repeating edits")
                    })?)
                    .map_err(|_| Error::invalid("Invalid MCP response"))?;
                // The call's progress lines come before its reply.
                if line["id"] == id && line.get("progress").is_some() && line.get("result").is_none() && line.get("error").is_none() {
                    if let Some(on) = on.as_mut() {
                        on(line["progress"].clone());
                    }
                    continue;
                }
                break line;
            };
            if response["id"] != id {
                return Err(Error::invalid("MCP response id mismatch"));
            }
            Ok(response)
        })();
        if outcome.is_err()
            && let Some((stream, _)) = self.channel.take()
        {
            let _ = stream.shutdown(std::net::Shutdown::Both);
            // The next host won't know this client's project either.
            self.loss.note();
        }
        let response = outcome.map_err(|mut error: Error| {
            error.message=format!("{}; MCP host outcome is unknown. Inspect before repeating edits. The failed request was not replayed.",error.message);
            error
        })?;
        // A well-formed host refusal has a known outcome. Keep its exact source
        // message and the live session; only transport/protocol loss is uncertain.
        if let Some(error) = response.get("error") {
            return Err(Error::invalid(error.as_str().unwrap_or("MCP host error")));
        }
        let answer = Ok(response["result"].clone());
        if let Some(settles) = settles {
            self.loss.settle(settles, &answer);
        }
        answer
    }
}
impl ToolConnection for Bridge {
    fn bind_client(&mut self, name: &str, version: &str) {
        self.client = Some((name.to_owned(), version.to_owned()));
        if self.channel.is_some() {
            let _ = self.request("client", None, json!({"name":name,"version":version}));
        }
    }
    fn instructions(&self) -> Option<String> {
        client_instructions(
            self.agent_run.is_some(),
            self.client.as_ref().map(|(name, _)| name.as_str()),
        )
    }
    fn list(&mut self) -> Result<Value> {
        self.request("tools/list", None, json!({}))
    }
    fn invoke(&mut self, name: &str, args: Value) -> Result<Value> {
        self.request("tools/call", Some(name), args)
    }
    fn invoke_progress(&mut self, name: &str, args: Value, on: &mut dyn FnMut(Value)) -> Result<Value> {
        self.request_with("tools/call", Some(name), args, Some(on))
    }
    fn disconnect(&mut self) -> Result<()> {
        if let Some((stream, _)) = self.channel.take()
            && let Err(error) = stream.shutdown(std::net::Shutdown::Both)
            // The host closed first: there is nothing left to end.
            && error.kind() != std::io::ErrorKind::NotConnected
        {
            return Err(error.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod teardown_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    struct Failing {
        closed: Arc<AtomicUsize>,
    }
    impl ToolConnection for Failing {
        fn list(&mut self) -> Result<Value> {
            Ok(json!([]))
        }
        fn invoke(&mut self, _: &str, _: Value) -> Result<Value> {
            Err(Error::invalid("primary tool failure"))
        }
        fn disconnect(&mut self) -> Result<()> {
            self.closed.fetch_add(1, Ordering::SeqCst);
            Err(Error::invalid("secondary teardown failure"))
        }
    }
    #[test]
    fn tool_failure_still_disconnects_and_preserves_primary_error() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let closed = Arc::new(AtomicUsize::new(0));
        let owned = closed.clone();
        let worker = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            connection(
                Stream::Tcp(stream),
                "synthetic".into(),
                Failing { closed: owned },
            )
        });
        let mut client = TcpStream::connect(address).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write_json(
            &mut client,
            &json!({"id":0,"method":"connect","token":"synthetic"}),
        )
        .unwrap();
        let mut reader = BufReader::new(client.try_clone().unwrap());
        line(&mut reader).unwrap().unwrap();
        write_json(
            &mut client,
            &json!({"id":1,"method":"tools/call","name":"mutate","arguments":{}}),
        )
        .unwrap();
        assert_eq!(
            worker.join().unwrap().unwrap_err().message,
            "primary tool failure"
        );
        assert_eq!(closed.load(Ordering::SeqCst), 1);
    }
    #[test]
    fn explicit_host_refusal_preserves_message_and_connection() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let first: Value =
                serde_json::from_slice(&line(&mut reader).unwrap().unwrap()).unwrap();
            write_json(
                &mut stream,
                &json!({"id":first["id"],"error":"source refusal"}),
            )
            .unwrap();
            let second: Value =
                serde_json::from_slice(&line(&mut reader).unwrap().unwrap()).unwrap();
            write_json(
                &mut stream,
                &json!({"id":second["id"],"result":{"ok":true}}),
            )
            .unwrap();
        });
        let stream = Stream::Tcp(TcpStream::connect(address).unwrap());
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        let mut bridge = Bridge {
            profile: PathBuf::new(),
            agent_run: None,
            client: None,
            channel: Some((stream, reader)),
            loss: HostLoss::default(),
            next: 1,
        };
        assert_eq!(
            bridge.invoke("mutate", json!({})).unwrap_err().message,
            "source refusal"
        );
        assert!(bridge.channel.is_some());
        assert_eq!(bridge.list().unwrap(), json!({"ok":true}));
        worker.join().unwrap();
    }
    fn bridge_to(worker: impl FnOnce(TcpStream) + Send + 'static) -> (Bridge, thread::JoinHandle<()>) {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let worker = thread::spawn(move || worker(listener.accept().unwrap().0));
        let stream = Stream::Tcp(TcpStream::connect(address).unwrap());
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        let bridge = Bridge {
            profile: PathBuf::from("/nonexistent/pm-mcp-bridge-test"),
            agent_run: None,
            client: None,
            channel: Some((stream, reader)),
            loss: HostLoss::default(),
            next: 1,
        };
        (bridge, worker)
    }
    fn wait_closed(bridge: &Bridge) {
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while !bridge.channel.as_ref().unwrap().0.peer_closed() {
            assert!(std::time::Instant::now() < end, "the close never arrived");
            thread::sleep(Duration::from_millis(5));
        }
    }
    #[test]
    fn a_host_that_closed_between_calls_refuses_until_a_project_opens() {
        let (mut bridge, worker) = bridge_to(drop);
        worker.join().unwrap();
        wait_closed(&bridge);
        let refused = bridge.invoke("apply_commands", json!({})).unwrap_err().message;
        assert!(refused.contains("was not sent"), "{refused}");
        assert!(!refused.contains("unknown"), "{refused}");
        assert!(!bridge.is_connected());
        // A second edit sent before that answer was read is refused as well.
        let next = bridge.invoke("apply_commands", json!({})).unwrap_err().message;
        assert!(next.contains("was not sent"), "{next}");
        // Opening a project looks for a host (none is here).
        let open = bridge.invoke("open_project", json!({"projectId":"p"})).unwrap_err().message;
        assert!(!open.contains("was not sent"), "{open}");
        // The app's own run is pinned to its project, and told once.
        let (mut run, worker) = bridge_to(drop);
        run.agent_run = Some("run".into());
        worker.join().unwrap();
        wait_closed(&run);
        let refused = run.invoke("apply_commands", json!({})).unwrap_err().message;
        assert!(refused.contains("was not sent"), "{refused}");
        let next = run.invoke("apply_commands", json!({})).unwrap_err().message;
        assert!(!next.contains("was not sent"), "{next}");
    }
    #[test]
    fn a_host_lost_during_a_call_leaves_its_outcome_unknown() {
        let (mut bridge, worker) = bridge_to(|stream| {
            let mut reader = BufReader::new(stream);
            line(&mut reader).unwrap().unwrap();
        });
        let lost = bridge.invoke("apply_commands", json!({})).unwrap_err().message;
        assert!(lost.contains("outcome is unknown"), "{lost}");
        // What follows would reach a host that never had this project.
        let next = bridge.invoke("get_timeline", json!({})).unwrap_err().message;
        assert!(next.contains("was not sent"), "{next}");
        worker.join().unwrap();
    }
    #[test]
    fn an_open_idle_host_is_not_taken_for_closed() {
        let (end, ended) = std::sync::mpsc::channel::<()>();
        let (mut bridge, worker) = bridge_to(move |_stream| {
            let _ = ended.recv();
        });
        bridge.drop_closed();
        assert!(bridge.is_connected());
        bridge.loss.admit("apply_commands", &json!({})).unwrap();
        end.send(()).unwrap();
        worker.join().unwrap();
        wait_closed(&bridge);
        bridge.disconnect().expect("a host that closed first leaves nothing to end");
    }
    #[test]
    fn a_lost_host_is_forgotten_only_once_a_project_opened() {
        let opened = Ok(crate::success(json!({"projectId":"p"})));
        let recovering = Ok(crate::success(json!({"projectId":"p","recoveryRequired":true})));
        let failed = Ok(crate::failure(Error::invalid("no such project")));
        let unsent = Err(Error::unavailable("library is open elsewhere"));
        let none = json!({});
        let app = json!({"context":"app"});
        let types = json!({"types":["overview"]});
        for (name, args, answer, clears) in [
            ("open_project", &none, &opened, true),
            ("create_project", &none, &opened, true),
            ("start_session", &app, &opened, true),
            ("start_session", &app, &failed, false),
            ("open_project", &none, &recovering, false),
            ("open_project", &none, &failed, false),
            ("create_project", &none, &unsent, false),
            ("list_projects", &none, &opened, false),
            ("store_search", &none, &opened, false),
            ("run_script", &types, &opened, false),
        ] {
            let mut loss = HostLoss::default();
            loss.note();
            let call = loss.admit(name, args).unwrap();
            loss.settle(call, answer);
            for edit in ["run_script", "start_session"] {
                assert_eq!(loss.admit(edit, &none).is_ok(), clears, "{name} {answer:?}");
            }
        }
        // Declarations beside a script don't make it a read.
        let mut loss = HostLoss::default();
        loss.note();
        for edit in [
            json!({"types":["overview"],"script":"1"}),
            json!({"types":["overview"],"fix":[{"find":"1","replace":"2"}]}),
        ] {
            loss.admit("run_script", &edit).unwrap_err();
        }
    }
    /// An app session needs no project, but what follows it does.
    #[test]
    fn an_app_session_lifts_the_refusal_only_while_it_lasts() {
        let done = Ok(crate::success(json!({})));
        let failed = Ok(crate::failure(Error::invalid("no")));
        let mut loss = HostLoss::default();
        let run = |loss: &mut HostLoss, name: &str, args: Value, answer: &Result<Value>| {
            let call = loss.admit(name, &args)?;
            loss.settle(call, answer);
            Ok::<_, Error>(())
        };
        let app = json!({"context":"app"});
        // Without a loss a session is only a session.
        run(&mut loss, "start_session", app.clone(), &done).unwrap();
        run(&mut loss, "finish_session", json!({}), &done).unwrap();
        run(&mut loss, "run_script", json!({}), &done).unwrap();
        loss.note();
        run(&mut loss, "start_session", app.clone(), &done).unwrap();
        run(&mut loss, "run_script", json!({}), &done).unwrap();
        run(&mut loss, "finish_session", json!({}), &failed).unwrap();
        run(&mut loss, "run_script", json!({}), &done).unwrap();
        run(&mut loss, "finish_session", json!({}), &done).unwrap();
        run(&mut loss, "run_script", json!({}), &done).unwrap_err();
        // One that opened a project has it for good.
        run(&mut loss, "start_session", app, &done).unwrap();
        run(&mut loss, "open_project", json!({}), &done).unwrap();
        run(&mut loss, "finish_session", json!({}), &done).unwrap();
        run(&mut loss, "run_script", json!({}), &done).unwrap();
    }
    /// The library is asked for while a call runs on: the helper is left to
    /// finish it, by this attempt and by the next.
    #[test]
    fn a_helper_that_outlasts_the_wait_is_still_working() {
        struct Held(Mutex<std::sync::mpsc::Receiver<()>>);
        impl HandoffHandler for Held {
            fn release(&self) -> Result<()> {
                let _ = self.0.lock().unwrap().recv();
                Ok(())
            }
        }
        struct Quiet;
        impl ToolConnection for Quiet {
            fn list(&mut self) -> Result<Value> {
                Ok(json!([]))
            }
            fn invoke(&mut self, _: &str, _: Value) -> Result<Value> {
                Ok(json!({}))
            }
            fn disconnect(&mut self) -> Result<()> {
                Ok(())
            }
        }
        let profile = tempfile::tempdir().unwrap();
        let (finish, held) = std::sync::mpsc::channel();
        let _host = LoopbackServer::start_headless_with(
            profile.path(),
            || Quiet,
            Held(Mutex::new(held)),
        )
        .unwrap();
        let (short, long) = (Duration::from_millis(300), Duration::from_secs(10));
        let waited = AtomicUsize::new(0);
        let ask = |busy| {
            request_headless_handoff(profile.path(), short, busy, || {
                waited.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap()
        };
        assert_eq!(ask(short), HandoffOutcome::StillWorking);
        // It stopped listening, which must not read as "no helper".
        assert_eq!(ask(short), HandoffOutcome::StillWorking);
        assert_eq!(waited.load(Ordering::SeqCst), 2, "each says that it waits");
        finish.send(()).unwrap();
        assert_ne!(ask(long), HandoffOutcome::StillWorking);
    }
    /// A reply larger than the 2 MiB request cap (two 960 px frames from
    /// render_frames) reaches the agent, and the bridge keeps its channel
    /// and session (w188: it was refused as "MCP request exceeds 2 MiB" and
    /// the agent's next call had no session).
    #[test]
    fn a_reply_with_large_images_reaches_the_agent_on_the_same_session() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let image = "A".repeat(3 * 1024 * 1024);
        let sent = image.clone();
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            for result in [
                json!({"content":[{"type":"image","data":sent,"mimeType":"image/png"}]}),
                json!({"ok":true}),
            ] {
                let request: Value =
                    serde_json::from_slice(&line(&mut reader).unwrap().unwrap()).unwrap();
                write_json(&mut stream, &json!({"id":request["id"],"result":result})).unwrap();
            }
        });
        let stream = Stream::Tcp(TcpStream::connect(address).unwrap());
        let reader = BufReader::new(stream.try_clone().unwrap());
        let mut bridge = Bridge {
            profile: PathBuf::new(),
            agent_run: None,
            client: None,
            channel: Some((stream, reader)),
            loss: HostLoss::default(),
            next: 1,
        };
        let frames = bridge
            .invoke("render_frames", json!({"times":[10,64],"width":960}))
            .unwrap();
        assert_eq!(
            frames["content"][0]["data"].as_str().unwrap().len(),
            image.len()
        );
        assert!(bridge.channel.is_some());
        assert_eq!(bridge.list().unwrap(), json!({"ok":true}));
        worker.join().unwrap();
    }
}
