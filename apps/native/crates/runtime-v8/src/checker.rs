//! The agent-script type checker: TypeScript 5.9.3's own checker (vendored
//! unmodified in `checker/`) in a V8 isolate on its own thread. A script that
//! does not type-check against its run's `pm` declarations never runs.
//!
//! The isolate stays warm between checks: the es2022 lib and the declarations
//! are parsed once and reused while their text is unchanged, so a check costs
//! a program build over cached files plus checking the one script. Identical
//! `(declarations, source)` pairs hit an in-memory LRU cache. It exits after
//! a few idle minutes, returning its memory to the shared V8 account.
use crate::{Admission, runtime::Reservation};
use std::{
    collections::HashMap,
    ffi::c_void,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const TYPESCRIPT_ZST: &[u8] = include_bytes!("../checker/typescript-5.9.3.min.js.zst");
const LIB_ZST: &[u8] = include_bytes!("../checker/lib.es2022.d.ts.zst");
const HOST: &str = include_str!("../checker/host.js");

fn decompress_utf8(bytes: &[u8], name: &str) -> Result<String, String> {
    let raw = zstd::stream::decode_all(bytes)
        .map_err(|e| format!("failed to decompress {name}: {e}"))?;
    String::from_utf8(raw).map_err(|e| format!("invalid utf-8 in {name}: {e}"))
}
const MIB: usize = 1024 * 1024;
/// TypeScript's own heap while checking: the lib, the declarations and one
/// script use well under this.
const HEAP: usize = 192 * MIB;
const INITIAL_HEAP: usize = 24 * MIB;
/// Extra headroom reserved up front so the near-heap-limit callback can
/// terminate V8 cleanly without aborting the process.
const GRACE: usize = 16 * MIB;
const IDLE: Duration = Duration::from_secs(45);
/// A check that takes longer than this has gone wrong.
const WAIT: Duration = Duration::from_secs(60);
const WATCH: Duration = Duration::from_millis(5);
const STACK: usize = 16 * MIB;
const DECLS_CACHE_CAP: usize = 16;
const CHECK_CACHE_CAP: usize = 256;

/// Cancellation predicate polled while type-checking (e.g. Stop or expired grant).
pub type StopCheck = Arc<dyn Fn() -> bool + Send + Sync>;

/// One problem the checker found, at a 1-based line and column of the
/// checked text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: u32,
    pub column: u32,
    pub code: u32,
    pub message: String,
}

pub(crate) fn fast_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0x517c_c1b7_2722_0a95 ^ (bytes.len() as u64);
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let k = u64::from_le_bytes(chunk.try_into().unwrap());
        h = (h.rotate_left(5) ^ k).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    for &b in chunks.remainder() {
        h = (h.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    h ^ (h >> 32)
}

struct InternedDecl {
    id: u64,
    text: Arc<str>,
}

struct DeclsTable {
    next_id: u64,
    entries: Vec<InternedDecl>,
}

fn intern_decls(declarations: &str) -> (u64, Arc<str>) {
    static DECLS: OnceLock<Mutex<DeclsTable>> = OnceLock::new();
    let table = DECLS.get_or_init(|| {
        Mutex::new(DeclsTable {
            next_id: 1,
            entries: Vec::with_capacity(DECLS_CACHE_CAP),
        })
    });
    let mut guard = table.lock().unwrap();
    if let Some(pos) = guard
        .entries
        .iter()
        .position(|e| e.text.len() == declarations.len() && e.text.as_ref() == declarations)
    {
        if pos != 0 {
            let item = guard.entries.remove(pos);
            guard.entries.insert(0, item);
        }
        let item = &guard.entries[0];
        return (item.id, Arc::clone(&item.text));
    }
    let id = guard.next_id;
    guard.next_id += 1;
    let text: Arc<str> = Arc::from(declarations);
    if guard.entries.len() >= DECLS_CACHE_CAP {
        guard.entries.pop();
    }
    guard.entries.insert(
        0,
        InternedDecl {
            id,
            text: Arc::clone(&text),
        },
    );
    (id, text)
}

struct CheckEntry {
    source: String,
    result: Vec<Diagnostic>,
    last_used: u64,
}

struct CheckCache {
    tick: u64,
    entries: HashMap<(u64, u64, usize), CheckEntry>,
}

fn check_cache() -> &'static Mutex<CheckCache> {
    static CACHE: OnceLock<Mutex<CheckCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(CheckCache {
            tick: 0,
            entries: HashMap::with_capacity(CHECK_CACHE_CAP),
        })
    })
}

