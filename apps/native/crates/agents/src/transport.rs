//! Bounded process workers. The UI only enqueues actions and polls events.
//! Pipe writes have their own worker so a runtime which stops reading stdin
//! cannot prevent cancellation, timeouts, or process-group termination.
use crate::{
    Effects, Event, claude, codex, codex_exec,
    delivery::{self, Delivery, Surface},
    protocol::Lines,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TrySendError},
    thread,
    time::{Duration, Instant},
};
mod startup_fallback;
use startup_fallback::StartupFallback;
pub(crate) use startup_fallback::{Direction, spawn_project};
#[derive(Clone, Debug)]
pub struct ProcessSpec {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
}
impl ProcessSpec {
    fn spawn(&self) -> io::Result<Child> {
        let mut c = Command::new(&self.executable);
        c.args(&self.args)
            .current_dir(&self.cwd)
            .env_clear()
            .envs(&self.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            c.process_group(0);
        }
        c.spawn()
    }
}
pub enum Machine {
    Codex(codex::Client),
    Claude(claude::Client),
    CodexExec {
        client: codex_exec::Client,
        output: PathBuf,
    },
}
impl Machine {
    fn surface(&self) -> Surface {
        match self {
            Self::Codex(_) => Surface::Codex,
            Self::Claude(_) => Surface::Claude,
            Self::CodexExec { .. } => Surface::CodexExec,
        }
    }
    fn receive(&mut self, v: Value, now: u64) -> Effects {
        match self {
            Self::Codex(c) => c.receive(v, now),
            Self::Claude(c) => c.receive(v),
            Self::CodexExec { client, .. } => client.receive(v),
        }
    }
    fn tick(&mut self, now: u64) -> Effects {
        match self {
            Self::Codex(c) => c.tick(now),
            Self::Claude(c) => c.tick(now),
            Self::CodexExec { client, .. } => client.tick(now),
        }
    }
    fn stopped(&mut self, reason: &str) -> Effects {
        match self {
            Self::Codex(c) => c.stopped(reason),
            Self::Claude(c) => c.stopped(reason),
            Self::CodexExec { client, .. } => client.stopped(reason),
        }
    }
    fn action(&mut self, a: Action, now: u64) -> (Effects, bool) {
        let warning = |s: String| {
            (
                Effects {
                    events: vec![Event::Warning(s)],
                    ..Effects::default()
                },
                false,
            )
        };
        let optional = |value: Option<Effects>| match value {
            Some(effects) => (effects, true),
            None => (Effects::default(), false),
        };
        let cancel = |effects: Effects| {
            let accepted =
                !effects.events.is_empty() || !effects.outgoing.is_empty() || effects.close_stdin;
            (effects, accepted)
        };
        match a {
            Action::Run(r) => match self {
                Self::Codex(c) => c.run(*r, now).map(|e| (e, true)).unwrap_or_else(warning),
                _ => warning("This process already owns a run".into()),
            },
            Action::Steer {
                run,
                prompt,
                images,
            } => match self {
                Self::Codex(c) => c
                    .steer(&run, &prompt, &images, now)
                    .map(|e| (e, true))
                    .unwrap_or_else(warning),
                Self::Claude(c) if c.run_id() == run => c
                    .steer(&prompt, &images)
                    .map(|e| (e, true))
                    .unwrap_or_else(warning),
                _ => warning("This transport needs a continuation restart".into()),
            },
            Action::Answer { run, item, answers } => match self {
                Self::Codex(c) => optional(c.answer(&run, &item, &answers)),
                Self::Claude(c) if c.run_id() == run => optional(c.answer(&item, &answers)),
                _ => warning("No held question for this run".into()),
            },
            Action::Cancel(run) => match self {
                Self::Codex(c) => optional(c.cancel(&run, now)),
                Self::Claude(c) if c.run_id() == run => cancel(c.cancel()),
                Self::CodexExec { client, .. } if client.run_id() == run => cancel(client.cancel()),
                _ => warning("No active run with this id".into()),
            },
            Action::Shutdown => (Effects::default(), true),
        }
    }
}
pub enum Action {
    Run(Box<codex::Run>),
    Steer {
        run: String,
        prompt: String,
        images: Vec<String>,
    },
    Answer {
        run: String,
        item: String,
        answers: BTreeMap<String, Vec<String>>,
    },
    Cancel(String),
    Shutdown,
}
struct QueuedAction {
    action: Action,
    reply: Option<SyncSender<bool>>,
}
pub struct Handle {
    tx: SyncSender<QueuedAction>,
    events: Receiver<Event>,
    surface: Surface,
    /// Lives as long as the handle (a run's tool grant).
    held: Vec<Box<dyn Send>>,
    pending_events: std::cell::RefCell<std::collections::VecDeque<Event>>,
}
impl Handle {
    /// Host preparation notices arrive before provider events, through both drain APIs.
    pub(crate) fn prepend_events(self, events: Vec<Event>) -> Self {
        self.pending_events.borrow_mut().extend(events);
        self
    }

