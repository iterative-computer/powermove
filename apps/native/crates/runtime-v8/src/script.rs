//! Agent scripts (Settings › Experimental): one TypeScript script calls many
//! host tools, computes over their results and returns a summary. It runs in
//! its own isolate on the calling thread with no network, files or processes:
//! its only way out is `call`, which the host answers synchronously. The heap,
//! wall time, tool calls and output are capped; a watchdog thread stops a
//! script that runs past its time or its run.
use crate::{Admission, runtime::Reservation};
use serde_json::Value;
use std::{
    ffi::c_void,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const MIB: usize = 1024 * 1024;
/// What a terminating isolate may still allocate while it unwinds.
const GRACE: usize = 8 * MIB;

#[derive(Debug, Clone)]
pub struct ScriptLimits {
    pub wall: Duration,
    pub heap_bytes: usize,
    /// Logged lines and the returned value together.
    pub output_bytes: usize,
    pub max_calls: usize,
    pub max_source_bytes: usize,
}
impl Default for ScriptLimits {
    fn default() -> Self {
        Self {
            wall: Duration::from_secs(120),
            heap_bytes: 128 * MIB,
            output_bytes: 16 * 1024,
            max_calls: 2000,
            max_source_bytes: 256 * 1024,
        }
    }
}

/// Why a script ended before returning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptFailure {
    /// It did not compile: the message names `script.ts:line:column`.
    Compile(String),
    /// It threw; `line` is the author's line when known.
    Threw {
        message: String,
        line: Option<u32>,
    },
    Timeout,
    Memory,
    /// Its run stopped (the person pressed Stop, or the run ended).
    Stopped,
    /// The shared V8 memory account had no room for another isolate.
    Busy,
}
impl std::fmt::Display for ScriptFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Compile(message) => write!(f, "The script did not compile: {message}"),
            Self::Threw {
                message,
                line: Some(line),
            } => write!(f, "Line {line}: {message}"),
            Self::Threw {
                message,
                line: None,
            } => f.write_str(message),
            Self::Timeout => f.write_str("The script ran past its time limit and was stopped."),
            Self::Memory => f.write_str("The script ran out of memory and was stopped."),
            Self::Stopped => f.write_str("The run stopped, so the script was stopped."),
            Self::Busy => f.write_str(
                "There is no memory free for a script right now. Try again in a moment.",
            ),
        }
    }
}

#[derive(Debug, Default)]
pub struct ScriptRun {
    /// The returned value as JSON text (cut to the output limit when
    /// `truncated`); none when the script returned nothing or failed.
    pub value: Option<String>,
    /// `text(...)`/`console.log(...)` lines, within the output limit.
    pub logs: Vec<String>,
    /// Output past the limit was dropped.
    pub truncated: bool,
    /// Every tool call the script made, in order, and whether it succeeded.
    pub calls: Vec<(String, bool)>,
    pub failure: Option<ScriptFailure>,
}

/// A tool call from the script: the tool's name and arguments, answered with
/// its result or an error message the script sees as a thrown `Error`.
pub type Call<'a> = dyn FnMut(&str, Value) -> std::result::Result<Value, String> + 'a;

struct State {
    call: *mut Call<'static>,
    tools: Vec<String>,
    deadline: Instant,
    limits: ScriptLimits,
    used_output: usize,
    run: ScriptRun,
    timed_out: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
}
struct Guard {
    handle: v8::IsolateHandle,
    exceeded: AtomicBool,
    reservation: Reservation,
}