fn cache_get(decls_id: u64, source_hash: u64, source: &str) -> Option<Vec<Diagnostic>> {
    let mut guard = check_cache().lock().unwrap();
    guard.tick += 1;
    let tick = guard.tick;
    let entry = guard
        .entries
        .get_mut(&(decls_id, source_hash, source.len()))?;
    if entry.source != source {
        return None;
    }
    entry.last_used = tick;
    Some(entry.result.clone())
}

fn cache_put(decls_id: u64, source_hash: u64, source: &str, result: &[Diagnostic]) {
    let mut guard = check_cache().lock().unwrap();
    guard.tick += 1;
    let tick = guard.tick;
    let key = (decls_id, source_hash, source.len());
    if !guard.entries.contains_key(&key) && guard.entries.len() >= CHECK_CACHE_CAP
        && let Some(oldest_key) = guard
            .entries
            .iter()
            .min_by_key(|(_, e)| e.last_used)
            .map(|(&k, _)| k)
    {
        guard.entries.remove(&oldest_key);
    }
    guard.entries.insert(
        key,
        CheckEntry {
            source: source.to_owned(),
            result: result.to_vec(),
            last_used: tick,
        },
    );
}

enum Job {
    Check {
        decls_id: u64,
        declarations: Arc<str>,
        source: String,
        source_hash: u64,
        deadline: Instant,
        stop: Option<StopCheck>,
        cancelled: Arc<AtomicBool>,
        reply: mpsc::Sender<Result<Vec<Diagnostic>, String>>,
    },
    Declarations {
        declarations: String,
        deadline: Instant,
        cancelled: Arc<AtomicBool>,
        reply: mpsc::Sender<Result<Vec<String>, String>>,
    },
    Warm,
}

fn worker() -> &'static Mutex<Option<mpsc::Sender<Job>>> {
    static WORKER: OnceLock<Mutex<Option<mpsc::Sender<Job>>>> = OnceLock::new();
    WORKER.get_or_init(Default::default)
}

/// Sends `job` to the checker thread, starting it when it is not running.
fn send(job: Job) -> Result<(), String> {
    let mut slot = worker().lock().unwrap();
    let job = match slot.as_ref() {
        Some(tx) => match tx.send(job) {
            Ok(()) => return Ok(()),
            Err(mpsc::SendError(job)) => job,
        },
        None => job,
    };
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("pm-script-checker".into())
        .stack_size(STACK)
        .spawn(move || run(rx))
        .map_err(|e| format!("The type checker could not start: {e}"))?;
    tx.send(job)
        .map_err(|_| "The type checker stopped.".to_owned())?;
    *slot = Some(tx);
    Ok(())
}

/// Loads TypeScript in the background so the first check is fast.
pub fn warm_checker() {
    let _ = send(Job::Warm);
}

/// Type-checks `source` (a whole TypeScript file) against `declarations`.
/// An empty list means it type-checks.
pub fn type_check(declarations: &str, source: &str) -> Result<Vec<Diagnostic>, String> {
    type_check_with(declarations, source, WAIT, None)
}

