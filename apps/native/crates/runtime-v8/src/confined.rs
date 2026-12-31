//! A v4 extension from the Store. Its JavaScript runs in a confined helper
//! process ([`StorePool`]); its realm here is a relay that hands each task to
//! the helper. What the extension asks of the app crosses back as copied JSON:
//! every engine call passes its [`Confinement`] first, then reaches this pool's
//! own host under the realm's ordinary name. So the surface tree it commits is
//! drawn by the same native path as any v4 panel, and nothing in the window
//! tells it apart but the calls it is refused.
use super::*;
use std::path::Path;

/// Whether a confined realm may make an engine call now (`fetch` for the
/// web's `fetch`). An error is the refusal the extension's code receives.
pub type Confinement = Arc<dyn Fn(&str, &Value) -> Result<()> + Send + Sync>;

/// The longest one task may take in the helper. Its own watchdog stops
/// runaway JavaScript well before this; this ends a helper that stopped
/// answering at all.
const BACKSTOP: Duration = Duration::from_secs(60);

impl RuntimePool {
    /// `panel`'s realm, running in a confined helper at `executable`. The pool's
    /// host sees it as `V4Extension(panel)`; it never hot reloads.
    pub fn confined_realm(
        &self,
        panel: &str,
        executable: &Path,
        confinement: Confinement,
    ) -> Result<Realm> {
        crate::require_walls()?;
        let name = format!("{}:{:?}", self.scope, RealmKind::V4Extension(panel.into()));
        let mut limits = self.config.limits.clone();
        limits.heap_bytes = crate::host::builtin_heap_bytes(panel);
        limits.initial_heap_bytes = limits.heap_bytes;
        let relay = Arc::new(Relay {
            panel: panel.into(),
            name: name.clone(),
            config: self.config.clone(),
            confinement,
        });
        let pool = StorePool::new(
            executable,
            self.scope.clone(),
            Config {
                admission: Admission::new(limits.heap_bytes * 2),
                limits,
                watchdog: self.config.watchdog.clone(),
                kernel: relay.clone(),
                host: relay.clone(),
                watchdog_hooks: self.config.watchdog_hooks.clone(),
                engine: Some(relay.clone()),
                cache: CodeCache::new(4 * 1024 * 1024),
            },
        )?;
        let helper = pool.helper(panel)?;
        let mailbox = Arc::new(Mailbox::new(self.config.limits.queue_capacity));
        let control = Arc::new(Control {
            active: Mutex::new(None),
            closing: AtomicBool::new(false),
            disposed: AtomicBool::new(false),
            wake: Condvar::new(),
            ids: AtomicU64::new(1),
            culprit: crate::vm::Culprit::default(),
            // The helper holds its own heap; nothing here waits for room.
            admitted: Mutex::new(Some(Ok(()))),
            decided: Condvar::new(),
            panel_memory: None,
        });
        let inner = Arc::new(Inner {
            mailbox: mailbox.clone(),
            control: control.clone(),
            max_source: self.config.limits.max_source_bytes,
        });
        thread::Builder::new()
            .name("pm-v8-confined".into())
            .spawn(move || relay_worker(&mailbox, &control, helper, pool, &relay))
            .map_err(|e| Error::Host(e.to_string()))?;
        Ok(Realm { inner })
    }
}

