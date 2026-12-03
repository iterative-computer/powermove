//! The agent-script type checker: TypeScript 5.9.3's own checker (vendored
//! unmodified in `checker/`) in a V8 isolate on its own thread. A script that
//! does not type-check against its run's `pm` declarations never runs.
//!
//! The isolate stays warm between checks: the es2022 lib and the declarations
//! are parsed once and reused while their text is unchanged, so a check costs
//! a program build over cached files plus checking the one script. It exits
//! after a few idle minutes, returning its memory to the shared V8 account.
use crate::{Admission, runtime::Reservation};
use std::{
    ffi::c_void,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const TYPESCRIPT: &str = include_str!("../checker/typescript-5.9.3.js");
const LIB: &str = include_str!("../checker/lib.es2022.d.ts");
const HOST: &str = include_str!("../checker/host.js");
const MIB: usize = 1024 * 1024;
/// TypeScript's own heap while checking: the lib, the declarations and one
/// script use well under this.
const HEAP: usize = 384 * MIB;
/// Extra headroom reserved up front so the near-heap-limit callback can
/// terminate V8 cleanly without aborting the process.
const GRACE: usize = 16 * MIB;
const IDLE: Duration = Duration::from_secs(300);
/// A check that takes longer than this has gone wrong.
const WAIT: Duration = Duration::from_secs(60);
const WATCH: Duration = Duration::from_millis(5);
const STACK: usize = 16 * MIB;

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

enum Job {
    Check {
        declarations: String,
        source: String,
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
    let deadline = Instant::now() + timeout.min(WAIT);
    let cancelled = Arc::new(AtomicBool::new(false));
    let (reply, answer) = mpsc::channel();
    send(Job::Check {
        declarations: declarations.to_owned(),
        source: source.to_owned(),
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

struct Loaded {
    isolate: v8::OwnedIsolate,
    context: v8::Global<v8::Context>,
    lib_sent: bool,
    guard: Box<Guard>,
}
impl Drop for Loaded {
    fn drop(&mut self) {
        self.isolate.remove_near_heap_limit_callback(near_limit, 0);
    }
}

fn load() -> Result<Loaded, String> {
    crate::vm::initialize();
    let reservation = Admission::cage()
        .reserve(HEAP + GRACE)
        .map_err(|_| "There is no memory free for the type checker right now.".to_owned())?;
    let mut isolate = v8::Isolate::new(v8::CreateParams::default().heap_limits(0, HEAP));
    let guard = Box::new(Guard {
        handle: isolate.thread_safe_handle(),
        exceeded: AtomicBool::new(false),
        _reservation: reservation,
    });
    isolate.add_near_heap_limit_callback(near_limit, &*guard as *const Guard as *mut c_void);
    let context = {
        v8::scope!(let s, &mut isolate);
        let context = v8::Context::new(s, Default::default());
        let cs = &mut v8::ContextScope::new(s, context);
        for (name, code) in [("typescript.js", TYPESCRIPT), ("checker.js", HOST)] {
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
        v8::Global::new(cs, context)
    };
    Ok(Loaded {
        isolate,
        context,
        lib_sent: false,
        guard,
    })
}

/// Calls `globalThis[function](args…)`, all strings, with a watchdog that
/// terminates V8 on `deadline`, `stop`, or `cancelled`.
fn call_bounded(
    loaded: &mut Loaded,
    function: &str,
    args: &[&str],
    deadline: Instant,
    stop: Option<StopCheck>,
    cancelled: Arc<AtomicBool>,
) -> Result<String, String> {
    let timed_out = Arc::new(AtomicBool::new(false));
    let stopped = Arc::new(AtomicBool::new(false));
    let (done, finished) = mpsc::channel::<()>();
    let watchdog = {
        let handle = loaded.isolate.thread_safe_handle();
        let (timed_out, stopped, cancelled) =
            (timed_out.clone(), stopped.clone(), cancelled.clone());
        std::thread::spawn(move || {
            loop {
                let now = Instant::now();
                if cancelled.load(Ordering::Acquire) || stop.as_ref().is_some_and(|s| s()) {
                    stopped.store(true, Ordering::Release);
                    handle.terminate_execution();
                    return;
                }
                if now >= deadline {
                    timed_out.store(true, Ordering::Release);
                    handle.terminate_execution();
                    return;
                }
                let wait = (deadline - now).min(WATCH);
                match finished.recv_timeout(wait) {
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    _ => return,
                }
            }
        })
    };
    let result = {
        v8::scope!(let s, &mut loaded.isolate);
        let context = v8::Local::new(s, &loaded.context);
        let cs = &mut v8::ContextScope::new(s, context);
        let tc = std::pin::pin!(v8::TryCatch::new(cs));
        let s = &mut tc.init();
        let global = context.global(s);
        let key = v8::String::new(s, function).unwrap();
        let callee = global
            .get(s, key.into())
            .and_then(|f| v8::Local::<v8::Function>::try_from(f).ok())
            .ok_or_else(|| "checker missing".to_owned());
        callee.and_then(|callee| {
            let mut values = Vec::with_capacity(args.len());
            for arg in args {
                values.push(v8::String::new(s, arg).ok_or("text too large")?.into());
            }
            let receiver = v8::undefined(s).into();
            match callee.call(s, receiver, &values) {
                Some(value) => Ok(value.to_rust_string_lossy(s)),
                None => Err(s
                    .exception()
                    .map(|e| e.to_rust_string_lossy(s))
                    .unwrap_or_else(|| "The type checker failed.".into())),
            }
        })
    };
    drop(done);
    watchdog.join().ok();
    if loaded.guard.exceeded.load(Ordering::Acquire) {
        return Err("The type checker ran out of memory and was stopped.".to_owned());
    }
    if stopped.load(Ordering::Acquire) {
        return Err("The run stopped during type-checking.".to_owned());
    }
    if timed_out.load(Ordering::Acquire) {
        return Err("The type checker timed out and was stopped.".to_owned());
    }
    result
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
            call_bounded(
                &mut l,
                "__lib",
                &[LIB],
                Instant::now() + WAIT,
                None,
                Arc::new(AtomicBool::new(false)),
            )?;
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
    let ok = match job {
        // One program over the lib so the first real check only checks.
        Job::Warm => call_bounded(
            &mut l,
            "__check",
            &["declare const x: number;", "x;"],
            Instant::now() + WAIT,
            None,
            Arc::new(AtomicBool::new(false)),
        )
        .is_ok(),
        Job::Check {
            declarations,
            source,
            deadline,
            stop,
            cancelled,
            reply,
        } => {
            let checked = call_bounded(
                &mut l,
                "__check",
                &[&declarations, &source],
                deadline,
                stop,
                cancelled,
            )
            .and_then(|text| {
                serde_json::from_str::<Vec<serde_json::Value>>(&text)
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
            });
            let ok = checked.is_ok();
            let _ = reply.send(checked);
            ok
        }
        Job::Declarations {
            declarations,
            deadline,
            cancelled,
            reply,
        } => {
            let checked = call_bounded(
                &mut l,
                "__checkDeclarations",
                &[&declarations],
                deadline,
                None,
                cancelled,
            )
            .and_then(|text| {
                serde_json::from_str::<Vec<String>>(&text).map_err(|e| e.to_string())
            });
            let ok = checked.is_ok();
            let _ = reply.send(checked);
            ok
        }
    };
    if ok && !l.guard.exceeded.load(Ordering::Acquire) {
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
}
