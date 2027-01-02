//! Only the child and its pipes survive a successful turn. The next run
//! always starts with new mailboxes, protocol state, deadlines and authority.
use super::{Input, Machine, ProcessSpec, bridge::Bridge, reader, terminate};
use crate::{
    Effects, Event, Provider, RunResult,
    launch::{Environment, Request, RunFiles},
    protocol::Lines,
};
use std::{
    collections::VecDeque,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Child,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

pub(super) struct Pipes {
    pub child: Child,
    pub input: Receiver<Input>,
    pub writer: SyncSender<Option<Vec<u8>>>,
    pub lines: Lines,
}
impl Pipes {
    pub fn open(spec: &ProcessSpec) -> io::Result<Self> {
        let mut child = spec.spawn()?;
        let (itx, input) = mpsc::sync_channel(32);
        reader(child.stdout.take().unwrap(), itx.clone(), false);
        reader(child.stderr.take().unwrap(), itx.clone(), true);
        let (writer, wrx) = mpsc::sync_channel::<Option<Vec<u8>>>(32);
        let mut stdin = child.stdin.take().unwrap();
        thread::spawn(move || {
            while let Ok(Some(bytes)) = wrx.recv() {
                if stdin.write_all(&bytes).and_then(|_| stdin.flush()).is_err() {
                    let _ = itx.send(Input::WriteFailed);
                    break;
                }
            }
        });
        Ok(Self {
            child,
            input,
            writer,
            lines: Lines::new(crate::protocol::EVENT_LINE_LIMIT),
        })
    }
    fn send(&self, message: serde_json::Value) -> io::Result<()> {
        let mut line = serde_json::to_vec(&message)?;
        line.push(b'\n');
        self.writer
            .try_send(Some(line))
            .map_err(|_| crate::error("Agent input closed"))
    }

    fn response(&mut self, id: u64, ticket: &Ticket) -> io::Result<serde_json::Value> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && ticket.live() {
            match self.input.recv_timeout(Duration::from_millis(100)) {
                Ok(Input::Stdout(chunk)) => {
                    for line in self.lines.push(&chunk) {
                        let msg = line.map_err(crate::error)?;
                        if msg["id"] == id
                            && msg["result"].is_object()
                            && !msg["method"].is_string()
                        {
                            return Ok(msg["result"].clone());
                        }
                        if msg.get("id").is_some() {
                            return Err(crate::error("Agent initialization failed"));
                        }
                    }
                }
                Ok(Input::Stderr) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                _ => break,
            }
        }
        Err(crate::error("Agent initialization stopped"))
    }

    fn healthy(&mut self) -> bool {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return false;
        }
        // Drain trailing notifications before admitting another turn. Never
        // inherit an unanswered request or a result from a queued message.
        for _ in 0..32 {
            match self.input.try_recv() {
                Ok(Input::Stdout(chunk)) => {
                    for line in self.lines.push(&chunk) {
                        let Ok(msg) = line else { return false };
                        if msg.get("id").is_some()
                            || msg["type"] == "control_request"
                            || msg["type"] == "result"
                        {
                            return false;
                        }
                    }
                }
                Ok(Input::Stderr) => {}
                Err(mpsc::TryRecvError::Empty) => return self.lines.at_boundary(),
                _ => return false,
            }
        }
        false
    }
}

#[derive(PartialEq)]
struct Key {
    profile: PathBuf,
    workspace: PathBuf,
    provider: Provider,
    sign_in: String,
    generation: u64,
    configuration: [u8; 32],
}