/// The parent side of the helper's host: its generations become this realm's.
struct Relay {
    panel: String,
    name: String,
    config: Config,
    confinement: Confinement,
}
impl Relay {
    fn ours(&self, generation: &Generation) -> Generation {
        Generation {
            realm: self.name.clone(),
            number: generation.number,
        }
    }
}
impl EngineProxy for Relay {
    fn call(
        &self,
        generation: &Generation,
        operation: &str,
        input: &Value,
        budget: HostBudget,
    ) -> Result<Value> {
        (self.confinement)(operation, input)?;
        self.config
            .engine
            .as_ref()
            .ok_or(Error::Invalid("Engine proxy unavailable"))?
            .call(&self.ours(generation), operation, input, budget)
    }
}
impl KernelHooks for Relay {
    fn load_storage(&self, _: &str) -> Result<Value> {
        self.config.kernel.load_storage(&self.name)
    }
    fn commit_activation(
        &self,
        previous: Option<&Generation>,
        next: &Generation,
        ops: &[Value],
        storage: &Value,
    ) -> Result<()> {
        let previous = previous.map(|g| self.ours(g));
        self.config
            .kernel
            .commit_activation(previous.as_ref(), &self.ours(next), ops, storage)
    }
    fn commit_retained(&self, generation: &Generation, ops: &[Value]) -> Result<()> {
        self.config
            .kernel
            .commit_retained(&self.ours(generation), ops)
    }
    fn revoke_generation(&self, generation: &Generation) {
        self.config.kernel.revoke_generation(&self.ours(generation));
    }
    fn seal_open_gestures(&self, generation: &Generation) {
        self.config
            .kernel
            .seal_open_gestures(&self.ours(generation));
    }
}
impl HostProxy for Relay {
    fn fetch(
        &self,
        generation: &Generation,
        request: FetchRequest,
        cancel: Cancellation,
    ) -> Result<Box<dyn HostRequest>> {
        (self.confinement)("fetch", &json!({"url": request.url}))?;
        self.config
            .host
            .fetch(&self.ours(generation), request, cancel)
    }
    fn console(&self, generation: &Generation, level: &str, message: &str) {
        self.config
            .host
            .console(&self.ours(generation), level, message);
    }
}

/// The realm's owner: one task at a time to the helper, in mailbox order.
fn relay_worker(
    mailbox: &Mailbox,
    control: &Control,
    helper: StoreHelper,
    _pool: StorePool,
    relay: &Relay,
) {
    let receiver = CloseMailbox(mailbox);
    let mut confirmed = false;
    while !control.closing.load(Ordering::Acquire) {
        let Ok(Some(command)) = mailbox.receive(None) else {
            break;
        };
        match command {
            Command::MemoryPressure => {}
            // The helper's heap is its own; the app does not sample it.
            Command::Measure { reply } => complete(reply, Ok(vec![])),
            Command::Reload { reply, .. } => complete(
                reply,
                Err(Error::Invalid("Store extensions do not hot reload")),
            ),
            Command::Eval {
                source,
                expected,
                svelte,
                reply,
                ..
            } => {
                if expected.is_some() || svelte.is_some() {
                    complete(reply, Err(Error::Invalid("Confined realm task")));
                    continue;
                }
                let source = match source {
                    Source::Text(source) => Ok(source),
                    Source::Prepare(prepare) => prepare(),
                };
                let result = source
                    .and_then(|source| helper.eval(source))
                    .and_then(|ticket| answer(ticket, &helper, control))
                    .and_then(|mut evaluation| {
                        // The helper said at its handshake whether its sandbox
                        // holds; without one it runs nothing more.
                        if !confirmed {
                            let confined = helper.status().confinement.get("seatbelt")
                                == Some(&Value::Bool(true));
                            if !confined {
                                return Err(Error::Invalid(
                                    "Store confinement was not established",
                                ));
                            }
                            confirmed = true;
                        }
                        evaluation.generation = relay.ours(&evaluation.generation);
                        Ok(evaluation)
                    });
                if result.is_err() && !confirmed {
                    helper.close();
                }
                complete(reply, result);
                if helper.status().closed {
                    if !control.closing.load(Ordering::Acquire) {
                        let generation = Generation {
                            realm: relay.name.clone(),
                            number: 0,
                        };
                        let message = format!("{} stopped: its process ended", relay.panel);
                        relay.config.host.console(&generation, "error", &message);
                    }
                    break;
                }
            }
        }
    }
    helper.close();
    control.disposed.store(true, Ordering::Release);
    drop(receiver);
}

/// The task's result, or the helper closed when it stops answering or the
/// realm closes while it runs.
fn answer(
    mut ticket: Ticket<Evaluation>,
    helper: &StoreHelper,
    control: &Control,
) -> Result<Evaluation> {
    let deadline = Instant::now() + BACKSTOP;
    loop {
        if let Some(result) = wait_until(&mut ticket, Instant::now() + Duration::from_millis(50)) {
            return result;
        }
        if control.closing.load(Ordering::Acquire) {
            helper.close();
            return Err(Error::Closed);
        }
        if Instant::now() >= deadline {
            helper.close();
            return Err(Error::Host("The extension stopped responding".into()));
        }
    }
}