/// Runs `source` (TypeScript; top-level `await` and `return` allowed) with
/// `pm.<tool>(args)` for each of `tools`, answered by `call`. `stop` is polled
/// by the watchdog: true ends the script.
pub fn run_script(
    source: &str,
    tools: &[String],
    limits: &ScriptLimits,
    call: &mut Call<'_>,
    stop: Option<Box<dyn Fn() -> bool + Send>>,
) -> ScriptRun {
    let mut run = ScriptRun::default();
    if source.len() > limits.max_source_bytes {
        run.failure = Some(ScriptFailure::Compile(format!(
            "the script is longer than {} KB",
            limits.max_source_bytes / 1024
        )));
        return run;
    }
    // The body on the wrapper's first line keeps the author's line numbers.
    let wrapped = format!("async function __main() {{{source}\n}}");
    let (code, map) = match crate::strip_typescript_mapped(&wrapped, "script.ts") {
        Ok(compiled) => compiled,
        Err(crate::Error::JavaScript(message)) => {
            run.failure = Some(ScriptFailure::Compile(short(&message, 600)));
            return run;
        }
        Err(error) => {
            run.failure = Some(ScriptFailure::Compile(error.to_string()));
            return run;
        }
    };
    crate::vm::initialize();
    let Ok(reservation) = Admission::cage().reserve(limits.heap_bytes + GRACE) else {
        run.failure = Some(ScriptFailure::Busy);
        return run;
    };
    let mut isolate =
        v8::Isolate::new(v8::CreateParams::default().heap_limits(0, limits.heap_bytes));
    isolate.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);
    let guard = Box::new(Guard {
        handle: isolate.thread_safe_handle(),
        exceeded: AtomicBool::new(false),
        reservation,
    });
    isolate.add_near_heap_limit_callback(near_limit, &*guard as *const Guard as *mut c_void);
    let timed_out = Arc::new(AtomicBool::new(false));
    let stopped = Arc::new(AtomicBool::new(false));
    let deadline = Instant::now() + limits.wall;
    // SAFETY: the pointer is used only by `host_call` while this function's
    // isolate runs, and the isolate is disposed before `call` goes out of scope.
    let call: *mut Call<'static> = unsafe { std::mem::transmute(call as *mut Call<'_>) };
    isolate.set_slot(Mutex::new(State {
        call,
        tools: tools.to_vec(),
        deadline,
        limits: limits.clone(),
        used_output: 0,
        run: ScriptRun::default(),
        timed_out: timed_out.clone(),
        stopped: stopped.clone(),
    }));
    let (done, finished) = mpsc::channel::<()>();
    let watchdog = {
        let handle = isolate.thread_safe_handle();
        let (timed_out, stopped) = (timed_out.clone(), stopped.clone());
        std::thread::spawn(move || {
            loop {
                let now = Instant::now();
                if now >= deadline {
                    timed_out.store(true, Ordering::Release);
                    handle.terminate_execution();
                    return;
                }
                let wait = (deadline - now).min(Duration::from_millis(100));
                match finished.recv_timeout(wait) {
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    _ => return,
                }
                if stop.as_ref().is_some_and(|stop| stop()) {
                    stopped.store(true, Ordering::Release);
                    handle.terminate_execution();
                    return;
                }
            }
        })
    };
    let outcome = evaluate(&mut isolate, &code, limits.output_bytes);
    drop(done);
    watchdog.join().ok();
    let state = isolate.remove_slot::<Mutex<State>>().unwrap();
    run = state.into_inner().unwrap().run;
    let exceeded = guard.exceeded.load(Ordering::Acquire);
    isolate.remove_near_heap_limit_callback(near_limit, 0);
    drop(isolate);
    drop(guard);
    match outcome {
        Ok(value) => run.value = value,
        Err(failure) => {
            run.failure = Some(if exceeded {
                ScriptFailure::Memory
            } else if timed_out.load(Ordering::Acquire) {
                ScriptFailure::Timeout
            } else if stopped.load(Ordering::Acquire) {
                ScriptFailure::Stopped
            } else {
                match failure {
                    Thrown::Error(message, line) => ScriptFailure::Threw {
                        message: short(&message, 600),
                        line: line.map(|l| source_line(&map, l)),
                    },
                    Thrown::Terminated => ScriptFailure::Stopped,
                }
            })
        }
    }
    if run.truncated {
        run.logs.push("[output truncated]".into());
    }
    run
}

enum Thrown {
    /// The message and the output line (1-based) it came from.
    Error(String, Option<(u32, u32)>),
    Terminated,
}

const PRELUDE: &str = r#"
"use strict";
delete globalThis.SharedArrayBuffer;
delete globalThis.Atomics;
const __show = (v) => typeof v === "string" ? v : (() => { try { return JSON.stringify(v); } catch { return String(v); } })();
const __out = (...a) => __text(a.map(__show).join(" "));
globalThis.text = __out;
globalThis.console = Object.freeze({ log: __out, info: __out, warn: __out, error: __out });
globalThis.pm = Object.freeze(Object.fromEntries(JSON.parse(__tools).map(
  (n) => [n, (args) => JSON.parse(__call(n, JSON.stringify(args ?? {})))])));
delete globalThis.__tools;
"#;