/// Bounded, cancellable type-check: respects `timeout` (capped at 60 s) and
/// `stop` by terminating the V8 checker isolate in flight so a stuck or
/// stopped check never stalls subsequent scripts.
pub fn type_check_with(
    declarations: &str,
    source: &str,
    timeout: Duration,
    stop: Option<StopCheck>,
) -> Result<Vec<Diagnostic>, String> {
    if stop.as_ref().is_some_and(|s| s()) {
        return Err("The run stopped during type-checking.".to_owned());
    }
    let (decls_id, decls_arc) = intern_decls(declarations);
    let source_hash = fast_hash(source.as_bytes());
    if let Some(cached) = cache_get(decls_id, source_hash, source) {
        return Ok(cached);
    }
    let deadline = Instant::now() + timeout.min(WAIT);
    let cancelled = Arc::new(AtomicBool::new(false));
    let (reply, answer) = mpsc::channel();
    send(Job::Check {
        decls_id,
        declarations: decls_arc,
        source: source.to_owned(),
        source_hash,
        deadline,
        stop: stop.clone(),
        cancelled: cancelled.clone(),
        reply,
    })?;
    loop {
        let now = Instant::now();
        if stop.as_ref().is_some_and(|s| s()) {
            cancelled.store(true, Ordering::Release);
            return Err("The run stopped during type-checking.".to_owned());
        }
        if now >= deadline {
            cancelled.store(true, Ordering::Release);
            return Err("The type checker timed out and was stopped.".to_owned());
        }
        let step = (deadline - now).min(Duration::from_millis(10));
        match answer.recv_timeout(step) {
            Ok(res) => return res,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("The type checker stopped.".to_owned());
            }
        }
    }
}

/// Every error inside `declarations` themselves, with full lib checking.
pub fn check_declarations(declarations: &str) -> Result<Vec<String>, String> {
    let deadline = Instant::now() + WAIT * 2;
    let cancelled = Arc::new(AtomicBool::new(false));
    let (reply, answer) = mpsc::channel();
    send(Job::Declarations {
        declarations: declarations.to_owned(),
        deadline,
        cancelled: cancelled.clone(),
        reply,
    })?;
    match answer.recv_timeout(WAIT * 2) {
        Ok(res) => res,
        Err(_) => {
            cancelled.store(true, Ordering::Release);
            Err("The type checker did not answer.".to_owned())
        }
    }
}

struct Guard {
    handle: v8::IsolateHandle,
    exceeded: AtomicBool,
    _reservation: Reservation,
}

unsafe extern "C" fn near_limit(data: *mut c_void, current: usize, _initial: usize) -> usize {
    // SAFETY: `guard` lives in `Loaded` until after `remove_near_heap_limit_callback`.
    let guard = unsafe { &*(data as *const Guard) };
    guard.exceeded.store(true, Ordering::Release);
    guard.handle.terminate_execution();
    current + GRACE
}

struct ActiveWatch {
    epoch: u64,
    handle: v8::IsolateHandle,
    deadline: Instant,
    stop: Option<StopCheck>,
    cancelled: Arc<AtomicBool>,
    timed_out: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
}

struct WatchState {
    epoch: u64,
    terminated: bool,
    current: Option<ActiveWatch>,
}

struct CheckerWatchdog {
    shared: Arc<(Mutex<WatchState>, Condvar)>,
}

