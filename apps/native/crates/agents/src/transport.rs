//! Bounded process workers. The UI only enqueues actions and polls events.
//! Pipe writes have their own worker so a runtime which stops reading stdin
//! cannot prevent cancellation, timeouts, or process-group termination.
use crate::{
    Effects, Event, claude, codex, codex_exec,
    delivery::Surface,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    fs::OpenOptions,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TrySendError},
    thread,
    time::{Duration, Instant},
};
mod bridge;
pub use bridge::AgentConnection;
pub mod warm;
pub(crate) use warm::Warm;
mod startup_fallback;
use startup_fallback::StartupFallback;
pub(crate) use startup_fallback::{Direction, spawn_project};

const EVENT_CAPACITY: usize = 256;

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
        crate::child::own_signals(&mut c).spawn()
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
    /// A direction `action` took in whose reply waits for the provider's
    /// answer (`steered`): the App Server can still refuse it.
    fn awaited(&mut self) -> Option<u64> {
        match self {
            Self::Codex(c) => c.take_awaited(),
            _ => None,
        }
    }
    fn steered(&mut self) -> Vec<(u64, bool)> {
        match self {
            Self::Codex(c) => c.take_steered(),
            _ => vec![],
        }
    }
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
            Action::ResolveStall { run, restart } => match self {
                Self::Codex(c) => optional(c.resolve_stall(&run, restart, now)),
                _ => warning("This run can't restart its turn".into()),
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
    /// The person's answer to a stalled turn: keep waiting, or restart it.
    ResolveStall {
        run: String,
        restart: bool,
    },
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
pub type Queued = (Action, Option<SyncSender<bool>>);
pub fn worker(surface: Surface) -> (Handle, Receiver<Queued>, SyncSender<Event>) {
    let (tx, rx) = mpsc::sync_channel::<QueuedAction>(128);
    let (etx, events) = mpsc::sync_channel(EVENT_CAPACITY);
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
    spawn_prepared(spec, machine, initial, None, None)
}

pub(crate) type BeforeSpawn = Box<dyn FnOnce(&mut ProcessSpec, &mut Machine, &mut Effects) + Send>;

pub(crate) fn spawn_prepared(
    spec: ProcessSpec,
    machine: Machine,
    initial: Vec<Value>,
    before_spawn: Option<BeforeSpawn>,
    warm: Option<Warm>,
) -> Handle {
    spawn_process(
        spec,
        machine,
        Effects {
            outgoing: initial,
            ..Effects::default()
        },
        None,
        before_spawn,
        warm,
    )
}

fn spawn_process(
    mut spec: ProcessSpec,
    mut machine: Machine,
    mut initial: Effects,
    mut fallback: Option<StartupFallback>,
    before_spawn: Option<BeforeSpawn>,
    mut warm: Option<Warm>,
) -> Handle {
    let surface = machine.surface();
    let (tx, rx) = mpsc::sync_channel::<QueuedAction>(128);
    let (etx, events) = mpsc::sync_channel(EVENT_CAPACITY);
    thread::spawn(move || {
        if let Some(prepare) = before_spawn {
            prepare(&mut spec, &mut machine, &mut initial);
        }
        let opened = match &mut warm {
            Some(warm) => warm.open(&spec, &mut machine, &mut initial),
            None => warm::Pipes::open(&spec),
        };
        let mut pipes = match opened {
            Ok(c) => c,
            Err(err) => {
                let reason = format!("Could not start agent runtime: {err}");
                if let Some(fallback) = fallback {
                    fallback.run(rx, Outbox::new(etx), &reason);
                    return;
                }
                drop(rx);
                for e in machine.stopped(&reason).events {
                    let _ = etx.send(e);
                }
                return;
            }
        };
        let warm::Pipes {
            child,
            input: irx,
            writer: wtx,
            lines,
        } = &mut pipes;
        // Exec reads its prompt from piped stdin, to EOF.
        // This is startup input completion, not the turn-exit deadline in apply.
        if let Machine::CodexExec { client, .. } = &mut machine {
            let _ = wtx.try_send(Some(client.take_input()));
            let _ = wtx.try_send(None);
        }
        let start = Instant::now();
        let now = || start.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let mut park = false;
        let mut closing = None;
        let mut reason = crate::RUNTIME_STOPPED.to_owned();
        let mut eof = false;
        if let Machine::Codex(c) = &mut machine {
            initial.append(c.start(0));
        }
        if initial.events.contains(&Event::Ready) {
            fallback = None;
        }
        let mut out = Outbox::new(etx);
        // Replies held for directions the provider hasn't answered yet.
        let mut awaiting = BTreeMap::<u64, SyncSender<bool>>::new();
        let mut stop = apply(surface, initial, wtx, &mut out, &mut closing).is_err();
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
                // An action can itself produce events. Bound repeated submissions
                // during a pause, but always service cancellation and shutdown.
                if out.backlog.len() >= EVENT_CAPACITY
                    && !matches!(action.action, Action::Cancel(_))
                {
                    if let Some(reply) = action.reply {
                        let _ = reply.try_send(false);
                    }
                    continue;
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
                let cancelling = matches!(action.action, Action::Cancel(_));
                let (effects, accepted) = machine.action(action.action, now());
                if accepted && cancelling {
                    // Revoke access before acknowledging Stop, even if the
                    // provider takes time to process its interrupt.
                    drop(warm.take());
                }
                let awaited = machine.awaited();
                let applied = apply(surface, effects, wtx, &mut out, &mut closing);
                if let Some(reply) = action.reply {
                    // Before the runtime is ready, a startup fallback carries
                    // the direction whatever the App Server says.
                    match awaited {
                        Some(token) if accepted && applied.is_ok() && fallback.is_none() => {
                            awaiting.insert(token, reply);
                        }
                        _ => {
                            let _ = reply.try_send(accepted && applied.is_ok());
                        }
                    }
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
            // While the subscriber's mailbox is full, stop reading stdout: the
            // pipe fills and the runtime waits, instead of the turn ending.
            if let Err(err) = out.flush() {
                reason = err.to_string();
                break;
            }
            // A held reply keeps the panel from reading events, so stdout is
            // read on until the provider answers the direction.
            let input = if out.waiting() && awaiting.is_empty() {
                // Keep servicing actions and provider deadlines. A slow reader
                // has no deadline of its own and cannot erase a pending result.
                if let Machine::Codex(c) = &mut machine {
                    c.unread(now());
                }
                thread::sleep(Duration::from_millis(10));
                Err(mpsc::RecvTimeoutError::Timeout)
            } else {
                irx.recv_timeout(Duration::from_millis(10))
            };
            match input {
                Ok(Input::Stdout(bytes)) => {
                    for line in lines.push(&bytes) {
                        let mut e = match line {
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
                        if let Some(warm) = &mut warm
                            && let Some(reuse) = warm.completed(&mut e, &machine)
                        {
                            park = reuse;
                            stop = true;
                        }
                        if let Err(err) = apply(surface, e, wtx, &mut out, &mut closing) {
                            reason = err.to_string();
                            park = false;
                            stop = true;
                            break;
                        }
                    }
                }
                Ok(Input::Stderr) => {} // drained on a bounded reader; never forward secrets.
                Ok(Input::McpStartupWarning(message)) => {
                    if surface == Surface::CodexExec {
                        let _ = out.push(Event::Warning(message));
                    }
                }
                Ok(Input::WriteFailed) => {
                    reason = "Agent runtime closed its input pipe.".into();
                    stop = true;
                }
                Ok(Input::Eof) => {
                    drop(warm.take());
                    for v in lines.finish().into_iter().flatten() {
                        let e = machine.receive(v, now());
                        if let Some(failure) = startup_fallback::startup_error(&mut fallback, &e) {
                            reason = failure.to_owned();
                            break;
                        }
                        let _ = apply(surface, e, wtx, &mut out, &mut closing);
                    }
                    eof = true;
                    stop = true;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => stop = true,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            let tick = machine.tick(now());
            if tick
                .events
                .iter()
                .any(|e| matches!(e, Event::Completed { .. }))
            {
                drop(warm.take());
            }
            if let Some(failure) = startup_fallback::startup_error(&mut fallback, &tick) {
                reason = failure.to_owned();
                break;
            }
            if let Err(err) = apply(surface, tick, wtx, &mut out, &mut closing) {
                reason = err.to_string();
                stop = true;
            }
            for (token, took) in machine.steered() {
                if let Some(reply) = awaiting.remove(&token) {
                    let _ = reply.try_send(took);
                }
            }
            // Claude consumes user messages queued before stdin closed. Those
            // follow-up turns use the normal run deadline, not the reap grace.
            if matches!(&machine, Machine::Claude(c) if c.awaiting_steered_exit()) {
                closing = None;
            }
            // App Server normally lives between turns. Reap an abandoned idle
            // server, but never interrupt an active turn for a slow panel.
            if matches!(&machine, Machine::Codex(c) if c.is_idle())
                && out
                    .blocked
                    .is_some_and(|at| at.elapsed() >= Duration::from_secs(60))
            {
                break;
            }
            if closing.is_some_and(|end| Instant::now() >= end) {
                if out.waiting() && child.try_wait().ok().flatten().is_some() {
                    break;
                }
                reason = "Agent runtime did not exit after its turn ended.".into();
                stop = true;
            }
        }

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
                let _ = out.push(e);
            }
        }
        if eof
            && reason == crate::RUNTIME_STOPPED
            && let Ok(Some(status)) = child.try_wait()
            && !status.success()
        {
            reason = format!("Agent runtime exited without a result ({status}).");
        }
        if park && let Some(warm) = warm {
            warm.park(pipes);
        } else {
            drop(warm);
            drop(pipes);
        }
        if let Some(fallback) = fallback {
            fallback.run(rx, out, &reason);
            return;
        }
        // The panel waits for checked actions before draining. Disconnect them
        // before any blocking send, once the process has been reaped.
        drop(rx);
        // Settled before any blocking send: whatever the provider didn't
        // answer, the turn didn't take.
        let stopped = machine.stopped(&reason);
        for (token, took) in machine.steered() {
            if let Some(reply) = awaiting.remove(&token) {
                let _ = reply.try_send(took);
            }
        }
        drop(awaiting);
        let etx = out.finish();
        for event in stopped.events {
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
    events: &mut Outbox,
    closing: &mut Option<Instant>,
) -> io::Result<()> {
    for v in e.outgoing {
        let mut bytes = serde_json::to_vec(&v)?;
        if bytes.len() > 32 * 1024 * 1024 {
            return Err(crate::error("Agent request exceeds 32 MiB"));
        }
        bytes.push(b'\n');
        tx.try_send(Some(bytes))
            .map_err(|_| crate::error("Agent runtime is not draining its input"))?;
    }
    for event in e.events {
        events.push(event)?;
    }
    if e.close_stdin {
        // Exec already received EOF at startup. Closing its writer a
        // second time would report an accepted Stop as rejected.
        if surface != Surface::CodexExec {
            tx.try_send(None)
                .map_err(|_| crate::error("Agent runtime is not draining its input"))?;
        }
        *closing = Some(Instant::now() + EXIT_GRACE);
    }
    Ok(())
}

/// How long a runtime may take to exit after its turn ends.
const EXIT_GRACE: Duration = Duration::from_secs(2);
/// Keep the rest of the current input chunk in order until the panel
/// catches up. The worker reads no further chunks while events are pending.
struct Outbox {
    tx: SyncSender<Event>,
    backlog: VecDeque<Event>,
    blocked: Option<Instant>,
}
impl Outbox {
    fn new(tx: SyncSender<Event>) -> Self {
        Self {
            tx,
            backlog: VecDeque::new(),
            blocked: None,
        }
    }
    fn push(&mut self, event: Event) -> io::Result<()> {
        self.backlog.push_back(event);
        if self.backlog.len() == 1 {
            self.flush()?;
        }
        Ok(())
    }
    fn waiting(&self) -> bool {
        !self.backlog.is_empty()
    }
    fn flush(&mut self) -> io::Result<()> {
        while let Some(event) = self.backlog.pop_front() {
            match self.tx.try_send(event) {
                Ok(()) => self.blocked = None,
                Err(TrySendError::Full(event)) => {
                    self.backlog.push_front(event);
                    self.blocked.get_or_insert_with(Instant::now);
                    return Ok(());
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.backlog.clear();
                    return Err(crate::error("Agent event subscriber closed"));
                }
            }
        }
        self.blocked = None;
        Ok(())
    }
    /// After the runtime is gone: deliver what is left, then hand back the sender.
    fn finish(mut self) -> SyncSender<Event> {
        for event in self.backlog.drain(..) {
            if self.tx.send(event).is_err() {
                break;
            }
        }
        self.tx
    }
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
mod outbox_tests {
    use super::*;
    fn warning(n: usize) -> Event {
        Event::Warning(n.to_string())
    }
    #[test]
    fn a_full_mailbox_holds_events_in_order_instead_of_failing() {
        let (tx, rx) = mpsc::sync_channel(2);
        let mut out = Outbox::new(tx);
        for n in 0..5 {
            out.push(warning(n)).unwrap();
        }
        assert!(out.waiting());
        let mut seen = vec![];
        while out.waiting() {
            seen.push(rx.try_recv().unwrap());
            out.flush().unwrap();
        }
        seen.extend(rx.try_iter());
        let seen: Vec<_> = seen
            .into_iter()
            .map(|e| match e {
                Event::Warning(n) => n,
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(seen, ["0", "1", "2", "3", "4"]);
    }
    #[test]
    fn a_minute_without_delivery_does_not_discard_the_pending_reply() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut out = Outbox::new(tx);
        out.push(warning(0)).unwrap();
        let reply = Event::Completed {
            run: "r".into(),
            result: crate::RunResult::success("done".into(), crate::Access::Editor),
        };
        out.push(reply.clone()).unwrap();
        out.blocked = Some(Instant::now() - Duration::from_secs(65));
        out.flush().unwrap();
        assert_eq!(rx.try_recv().unwrap(), warning(0));
        out.flush().unwrap();
        assert_eq!(rx.try_recv().unwrap(), reply);
        assert!(!out.waiting());
    }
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