pub(crate) struct Warm {
    key: Key,
    bridge: Bridge,
    expected: Option<String>,
    pub files: Option<RunFiles>,
    session: Option<String>,
    token: String,
    next: u64,
    reusable: bool,
}
impl Warm {
    pub fn new(
        env: &Environment,
        request: &Request,
        spec: &ProcessSpec,
        servers: &serde_json::Map<String, serde_json::Value>,
        resume: Option<&crate::launch::Resume>,
        token: &str,
    ) -> Result<Self, String> {
        use sha2::{Digest, Sha256};
        let provider = request.provider;
        // These instructions and settings are read by the provider at startup.
        let inputs = [
            request.workspace.join("AGENTS.md"),
            request.workspace.join("CLAUDE.md"),
            request.workspace.join(".claude/settings.json"),
            request.workspace.join(".claude/settings.local.json"),
            request.workspace.join(".mcp.json"),
            env.profile.join("codex-runtime/config.toml"),
            env.profile.join("codex-runtime/AGENTS.md"),
            env.profile.join("claude-runtime/CLAUDE.md"),
            env.profile.join("claude-runtime/settings.json"),
            spec.executable.clone(),
        ]
        .map(|path| std::fs::metadata(path).and_then(|m| m.modified()).ok());
        let configuration = Sha256::digest(
            serde_json::to_vec(&(
                inputs,
                &spec.executable,
                &spec.env,
                &env.executable,
                &env.tools,
                &request.model,
                &request.effort,
                request.access,
                request.approval,
                &request.project,
                &request.role,
                servers,
                // A program that listens since has to be closed too.
                crate::launch::closed(request, spec),
            ))
            .map_err(|e| e.to_string())?,
        )
        .into();
        Ok(Self {
            key: Key {
                profile: env.profile.clone(),
                workspace: request.workspace.clone(),
                provider,
                sign_in: resume.map_or_else(
                    || crate::workspace::sign_in_mark(&env.profile, provider),
                    |r| r.sign_in.clone(),
                ),
                generation: crate::codex_auth::generation(),
                configuration,
            },
            bridge: Bridge::new().map_err(|e| e.to_string())?,
            expected: resume.map(|r| r.session.clone()),
            files: None,
            session: None,
            token: token.into(),
            next: 0,
            reusable: true,
        })
    }
    pub fn connection(&self) -> &str {
        self.bridge.key()
    }
    fn current(&self) -> bool {
        self.bridge.live()
            && self.key.sign_in
                == crate::workspace::sign_in_mark(&self.key.profile, self.key.provider)
            && (self.key.provider != Provider::Chatgpt
                || self.key.generation == crate::codex_auth::generation())
    }
    /// Preparation is deliberately limited to protocol setup. It never
    /// receives a grant, a user message or a turn/start.
    pub(crate) fn prepare(
        mut self,
        spec: ProcessSpec,
        run: Option<crate::codex::Run>,
        ticket: Ticket,
    ) -> io::Result<()> {
        use serde_json::json;
        if !self.current() || !ticket.live() {
            return Ok(());
        }
        let mut pipes = Pipes::open(&spec)?;
        if let Some(run) = run {
            let (method, params) = crate::codex::Client::thread_request(&run);
            pipes.send(
                json!({"id":1,"method":"initialize","params":crate::protocol::initialize()}),
            )?;
            pipes.response(1, &ticket)?;
            if !self.current() || !ticket.live() {
                return Ok(());
            }
            pipes.send(json!({"method":"initialized","params":{}}))?;
            pipes.send(json!({"id":2,"method":method,"params":params}))?;
            let response = pipes.response(2, &ticket)?;
            let session = response["thread"]["id"]
                .as_str()
                .filter(|id| crate::workspace::valid_session_id(id))
                .ok_or_else(|| crate::error("Could not load the thread"))?;
            if self.expected.as_ref().is_some_and(|s| s != session) {
                return Err(crate::error("The thread changed"));
            }
            self.next = 2;
            self.session = Some(session.into());
        } else {
            pipes.send(json!({"type":"control_request","request_id":"prepare","request":{"subtype":"initialize"}}))?;
        }
        let tickets = TICKETS.lock().unwrap();
        if tickets.contains(&ticket.0) {
            self.park(pipes);
        }
        Ok(())
    }
    pub(super) fn open(
        &mut self,
        spec: &ProcessSpec,
        machine: &mut Machine,
        initial: &mut Effects,
    ) -> io::Result<Pipes> {
        cancel(&self.key.workspace);
        let parked = take(&self.key.workspace);
        if let Some(mut parked) = parked
            && parked.since.elapsed() < IDLE_TIMEOUT
            && parked.warm.key == self.key
            && parked.warm.expected == self.expected
            && parked.warm.current()
            && parked.pipes.healthy()
        {
            let mut warm = parked.warm;
            warm.token = std::mem::take(&mut self.token);
            warm.bridge.begin(warm.token.clone());
            if let Machine::Codex(client) = machine {
                *initial = client.loaded(warm.session.as_deref().unwrap(), warm.next);
            }
            *self = warm;
            return Ok(parked.pipes);
        }
        self.bridge.begin(self.token.clone());
        Pipes::open(spec)
    }
    /// Return a parking decision only at the end of the turn. Even if
    /// reuse is unsafe, a panel run owns no more work in this process.
    pub(super) fn completed(&mut self, effects: &mut Effects, machine: &Machine) -> Option<bool> {
        for event in &effects.events {
            match event {
                Event::Session { id, .. } => self.session = Some(id.clone()),
                // A shell command can leave background children. Reap the
                // whole process group at this turn boundary as before.
                Event::Trace { value, .. } if value["toolName"] == "bash" => self.reusable = false,
                Event::Completed { result, .. } => {
                    let closed = self.bridge.end();
                    if !closed
                        || !self.reusable
                        || self.session.is_none()
                        || !matches!(result, RunResult::Success { .. })
                    {
                        return Some(false);
                    }
                    if let Machine::Codex(client) = machine {
                        self.next = client.sequence();
                    }
                    self.expected.clone_from(&self.session);
                    self.token.clear();
                    effects.close_stdin = false;
                    return Some(true);
                }
                _ => {}
            }
        }
        None
    }
    pub(super) fn park(self, mut pipes: Pipes) {
        if !pipes.lines.at_boundary() {
            return;
        }
        pipes.lines = Lines::new(crate::protocol::EVENT_LINE_LIMIT);
        let mut idle = IDLE.lock().unwrap();
        if !SHUTDOWN.load(Ordering::Acquire)
            && self.current()
            && !idle
                .iter()
                .any(|i| i.warm.key.workspace == self.key.workspace)
        {
            idle.push_back(Idle {
                warm: self,
                pipes,
                since: Instant::now(),
            });
            let evicted = (idle.len() > MAX_IDLE).then(|| idle.pop_front());
            drop(idle);
            drop(evicted);
            if !REAPING.swap(true, Ordering::AcqRel) {
                thread::spawn(reap);
            }
        }
    }
}