    /// Keep `value` alive until this handle drops.
    pub fn hold(mut self, value: impl Send + 'static) -> Self {
        self.held.push(Box::new(value));
        self
    }
    pub fn supports_steering(&self) -> bool {
        true
    }
    pub fn supports_live_steering(&self) -> bool {
        self.surface != Surface::CodexExec
    }
    /// On saturation, returns the original action for a later retry.
    /// Asks the worker to cancel `run`, from any thread, for as long as the
    /// worker lives (a sign-out watcher).
    pub fn canceller(&self, run: String) -> impl Fn() + Send + 'static {
        let tx = self.tx.clone();
        move || {
            let _ = tx.try_send(QueuedAction {
                action: Action::Cancel(run.clone()),
                reply: None,
            });
        }
    }
    pub fn send(&self, a: Action) -> Result<(), TrySendError<Action>> {
        self.enqueue(a, None)
    }
    /// Resolves after the protocol machine accepts/rejects the action and its
    /// effects are enqueued. This is stronger than mailbox admission, but not
    /// a provider RPC acknowledgement (interrupt completion remains an event).
    pub fn send_checked(&self, action: Action) -> Result<Receiver<bool>, TrySendError<Action>> {
        let (reply, pending) = mpsc::sync_channel(1);
        self.enqueue(action, Some(reply))?;
        Ok(pending)
    }
    fn enqueue(
        &self,
        action: Action,
        reply: Option<SyncSender<bool>>,
    ) -> Result<(), TrySendError<Action>> {
        self.tx
            .try_send(QueuedAction { action, reply })
            .map_err(|error| match error {
                TrySendError::Full(queued) => TrySendError::Full(queued.action),
                TrySendError::Disconnected(queued) => TrySendError::Disconnected(queued.action),
            })
    }
    /// Consume the same mailbox as `try_event`, preserving inspection events as
    /// typed observations instead of provider callbacks. Choose one drain API.
    pub fn try_delivery(&self) -> Result<Delivery, mpsc::TryRecvError> {
        self.try_event().map(|e| delivery::event(self.surface, e))
    }
    pub fn try_event(&self) -> Result<Event, mpsc::TryRecvError> {
        if let Some(event) = self.pending_events.borrow_mut().pop_front() {
            return Ok(event);
        }
        self.events.try_recv()
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.send(Action::Shutdown);
    }
}
/// A run without a runtime process (`compatible`): its worker takes the
/// handle's actions, each with its acceptance reply, and sends its events.
pub(crate) type Queued = (Action, Option<SyncSender<bool>>);
pub(crate) fn worker(surface: Surface) -> (Handle, Receiver<Queued>, SyncSender<Event>) {
    let (tx, rx) = mpsc::sync_channel::<QueuedAction>(128);
    let (etx, events) = mpsc::sync_channel(256);
    let (atx, actions) = mpsc::sync_channel(128);
    thread::spawn(move || {
        for queued in rx {
            if atx.send((queued.action, queued.reply)).is_err() {
                break;
            }
        }
    });
    let handle = Handle {
        tx,
        events,
        surface,
        held: Vec::new(),
        pending_events: Default::default(),
    };
    (handle, actions, etx)
}
enum Input {
    Stdout(Vec<u8>),
    Stderr,
    McpStartupWarning(String),
    Eof,
    WriteFailed,
}
/// Process startup, signing checks, all IO and shutdown occur off the caller.
pub fn spawn(spec: ProcessSpec, machine: Machine, initial: Vec<Value>) -> Handle {
    spawn_process(
        spec,
        machine,
        Effects {
            outgoing: initial,
            ..Effects::default()
        },
        None,
    )
}