fn evaluate(
    isolate: &mut v8::OwnedIsolate,
    code: &str,
    output_bytes: usize,
) -> std::result::Result<Option<String>, Thrown> {
    v8::scope!(let hs, isolate);
    let context = v8::Context::new(hs, Default::default());
    let cs = &mut v8::ContextScope::new(hs, context);
    let tc = std::pin::pin!(v8::TryCatch::new(cs));
    let s = &mut tc.init();
    let global = context.global(s);
    for (name, function) in [
        ("__call", v8::Function::new(s, host_call).unwrap()),
        ("__text", v8::Function::new(s, host_text).unwrap()),
    ] {
        let key = v8::String::new(s, name).unwrap();
        global.set(s, key.into(), function.into());
    }
    let tools = {
        let state = s.get_slot::<Mutex<State>>().unwrap();
        serde_json::to_string(&state.lock().unwrap().tools).unwrap()
    };
    let key = v8::String::new(s, "__tools").unwrap();
    let value = v8::String::new(s, &tools).unwrap();
    global.set(s, key.into(), value.into());
    let program = format!("{PRELUDE}\n{code}\n__main();");
    let prelude_lines = PRELUDE.matches('\n').count() as u32 + 1;
    let source = v8::String::new(s, &program).ok_or(Thrown::Terminated)?;
    let name = v8::String::new(s, "script.ts").unwrap();
    let origin = v8::ScriptOrigin::new(
        s,
        name.into(),
        -(prelude_lines as i32),
        0,
        false,
        0,
        None,
        false,
        false,
        false,
        None,
    );
    let caught = |s: &mut v8::PinnedRef<v8::TryCatch<v8::HandleScope>>| {
        if s.has_terminated() || s.is_execution_terminating() {
            return Thrown::Terminated;
        }
        let message = s
            .exception()
            .map(|e| e.to_rust_string_lossy(s))
            .unwrap_or_else(|| "The script failed.".into());
        let line = s.message().and_then(|m| {
            let line = m.get_line_number(s)? as u32;
            Some((line, m.get_start_column() as u32))
        });
        Thrown::Error(message, line)
    };
    let Some(script) = v8::Script::compile(s, source, Some(&origin)) else {
        return Err(caught(s));
    };
    let Some(promise) = script.run(s) else {
        return Err(caught(s));
    };
    s.perform_microtask_checkpoint();
    if s.has_terminated() || s.is_execution_terminating() {
        return Err(Thrown::Terminated);
    }
    let promise = v8::Local::<v8::Promise>::try_from(promise).map_err(|_| Thrown::Terminated)?;
    match promise.state() {
        v8::PromiseState::Fulfilled => {}
        v8::PromiseState::Rejected => {
            let reason = promise.result(s);
            let message = reason.to_rust_string_lossy(s);
            let stack = reason.to_object(s).and_then(|object| {
                let key = v8::String::new(s, "stack")?;
                Some(object.get(s, key.into())?.to_rust_string_lossy(s))
            });
            return Err(Thrown::Error(
                message,
                stack.as_deref().and_then(stack_line),
            ));
        }
        // Only host tools are awaited and they answer at once, so a promise
        // still pending waits on something that never comes.
        v8::PromiseState::Pending => {
            return Err(Thrown::Error(
                "The script waited on a promise that never settles (timers and network are not available).".into(),
                None,
            ));
        }
    }
    let value = promise.result(s);
    if value.is_undefined() {
        return Ok(None);
    }
    let Some(json) = v8::json::stringify(s, value) else {
        return Err(caught(s));
    };
    let json = json.to_rust_string_lossy(s);
    let state = s.get_slot::<Mutex<State>>().unwrap();
    let mut state = state.lock().unwrap();
    let room = output_bytes.saturating_sub(state.used_output);
    if json.len() > room {
        state.run.truncated = true;
        return Ok(Some(cut(&json, room).to_owned()));
    }
    Ok(Some(json))
}

/// `script.ts:LINE:COL` in an error's stack: the first frame in the author's
/// code (the prelude's frames sit at lines below 1).
fn stack_line(stack: &str) -> Option<(u32, u32)> {
    stack.match_indices("script.ts:").find_map(|(at, tag)| {
        let mut parts = stack[at + tag.len()..].split(|c: char| !c.is_ascii_digit());
        let line: u32 = parts.next()?.parse().ok()?;
        let column = parts.next()?.parse().ok()?;
        (line >= 1).then_some((line, column))
    })
}
/// The author's 1-based line for a 1-based output line and column.
fn source_line(map: &[(u32, u32, u32)], (line, column): (u32, u32)) -> u32 {
    let (line, column) = (line.saturating_sub(1), column.saturating_sub(1));
    let at = map.partition_point(|&(l, c, _)| (l, c) <= (line, column));
    map[..at]
        .last()
        .or(map.get(at))
        .map_or(line + 1, |&(_, _, src)| src + 1)
}
fn cut(text: &str, bytes: usize) -> &str {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
fn short(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        text.to_owned()
    } else {
        format!("{}…", cut(text, bytes))
    }
}