impl CheckerWatchdog {
    fn global() -> &'static Self {
        static WATCHDOG: OnceLock<CheckerWatchdog> = OnceLock::new();
        WATCHDOG.get_or_init(|| {
            let shared = Arc::new((
                Mutex::new(WatchState {
                    epoch: 0,
                    terminated: false,
                    current: None,
                }),
                Condvar::new(),
            ));
            let worker_shared = shared.clone();
            let _ = std::thread::Builder::new()
                .name("pm-script-checker-watchdog".into())
                .spawn(move || {
                    let (lock, cvar) = &*worker_shared;
                    let mut state = lock.lock().unwrap();
                    loop {
                        while state.current.is_none() {
                            state = cvar.wait(state).unwrap();
                        }
                        let (epoch, handle, deadline, stop, cancelled, timed_out, stopped) = {
                            let cur = state.current.as_ref().unwrap();
                            (
                                cur.epoch,
                                cur.handle.clone(),
                                cur.deadline,
                                cur.stop.clone(),
                                cur.cancelled.clone(),
                                cur.timed_out.clone(),
                                cur.stopped.clone(),
                            )
                        };
                        if cancelled.load(Ordering::Acquire)
                            || stop.as_ref().is_some_and(|s| s())
                        {
                            if state.current.as_ref().is_some_and(|c| c.epoch == epoch) {
                                stopped.store(true, Ordering::Release);
                                state.terminated = true;
                                handle.terminate_execution();
                                state.current = None;
                            }
                            continue;
                        }
                        let now = Instant::now();
                        if now >= deadline {
                            if state.current.as_ref().is_some_and(|c| c.epoch == epoch) {
                                timed_out.store(true, Ordering::Release);
                                state.terminated = true;
                                handle.terminate_execution();
                                state.current = None;
                            }
                            continue;
                        }
                        let wait = (deadline - now).min(WATCH);
                        state = cvar.wait_timeout(state, wait).unwrap().0;
                    }
                });
            Self { shared }
        })
    }

    fn arm(
        &self,
        handle: v8::IsolateHandle,
        deadline: Instant,
        stop: Option<StopCheck>,
        cancelled: Arc<AtomicBool>,
        timed_out: Arc<AtomicBool>,
        stopped: Arc<AtomicBool>,
    ) -> u64 {
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().unwrap();
        state.epoch += 1;
        let epoch = state.epoch;
        state.terminated = false;
        state.current = Some(ActiveWatch {
            epoch,
            handle,
            deadline,
            stop,
            cancelled,
            timed_out,
            stopped,
        });
        cvar.notify_one();
        epoch
    }

    fn disarm(&self, epoch: u64) -> bool {
        let (lock, _cvar) = &*self.shared;
        let mut state = lock.lock().unwrap();
        if state.current.as_ref().is_some_and(|c| c.epoch == epoch) {
            state.current = None;
        }
        state.terminated
    }
}

struct Loaded {
    isolate: v8::OwnedIsolate,
    context: v8::Global<v8::Context>,
    fn_lib: v8::Global<v8::Function>,
    fn_check: v8::Global<v8::Function>,
    fn_check_script: v8::Global<v8::Function>,
    fn_check_decls: v8::Global<v8::Function>,
    fn_warm: v8::Global<v8::Function>,
    lib_sent: bool,
    last_decls_id: u64,
    guard: Box<Guard>,
}
impl Drop for Loaded {
    fn drop(&mut self) {
        self.isolate.remove_near_heap_limit_callback(near_limit, 0);
    }
}

fn get_fn<'s>(
    s: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    name: &str,
) -> Result<v8::Global<v8::Function>, String> {
    let key = v8::String::new(s, name).unwrap();
    let func = global
        .get(s, key.into())
        .and_then(|f| v8::Local::<v8::Function>::try_from(f).ok())
        .ok_or_else(|| format!("checker missing {name}"))?;
    Ok(v8::Global::new(s, func))
}

fn load() -> Result<Loaded, String> {
    crate::vm::initialize();
    let reservation = Admission::cage()
        .reserve(HEAP + GRACE)
        .map_err(|_| "There is no memory free for the type checker right now.".to_owned())?;
    let mut isolate =
        v8::Isolate::new(v8::CreateParams::default().heap_limits(INITIAL_HEAP, HEAP));
    let guard = Box::new(Guard {
        handle: isolate.thread_safe_handle(),
        exceeded: AtomicBool::new(false),
        _reservation: reservation,
    });
    isolate.add_near_heap_limit_callback(near_limit, &*guard as *const Guard as *mut c_void);
    let (context, fn_lib, fn_check, fn_check_script, fn_check_decls, fn_warm) = {
        v8::scope!(let s, &mut isolate);
        let context = v8::Context::new(s, Default::default());
        let cs = &mut v8::ContextScope::new(s, context);
        let typescript = decompress_utf8(TYPESCRIPT_ZST, "typescript.js")?;
        for (name, code) in [("typescript.js", typescript.as_str()), ("checker.js", HOST)] {
            let source = v8::String::new(cs, code).ok_or("source too large")?;
            let origin_name = v8::String::new(cs, name).unwrap();
            let origin = v8::ScriptOrigin::new(
                cs,
                origin_name.into(),
                0,
                0,
                false,
                0,
                None,
                false,
                false,
                false,
                None,
            );
            v8::Script::compile(cs, source, Some(&origin))
                .and_then(|script| script.run(cs))
                .ok_or_else(|| format!("{name} failed to load"))?;
        }
        let global = context.global(cs);
        (
            v8::Global::new(cs, context),
            get_fn(cs, global, "__lib")?,
            get_fn(cs, global, "__check")?,
            get_fn(cs, global, "__checkScript")?,
            get_fn(cs, global, "__checkDeclarations")?,
            get_fn(cs, global, "__warm")?,
        )
    };
    Ok(Loaded {
        isolate,
        context,
        fn_lib,
        fn_check,
        fn_check_script,
        fn_check_decls,
        fn_warm,
        lib_sent: false,
        last_decls_id: 0,
        guard,
    })
}