fn spawn_process(
    spec: ProcessSpec,
    mut machine: Machine,
    mut initial: Effects,
    mut fallback: Option<StartupFallback>,
) -> Handle {
    let surface = machine.surface();
    let (tx, rx) = mpsc::sync_channel::<QueuedAction>(128);
    let (etx, events) = mpsc::sync_channel(256);
    thread::spawn(move || {
        let mut child = match spec.spawn() {
            Ok(c) => c,
            Err(err) => {
                let reason = format!("Could not start agent runtime: {err}");
                if let Some(fallback) = fallback {
                    fallback.run(rx, etx, &reason);
                    return;
                }
                for e in machine.stopped(&reason).events {
                    let _ = etx.send(e);
                }
                return;
            }
        };
        let (itx, irx) = mpsc::sync_channel(32);
        reader(child.stdout.take().unwrap(), itx.clone(), false);
        reader(child.stderr.take().unwrap(), itx.clone(), true);
        let (wtx, wrx) = mpsc::sync_channel::<Option<Vec<u8>>>(32);
        let mut stdin = child.stdin.take().unwrap();
        thread::spawn(move || {
            while let Ok(Some(bytes)) = wrx.recv() {
                if stdin.write_all(&bytes).and_then(|_| stdin.flush()).is_err() {
                    let _ = itx.send(Input::WriteFailed);
                    break;
                }
            }
        });
        // Exec reads piped stdin to EOF before resolving its argv prompt.
        // This is startup input completion, not the turn-exit deadline in apply.
        if matches!(&machine, Machine::CodexExec { .. }) {
            let _ = wtx.try_send(None);
        }
        let start = Instant::now();
        let now = || start.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let mut lines = Lines::new(crate::protocol::EVENT_LINE_LIMIT);
        let mut closing = None;
        let mut reason = crate::RUNTIME_STOPPED.to_owned();
        let mut eof = false;
        if let Machine::Codex(c) = &mut machine {
            initial.append(c.start(0));
        }
        let mut stop = apply(surface, initial, &wtx, &etx, &mut closing).is_err();
        while !stop {
            for _ in 0..128 {
                let action = match rx.try_recv() {
                    Ok(a) => a,
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        fallback = None;
                        stop = true;
                        break;
                    }
                };
                if matches!(action.action, Action::Shutdown) {
                    fallback = None;
                    if let Some(reply) = action.reply {
                        let _ = reply.try_send(true);
                    }
                    stop = true;
                    break;
                }
                if let Some(startup) = &mut fallback {
                    match &action.action {
                        Action::Steer {
                            run,
                            prompt,
                            images,
                        } if *run == startup.run_id => {
                            startup.directions.push(Direction {
                                prompt: prompt.clone(),
                                images: images.clone(),
                            });
                        }
                        Action::Cancel(run) if *run == startup.run_id => fallback = None,
                        _ => {}
                    }
                }
                let (effects, accepted) = machine.action(action.action, now());
                let applied = apply(surface, effects, &wtx, &etx, &mut closing);
                if let Some(reply) = action.reply {
                    let _ = reply.try_send(accepted && applied.is_ok());
                }
                if let Err(err) = applied {
                    reason = err.to_string();
                    stop = true;
                    break;
                }
            }
            if stop {
                break;
            }
            match irx.recv_timeout(Duration::from_millis(10)) {
                Ok(Input::Stdout(bytes)) => {
                    for line in lines.push(&bytes) {
                        let e = match line {
                            Ok(v) => machine.receive(v, now()),
                            Err(w) => Effects {
                                events: vec![Event::Warning(w)],
                                ..Effects::default()
                            },
                        };
                        if let Some(failure) = startup_fallback::startup_error(&mut fallback, &e) {
                            reason = failure.to_owned();
                            stop = true;
                            break;
                        }
                        if let Err(err) = apply(surface, e, &wtx, &etx, &mut closing) {
                            reason = err.to_string();
                            stop = true;
                            break;
                        }
                    }
                }
                Ok(Input::Stderr) => {} // drained on a bounded reader; never forward secrets.
                Ok(Input::McpStartupWarning(message)) => {
                    if surface == Surface::CodexExec {
                        let _ = etx.try_send(Event::Warning(message));
                    }
                }
                Ok(Input::WriteFailed) => {
                    reason = "Agent runtime closed its input pipe.".into();
                    stop = true;
                }
                Ok(Input::Eof) => {
                    for v in lines.finish().into_iter().flatten() {
                        let e = machine.receive(v, now());
                        if let Some(failure) = startup_fallback::startup_error(&mut fallback, &e) {
                            reason = failure.to_owned();
                            break;
                        }
                        let _ = apply(surface, e, &wtx, &etx, &mut closing);
                    }
                    eof = true;
                    stop = true;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => stop = true,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            let tick = machine.tick(now());
            if let Some(failure) = startup_fallback::startup_error(&mut fallback, &tick) {
                reason = failure.to_owned();
                break;
            }
            if let Err(err) = apply(surface, tick, &wtx, &etx, &mut closing) {
                reason = err.to_string();
                stop = true;
            }
            // Claude consumes user messages queued before stdin closed. Those
            // follow-up turns use the normal run deadline, not the reap grace.
            if matches!(&machine, Machine::Claude(c) if c.awaiting_steered_exit()) {
                closing = None;
            }
            if closing.is_some_and(|end| Instant::now() >= end) {
                reason = "Agent runtime did not exit after its turn ended.".into();
                stop = true;
            }
        }
        drop(wtx);
        // stdout may close just before process exit. Give it a bounded reap window.
        if eof {
            for _ in 0..20 {
                if child.try_wait().ok().flatten().is_some() {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        if let Machine::CodexExec { client, output } = &mut machine
            && eof
        {
            let status = child.try_wait().ok().flatten().and_then(|s| s.code());
            let message = read_output(output).ok();
            for e in client.exited(status, message).events {
                let _ = etx.try_send(e);
            }
        }
        if eof
            && reason == crate::RUNTIME_STOPPED
            && let Ok(Some(status)) = child.try_wait()
            && !status.success()
        {
            reason = format!("Agent runtime exited without a result ({status}).");
        }
        terminate(&mut child);
        if let Some(fallback) = fallback {
            fallback.run(rx, etx, &reason);
            return;
        }
        // A slow subscriber cannot keep the runtime alive. After termination the
        // final status may wait for its bounded mailbox to drain.
        for event in machine.stopped(&reason).events {
            if etx.send(event).is_err() {
                break;
            }
        }
    });
    Handle {
        tx,
        events,
        surface,
        held: Vec::new(),
        pending_events: Default::default(),
    }
}
fn read_output(path: &Path) -> io::Result<String> {
    let mut o = OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let f = o.open(path)?;
    if !f.metadata()?.is_file() {
        return Err(crate::error("Result is not a regular file"));
    }
    let mut bytes = vec![];
    f.take(32 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 32 * 1024 * 1024 {
        return Err(crate::error("Agent result too large"));
    }
    String::from_utf8(bytes).map_err(|_| crate::error("Agent result is not UTF-8"))
}
fn reader(mut r: impl Read + Send + 'static, tx: SyncSender<Input>, stderr: bool) {
    thread::spawn(move || {
        let mut buf = [0; 8192];
        let mut startup = crate::user_mcp::StderrFailures::default();
        loop {
            match r.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let v = if stderr {
                        for message in startup.push(&buf[..n]) {
                            if tx.send(Input::McpStartupWarning(message)).is_err() {
                                return;
                            }
                        }
                        Input::Stderr
                    } else {
                        Input::Stdout(buf[..n].to_vec())
                    };
                    if tx.send(v).is_err() {
                        return;
                    }
                }
            }
        }
        if stderr {
            for message in startup.finish() {
                let _ = tx.send(Input::McpStartupWarning(message));
            }
        } else {
            let _ = tx.send(Input::Eof);
        }
    });
}
fn apply(
    surface: Surface,
    e: Effects,
    tx: &SyncSender<Option<Vec<u8>>>,
    events: &SyncSender<Event>,
    closing: &mut Option<Instant>,
) -> io::Result<()> {
    for delivery in delivery::ordered(surface, e) {
        match delivery {
            Delivery::Wire(v) => {
                let mut bytes = serde_json::to_vec(&v)?;
                if bytes.len() > 32 * 1024 * 1024 {
                    return Err(crate::error("Agent request exceeds 32 MiB"));
                }
                bytes.push(b'\n');
                tx.try_send(Some(bytes))
                    .map_err(|_| crate::error("Agent runtime is not draining its input"))?;
            }
            Delivery::Callback(event) | Delivery::Inspection(event) => {
                events
                    .try_send(event)
                    .map_err(|_| crate::error("Agent event subscriber is not draining events"))?;
            }
            Delivery::CloseStdin => {
                tx.try_send(None)
                    .map_err(|_| crate::error("Agent runtime is not draining its input"))?;
                *closing = Some(Instant::now() + Duration::from_secs(2));
            }
        }
    }
    Ok(())
}

fn terminate(child: &mut Child) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGTERM);
    }
    for _ in 0..20 {
        if child.try_wait().ok().flatten().is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod user_mcp_stderr_tests {
    use super::*;
    #[test]
    fn stderr_reader_only_exposes_sanitized_mcp_startup_notices() {
        let (tx, rx) = mpsc::sync_channel(32);
        reader(std::io::Cursor::new(b"ordinary sensitive stderr\nMCP client for `fixture` failed to start: sensitive-fixture\n".to_vec()),tx,true);
        let mut messages = vec![];
        for input in rx {
            match input {
                Input::Stderr => {}
                Input::McpStartupWarning(message) => messages.push(message),
                _ => panic!("stderr must not become provider protocol input"),
            }
        }
        assert_eq!(messages.len(), 1);
        assert!(messages[0].contains("fixture"));
        assert!(!messages[0].contains("sensitive"));
    }
}

#[cfg(test)]
mod steering_capability_tests {
    #[test]
    fn all_transports_accept_steering() {
        for surface in [
            super::Surface::Codex,
            super::Surface::Claude,
            super::Surface::Compatible,
            super::Surface::CodexExec,
        ] {
            assert!(super::worker(surface).0.supports_steering());
        }
    }
}

#[cfg(test)]
mod claude_steering_replay_tests {
    use super::*;
    #[test]
    fn claude_steer_replay() {
        for fixture in [
            include_str!("../fixtures/replay/providers/claude-steer.json"),
            include_str!("../fixtures/replay/providers/claude-steer-attachments.json"),
        ] {
            let v: Value = serde_json::from_str(fixture).unwrap();
            let direction = &v["frames"][0]["value"];
            let mut machine = Machine::Claude(claude::Client::new(
                "run".into(),
                crate::approvals::Authority::new(
                    crate::Access::Editor,
                    crate::ApprovalMode::Auto,
                    false,
                )
                .unwrap(),
                0,
            ));
            let (effects, accepted) = machine.action(
                Action::Steer {
                    run: "run".into(),
                    prompt: direction["prompt"].as_str().unwrap().into(),
                    images: serde_json::from_value(direction["images"].clone()).unwrap(),
                },
                0,
            );
            assert!(accepted, "Claude rejected live direction");
            assert_eq!(effects.outgoing, vec![v["frames"][1]["value"].clone()]);
        }
    }
}