fn throw(s: &mut v8::PinScope, message: &str) {
    let message = v8::String::new(s, message).unwrap();
    let error = v8::Exception::error(s, message);
    s.throw_exception(error);
}
fn host_text(s: &mut v8::PinScope, a: v8::FunctionCallbackArguments, _: v8::ReturnValue) {
    let line = a.get(0).to_rust_string_lossy(s);
    let state = s.get_slot::<Mutex<State>>().unwrap();
    let mut state = state.lock().unwrap();
    let room = state.limits.output_bytes.saturating_sub(state.used_output);
    if state.run.truncated {
        return;
    }
    if line.len() + 1 > room {
        state.run.truncated = true;
        let kept = cut(&line, room).to_owned();
        state.used_output = state.limits.output_bytes;
        if !kept.is_empty() {
            state.run.logs.push(kept);
        }
        return;
    }
    state.used_output += line.len() + 1;
    state.run.logs.push(line);
}
fn host_call(s: &mut v8::PinScope, a: v8::FunctionCallbackArguments, mut rv: v8::ReturnValue) {
    let name = a.get(0).to_rust_string_lossy(s);
    let args = a.get(1).to_rust_string_lossy(s);
    let call = {
        let state = s.get_slot::<Mutex<State>>().unwrap();
        let state = state.lock().unwrap();
        if state.stopped.load(Ordering::Acquire) || state.timed_out.load(Ordering::Acquire) {
            drop(state);
            s.terminate_execution();
            return;
        }
        if Instant::now() >= state.deadline {
            state.timed_out.store(true, Ordering::Release);
            drop(state);
            s.terminate_execution();
            return;
        }
        if !state.tools.contains(&name) {
            drop(state);
            throw(s, &format!("pm.{name} is not available in scripts."));
            return;
        }
        if state.run.calls.len() >= state.limits.max_calls {
            let max = state.limits.max_calls;
            drop(state);
            throw(s, &format!("A script makes at most {max} tool calls."));
            return;
        }
        state.call
    };
    let args = match serde_json::from_str(&args) {
        Ok(args) => args,
        Err(_) => {
            throw(s, "Tool arguments must be JSON.");
            return;
        }
    };
    // SAFETY: see `run_script`; no other borrow of the closure is live, since
    // V8 calls back into this function only from the script's own thread.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        (*call)(&name, args)
    }));
    let state = s.get_slot::<Mutex<State>>().unwrap();
    let mut state = state.lock().unwrap();
    let result = match result {
        Ok(result) => result,
        Err(_) => Err("The tool failed unexpectedly.".into()),
    };
    state.run.calls.push((name.clone(), result.is_ok()));
    let past = Instant::now() >= state.deadline;
    if past {
        state.timed_out.store(true, Ordering::Release);
    }
    drop(state);
    if past {
        s.terminate_execution();
        return;
    }
    match result {
        Ok(value) => match v8::String::new(s, &value.to_string()) {
            Some(text) => rv.set(text.into()),
            None => throw(
                s,
                &format!("pm.{name} returned more than a script can hold."),
            ),
        },
        Err(message) => throw(s, &format!("pm.{name}: {message}")),
    }
}