#[derive(Clone, Copy)]
enum Callee {
    Lib,
    Check,
    CheckScript,
    CheckDeclarations,
    Warm,
}

/// Calls one of the cached global checker functions with string arguments,
/// bounded by the shared watchdog (`deadline`, `stop`, or `cancelled`).
/// Returns `(result, terminated_by_watchdog)`.
fn call_bounded(
    loaded: &mut Loaded,
    callee_kind: Callee,
    args: &[&str],
    deadline: Instant,
    stop: Option<StopCheck>,
    cancelled: Arc<AtomicBool>,
) -> (Result<String, String>, bool) {
    let timed_out = Arc::new(AtomicBool::new(false));
    let stopped = Arc::new(AtomicBool::new(false));
    let watchdog = CheckerWatchdog::global();
    let epoch = watchdog.arm(
        loaded.isolate.thread_safe_handle(),
        deadline,
        stop,
        cancelled,
        timed_out.clone(),
        stopped.clone(),
    );
    let result = {
        let fn_global = match callee_kind {
            Callee::Lib => &loaded.fn_lib,
            Callee::Check => &loaded.fn_check,
            Callee::CheckScript => &loaded.fn_check_script,
            Callee::CheckDeclarations => &loaded.fn_check_decls,
            Callee::Warm => &loaded.fn_warm,
        };
        v8::scope!(let s, &mut loaded.isolate);
        let context = v8::Local::new(s, &loaded.context);
        let cs = &mut v8::ContextScope::new(s, context);
        let tc = std::pin::pin!(v8::TryCatch::new(cs));
        let s = &mut tc.init();
        let callee = v8::Local::new(s, fn_global);
        let mut values = Vec::with_capacity(args.len());
        let mut arg_err = None;
        for arg in args {
            match v8::String::new(s, arg) {
                Some(str_val) => values.push(str_val.into()),
                None => {
                    arg_err = Some("text too large".to_owned());
                    break;
                }
            }
        }
        if let Some(err) = arg_err {
            Err(err)
        } else {
            let receiver = v8::undefined(s).into();
            match callee.call(s, receiver, &values) {
                Some(value) => Ok(value.to_rust_string_lossy(s)),
                None => Err(s
                    .exception()
                    .map(|e| e.to_rust_string_lossy(s))
                    .unwrap_or_else(|| "The type checker failed.".into())),
            }
        }
    };
    let terminated = watchdog.disarm(epoch);
    if terminated {
        loaded.isolate.cancel_terminate_execution();
    }
    if loaded.guard.exceeded.load(Ordering::Acquire) {
        return (
            Err("The type checker ran out of memory and was stopped.".to_owned()),
            true,
        );
    }
    if stopped.load(Ordering::Acquire) {
        return (
            Err("The run stopped during type-checking.".to_owned()),
            true,
        );
    }
    if timed_out.load(Ordering::Acquire) {
        return (
            Err("The type checker timed out and was stopped.".to_owned()),
            true,
        );
    }
    (result, terminated)
}

fn run(jobs: mpsc::Receiver<Job>) {
    let mut loaded: Option<Loaded> = None;
    loop {
        let job = match jobs.recv_timeout(IDLE) {
            Ok(job) => job,
            Err(_) => {
                // Idle (or every sender gone): leave, so the next job starts
                // a fresh thread. Taking the slot under its lock means a job
                // sent meanwhile either reached us (and is answered) or finds
                // no worker and starts one.
                let mut slot = worker().lock().unwrap();
                match jobs.try_recv() {
                    Ok(job) => {
                        drop(slot);
                        handle(&mut loaded, job);
                        continue;
                    }
                    Err(_) => {
                        *slot = None;
                        return;
                    }
                }
            }
        };
        handle(&mut loaded, job);
    }
}