static SHUTDOWN: AtomicBool = AtomicBool::new(false);
static REAPING: AtomicBool = AtomicBool::new(false);
const MAX_IDLE: usize = 3;
const IDLE_TIMEOUT: Duration = Duration::from_secs(180);

fn reap() {
    loop {
        thread::sleep(Duration::from_secs(5));
        let mut idle = IDLE.lock().unwrap();
        let mut expired = Vec::new();
        for i in (0..idle.len()).rev() {
            let entry = &mut idle[i];
            if entry.since.elapsed() >= IDLE_TIMEOUT
                || !entry.warm.current()
                || !entry.pipes.healthy()
            {
                expired.push(idle.remove(i));
            }
        }
        let empty = idle.is_empty();
        if empty {
            REAPING.store(false, Ordering::Release);
        }
        drop(idle);
        drop(expired);
        if empty {
            return;
        }
    }
}

struct Idle {
    warm: Warm,
    pipes: Pipes,
    since: Instant,
}

static IDLE: Mutex<VecDeque<Idle>> = Mutex::new(VecDeque::new());
fn take(workspace: &Path) -> Option<Idle> {
    let mut idle = IDLE.lock().unwrap();
    let index = idle
        .iter()
        .position(|i| i.warm.key.workspace == workspace)?;
    idle.remove(index)
}
pub fn forget(workspace: &Path) {
    cancel(workspace);
    if let Some(idle) = take(workspace) {
        thread::spawn(move || drop(idle));
    }
}
pub fn shutdown() {
    SHUTDOWN.store(true, Ordering::Release);
    TICKETS.lock().unwrap().clear();
    let idle = std::mem::take(&mut *IDLE.lock().unwrap());
    drop(idle);
}

impl Drop for Pipes {
    fn drop(&mut self) {
        terminate(&mut self.child);
    }
}

static TICKETS: Mutex<Vec<(PathBuf, u64)>> = Mutex::new(Vec::new());
/// Reserve on the composer thread so deletion or Send can cancel even a
/// preparation worker which has yet to start.
pub struct Ticket((PathBuf, u64));
impl Ticket {
    pub(crate) fn live(&self) -> bool {
        TICKETS.lock().unwrap().contains(&self.0)
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        TICKETS.lock().unwrap().retain(|t| *t != self.0);
    }
}
fn cancel(workspace: &Path) {
    TICKETS
        .lock()
        .unwrap()
        .retain(|(path, _)| path != workspace);
}
pub fn reserve(workspace: &Path) -> Option<Ticket> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut tickets = TICKETS.try_lock().ok()?;
    let idle = IDLE.try_lock().ok()?;
    if SHUTDOWN.load(Ordering::Acquire)
        || idle.len() + tickets.len() >= MAX_IDLE
        || idle.iter().any(|i| i.warm.key.workspace == workspace)
        || tickets.iter().any(|(path, _)| path == workspace)
    {
        return None;
    }
    let ticket = (workspace.to_owned(), NEXT.fetch_add(1, Ordering::Relaxed));
    tickets.push(ticket.clone());
    Some(Ticket(ticket))
}