unsafe extern "C" fn near_limit(data: *mut c_void, current: usize, _initial: usize) -> usize {
    // SAFETY: the guard outlives the callback, which is removed before it drops.
    let guard = unsafe { &*(data as *const Guard) };
    guard.exceeded.store(true, Ordering::Release);
    guard.handle.terminate_execution();
    // The grace was reserved up front, with the heap.
    let _ = &guard.reservation;
    current + GRACE
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn go(source: &str, limits: &ScriptLimits) -> (ScriptRun, Vec<String>) {
        let mut seen = vec![];
        let tools = vec!["echo".to_owned(), "fail".to_owned()];
        let mut call = |name: &str, args: Value| {
            seen.push(name.to_owned());
            match name {
                "echo" => Ok(json!({"got": args})),
                _ => Err("refused".to_owned()),
            }
        };
        let run = run_script(source, &tools, limits, &mut call, None);
        (run, seen)
    }

    #[test]
    fn a_script_calls_tools_computes_and_returns_a_summary() {
        let (run, seen) = go(
            "const xs: number[] = [];\nfor (let i = 0; i < 3; i++) xs.push((await pm.echo({i})).got.i);\ntext('sum', xs.reduce((a, b) => a + b, 0));\nreturn {count: xs.length};",
            &ScriptLimits::default(),
        );
        assert_eq!(run.failure, None);
        assert_eq!(seen, ["echo", "echo", "echo"]);
        assert_eq!(run.logs, ["sum 3"]);
        assert_eq!(run.value.as_deref(), Some(r#"{"count":3}"#));
    }

    #[test]
    fn a_throw_keeps_what_completed_and_names_the_authors_line() {
        let (run, _) = go(
            "type T = { a: number };\nconst t: T = { a: 1 };\nawait pm.echo(t);\ntext('before');\nawait pm.fail({});\ntext('after');",
            &ScriptLimits::default(),
        );
        assert_eq!(
            run.calls,
            [("echo".to_owned(), true), ("fail".to_owned(), false)]
        );
        assert_eq!(run.logs, ["before"]);
        match run.failure {
            Some(ScriptFailure::Threw { message, line }) => {
                assert!(message.contains("pm.fail: refused"), "{message}");
                assert_eq!(line, Some(5));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn compile_errors_are_short_and_located() {
        let (run, seen) = go("const x = ;\n", &ScriptLimits::default());
        assert!(seen.is_empty());
        match run.failure {
            Some(ScriptFailure::Compile(message)) => {
                assert!(message.contains("script.ts:1:"), "{message}");
                assert!(message.len() < 700);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_watchdog_stops_a_runaway_script_at_its_time_limit() {
        let limits = ScriptLimits {
            wall: Duration::from_millis(300),
            ..Default::default()
        };
        let started = Instant::now();
        let (run, _) = go("text('looping'); while (true) {}", &limits);
        assert_eq!(run.failure, Some(ScriptFailure::Timeout));
        assert_eq!(run.logs, ["looping"]);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_stopped_run_stops_its_script() {
        let mut call = |_: &str, _: Value| Ok(json!(null));
        let started = Instant::now();
        let run = run_script(
            "while (true) {}",
            &[],
            &ScriptLimits::default(),
            &mut call,
            Some(Box::new(move || {
                started.elapsed() > Duration::from_millis(200)
            })),
        );
        assert_eq!(run.failure, Some(ScriptFailure::Stopped));
    }

    #[test]
    fn memory_past_the_heap_limit_stops_the_script_not_the_process() {
        let limits = ScriptLimits {
            heap_bytes: 32 * MIB,
            ..Default::default()
        };
        let (run, _) = go(
            "const keep = []; while (true) keep.push(new Array(1e5).fill(1.5));",
            &limits,
        );
        assert_eq!(run.failure, Some(ScriptFailure::Memory));
        // The next script runs normally.
        let (run, _) = go("return 1", &ScriptLimits::default());
        assert_eq!(run.value.as_deref(), Some("1"));
    }

    #[test]
    fn output_past_the_limit_is_cut_with_a_note() {
        let limits = ScriptLimits {
            output_bytes: 100,
            ..Default::default()
        };
        let (run, _) = go(
            "for (let i = 0; i < 100; i++) text('line ' + i); return 'x'.repeat(500);",
            &limits,
        );
        assert!(run.truncated);
        assert_eq!(
            run.logs.last().map(String::as_str),
            Some("[output truncated]")
        );
        let logged: usize = run.logs.iter().map(|l| l.len() + 1).sum::<usize>();
        assert!(logged < 100 + 30, "{logged}");
        assert!(run.value.unwrap().len() <= 100);
    }

    #[test]
    fn tool_calls_are_capped_and_unknown_tools_refused() {
        let limits = ScriptLimits {
            max_calls: 2,
            ..Default::default()
        };
        let (run, seen) = go(
            "await pm.echo({}); await pm.echo({}); await pm.echo({});",
            &limits,
        );
        assert_eq!(seen.len(), 2);
        assert!(
            matches!(run.failure, Some(ScriptFailure::Threw { ref message, .. }) if message.contains("at most 2"))
        );
        let (run, _) = go("return typeof pm.secret", &ScriptLimits::default());
        assert_eq!(run.value.as_deref(), Some(r#""undefined""#));
    }

    #[test]
    fn scripts_reach_nothing_but_their_tools() {
        let (run, _) = go(
            "return [typeof fetch, typeof require, typeof process, typeof setTimeout, typeof Atomics, typeof __call === 'function']",
            &ScriptLimits::default(),
        );
        assert_eq!(
            run.value.as_deref(),
            Some(r#"["undefined","undefined","undefined","undefined","undefined",true]"#)
        );
    }
}