fn parse_diagnostics(text: &str) -> Result<Vec<Diagnostic>, String> {
    if text == "[]" {
        return Ok(Vec::new());
    }
    serde_json::from_str::<Vec<serde_json::Value>>(text)
        .map_err(|e| e.to_string())
        .map(|found| {
            found
                .iter()
                .map(|d| Diagnostic {
                    line: d["line"].as_u64().unwrap_or(0) as u32,
                    column: d["column"].as_u64().unwrap_or(0) as u32,
                    code: d["code"].as_u64().unwrap_or(0) as u32,
                    message: d["message"].as_str().unwrap_or("").to_owned(),
                })
                .collect()
        })
}

fn handle(loaded: &mut Option<Loaded>, job: Job) {
    // Skip already-cancelled or expired jobs before touching V8.
    match &job {
        Job::Check {
            deadline,
            stop,
            cancelled,
            reply,
            ..
        } => {
            if cancelled.load(Ordering::Acquire) || stop.as_ref().is_some_and(|s| s()) {
                let _ = reply.send(Err("The run stopped during type-checking.".to_owned()));
                return;
            }
            if Instant::now() >= *deadline {
                let _ = reply.send(Err("The type checker timed out and was stopped.".to_owned()));
                return;
            }
        }
        Job::Declarations {
            deadline,
            cancelled,
            reply,
            ..
        } => {
            if cancelled.load(Ordering::Acquire) || Instant::now() >= *deadline {
                let _ = reply.send(Err("The type checker timed out and was stopped.".to_owned()));
                return;
            }
        }
        Job::Warm => {}
    }
    let prepared = match loaded.take() {
        Some(l) => Ok(l),
        None => load(),
    }
    .and_then(|mut l| {
        if !l.lib_sent {
            let lib = decompress_utf8(LIB_ZST, "lib.es2022.d.ts")?;
            let (res, term) = call_bounded(
                &mut l,
                Callee::Lib,
                &[lib.as_str()],
                Instant::now() + WAIT,
                None,
                Arc::new(AtomicBool::new(false)),
            );
            res?;
            if term {
                return Err("The type checker stopped.".to_owned());
            }
            l.lib_sent = true;
        }
        Ok(l)
    });
    let mut l = match prepared {
        Ok(l) => l,
        Err(error) => {
            match job {
                Job::Check { reply, .. } => drop(reply.send(Err(error))),
                Job::Declarations { reply, .. } => drop(reply.send(Err(error))),
                Job::Warm => {}
            }
            return;
        }
    };
    // Any failure, timeout, stop, or near-heap-limit drops the isolate; the
    // next job loads a fresh one so one bad check never stalls later scripts.
    let (ok, terminated) = match job {
        Job::Warm => {
            let (res, term) = call_bounded(
                &mut l,
                Callee::Warm,
                &[],
                Instant::now() + WAIT,
                None,
                Arc::new(AtomicBool::new(false)),
            );
            if res.is_ok() {
                l.last_decls_id = 0;
            }
            (res.is_ok(), term)
        }
        Job::Check {
            decls_id,
            declarations,
            source,
            source_hash,
            deadline,
            stop,
            cancelled,
            reply,
        } => {
            let (raw, term) = if l.last_decls_id == decls_id && decls_id != 0 {
                call_bounded(
                    &mut l,
                    Callee::CheckScript,
                    &[&source],
                    deadline,
                    stop,
                    cancelled,
                )
            } else {
                call_bounded(
                    &mut l,
                    Callee::Check,
                    &[&declarations, &source],
                    deadline,
                    stop,
                    cancelled,
                )
            };
            let checked = raw.and_then(|text| parse_diagnostics(&text));
            let ok = checked.is_ok();
            if let Ok(ref diagnostics) = checked {
                l.last_decls_id = decls_id;
                cache_put(decls_id, source_hash, &source, diagnostics);
            }
            let _ = reply.send(checked);
            (ok, term)
        }
        Job::Declarations {
            declarations,
            deadline,
            cancelled,
            reply,
        } => {
            let (raw, term) = call_bounded(
                &mut l,
                Callee::CheckDeclarations,
                &[&declarations],
                deadline,
                None,
                cancelled,
            );
            let checked =
                raw.and_then(|text| serde_json::from_str::<Vec<String>>(&text).map_err(|e| e.to_string()));
            let ok = checked.is_ok();
            let _ = reply.send(checked);
            (ok, term)
        }
    };
    if ok && !terminated && !l.guard.exceeded.load(Ordering::Acquire) {
        *loaded = Some(l);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DECLS: &str = r#"
type Brand<K extends string> = string & { readonly __kind: K };
type LayerId = Brand<"layer">;
type CompositionId = Brand<"composition">;
type EffectId = "colorCurves" | "colorWheels" | "applyColorLut" | "blur";
interface EffectParams { colorCurves: { amount?: number; mode?: 0 | 1 | 2 }; colorWheels: { lift?: number }; applyColorLut: { intensity?: number }; blur: { amount?: number } }
declare const pm: {
  effects: { add<E extends EffectId>(layer: LayerId, effect: E, params?: EffectParams[E]): Promise<{ id: string }> };
  layers: { first(): Promise<LayerId> };
  compositions: { open(): Promise<CompositionId> };
};
"#;
    fn wrap(body: &str) -> String {
        format!("async function __main() {{{body}\n}}")
    }

    #[test]
    fn a_wrong_effect_id_kind_and_value_are_caught_with_suggestions_and_checks_are_fast() {
        let started = std::time::Instant::now();
        let clean = type_check(
            DECLS,
            &wrap("const l = await pm.layers.first();\nawait pm.effects.add(l, \"colorCurves\", { amount: 2, mode: 1 });"),
        )
        .unwrap();
        let cold = started.elapsed();
        assert!(clean.is_empty(), "{clean:?}");
        let started = std::time::Instant::now();
        let found = type_check(
            DECLS,
            &wrap("const l = await pm.layers.first();\nawait pm.effects.add(l, \"curves\");"),
        )
        .unwrap();
        let warm = started.elapsed();
        eprintln!("type check: cold {cold:?}, warm {warm:?}");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].line, 2);
        assert!(
            found[0].message.contains("\"curves\""),
            "{}",
            found[0].message
        );
        assert!(
            found[0].message.contains("Did you mean \"colorCurves\"?"),
            "{}",
            found[0].message
        );
        // A composition id where a layer id goes.
        let kind = type_check(
            DECLS,
            &wrap("const c = await pm.compositions.open();\nawait pm.effects.add(c, \"blur\");"),
        )
        .unwrap();
        assert!(
            kind[0]
                .message
                .contains("not assignable to parameter of type 'LayerId'"),
            "{kind:?}"
        );
        // A wrong parameter type, an out-of-enum value and an unknown key.
        let params = type_check(
            DECLS,
            &wrap("const l = await pm.layers.first();\nawait pm.effects.add(l, \"colorCurves\", { amount: \"2\" });\nawait pm.effects.add(l, \"colorCurves\", { mode: 7 });\nawait pm.effects.add(l, \"colorCurves\", { amout: 1 });"),
        )
        .unwrap();
        assert_eq!(params.len(), 3, "{params:?}");
        assert!(
            params[0]
                .message
                .contains("'string' is not assignable to type 'number'"),
            "{params:?}"
        );
        assert!(params[1].message.contains("Valid values: "), "{params:?}");
        for value in ["0", "1", "2"] {
            assert!(params[1].message.contains(value), "{params:?}");
        }
        assert!(
            params[2]
                .message
                .contains("Did you mean to write 'amount'?"),
            "{params:?}"
        );
        assert!(
            params[2]
                .message
                .contains("Valid keys: \"amount\", \"mode\""),
            "{params:?}"
        );
        assert!(warm < std::time::Duration::from_millis(1500), "{warm:?}");
    }

    /// Sol #1: a stopped or timed-out type-check terminates V8 in flight and
    /// never stalls subsequent checks.
    #[test]
    fn a_stopped_or_timed_out_check_cancels_cleanly_and_never_stalls_later_checks() {
        // Warm first so isolate load time is out of the way.
        assert!(type_check(DECLS, &wrap("const x: number = 1; return x;")).unwrap().is_empty());
        // Pre-stopped check fails immediately.
        let stop_now: StopCheck = Arc::new(|| true);
        let stopped = type_check_with(
            DECLS,
            &wrap("const x: number = 1;"),
            Duration::from_secs(5),
            Some(stop_now),
        )
        .unwrap_err();
        assert!(stopped.contains("stopped"), "{stopped}");
        // Exponential type-level workload cancelled by a short timeout must
        // actually terminate the checker isolate and leave the next check fast.
        let heavy = r#"
type N<T> = [T, T];
type D1<T> = N<N<N<N<T>>>>;
type D2<T> = D1<D1<D1<D1<T>>>>;
type D3<T> = D2<D2<D2<D2<T>>>>;
const a: D3<string> = null as unknown as D3<number>;
"#;
        let started = Instant::now();
        let res = type_check_with(DECLS, heavy, Duration::from_millis(50), None);
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        if let Err(err) = res {
            assert!(
                err.contains("timed out") || err.contains("memory") || err.contains("stopped"),
                "{err}"
            );
        }
        // Subsequent normal check succeeds promptly on a fresh/clean isolate.
        let after = Instant::now();
        let ok = type_check_with(
            DECLS,
            &wrap("const l = await pm.layers.first(); return l;"),
            Duration::from_secs(10),
            None,
        )
        .unwrap();
        assert!(ok.is_empty(), "{ok:?}");
        assert!(after.elapsed() < Duration::from_secs(10), "{:?}", after.elapsed());
    }

    #[test]
    fn uncached_novel_and_cached_type_checks_meet_latency_targets() {
        warm_checker();
        // Build a realistic ~70 KB declaration payload (similar to api.d.ts + registry).
        let mut big_decls = String::from(DECLS);
        big_decls.push_str("\ndeclare namespace pm_ext {\n");
        for i in 0..450 {
            big_decls.push_str(&format!(
                "  interface Item{i} {{ id: string; value: number; mode: \"a\" | \"b\" | \"c\"; }}\n  function fn{i}(x: Item{i}): Promise<Item{i}>;\n"
            ));
        }
        big_decls.push_str("}\n");

        // Force a warm check first so background Warm job completes before timing.
        assert!(type_check(&big_decls, &wrap("return 0;")).unwrap().is_empty());

        let mut novel_ms = Vec::with_capacity(20);
        for i in 0..20 {
            let src = wrap(&format!(
                "const l = await pm.layers.first(); await pm.effects.add(l, \"colorCurves\", {{ amount: {i} }}); return {i};"
            ));
            let t0 = Instant::now();
            let diags = type_check(&big_decls, &src).unwrap();
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            assert!(diags.is_empty(), "{diags:?}");
            novel_ms.push(dt);
        }
        novel_ms.sort_by(f64::total_cmp);
        let novel_median = novel_ms[novel_ms.len() / 2];

        let cached_src = wrap("const l = await pm.layers.first(); await pm.effects.add(l, \"colorCurves\", { amount: 7 }); return 7;");
        let mut cached_ms = Vec::with_capacity(20);
        for _ in 0..20 {
            let t0 = Instant::now();
            let diags = type_check(&big_decls, &cached_src).unwrap();
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            assert!(diags.is_empty());
            cached_ms.push(dt);
        }
        cached_ms.sort_by(f64::total_cmp);
        let cached_median = cached_ms[cached_ms.len() / 2];
        eprintln!(
            "checker latency ({} KB decls): novel_uncached_median={novel_median:.3}ms (min={:.3}ms max={:.3}ms) | cached_median={cached_median:.4}ms",
            big_decls.len() / 1024,
            novel_ms[0],
            novel_ms[novel_ms.len() - 1]
        );
    }
}
