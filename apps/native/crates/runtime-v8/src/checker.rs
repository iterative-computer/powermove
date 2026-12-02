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
    sync::{Mutex, OnceLock, mpsc},
    time::Duration,
};

const TYPESCRIPT: &str = include_str!("../checker/typescript-5.9.3.js");
const LIB: &str = include_str!("../checker/lib.es2022.d.ts");
const HOST: &str = include_str!("../checker/host.js");
const MIB: usize = 1024 * 1024;
/// TypeScript's own heap while checking: the lib, the declarations and one
/// script use well under this.
const HEAP: usize = 384 * MIB;
const IDLE: Duration = Duration::from_secs(300);
/// A check that takes longer than this has gone wrong.
const WAIT: Duration = Duration::from_secs(60);
const STACK: usize = 16 * MIB;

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
        reply: mpsc::Sender<Result<Vec<Diagnostic>, String>>,
    },
    Declarations {
        declarations: String,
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
    let (reply, answer) = mpsc::channel();
    send(Job::Check {
        declarations: declarations.to_owned(),
        source: source.to_owned(),
        reply,
    })?;
    answer
        .recv_timeout(WAIT)
        .map_err(|_| "The type checker did not answer.".to_owned())?
}

/// Every error inside `declarations` themselves, with full lib checking.
pub fn check_declarations(declarations: &str) -> Result<Vec<String>, String> {
    let (reply, answer) = mpsc::channel();
    send(Job::Declarations {
        declarations: declarations.to_owned(),
        reply,
    })?;
    answer
        .recv_timeout(WAIT * 2)
        .map_err(|_| "The type checker did not answer.".to_owned())?
}

struct Loaded {
    isolate: v8::OwnedIsolate,
    context: v8::Global<v8::Context>,
    lib_sent: bool,
    _reservation: Reservation,
}

fn load() -> Result<Loaded, String> {
    crate::vm::initialize();
    let reservation = Admission::cage()
        .reserve(HEAP)
        .map_err(|_| "There is no memory free for the type checker right now.".to_owned())?;
    let mut isolate = v8::Isolate::new(v8::CreateParams::default().heap_limits(0, HEAP));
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
        _reservation: reservation,
    })
}

/// Calls `globalThis[function](args…)`, all strings, for a string result.
fn call(loaded: &mut Loaded, function: &str, args: &[&str]) -> Result<String, String> {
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
        .ok_or("checker missing")?;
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
    let prepared = match loaded.take() {
        Some(l) => Ok(l),
        None => load(),
    }
    .and_then(|mut l| {
        if !l.lib_sent {
            call(&mut l, "__lib", &[LIB])?;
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
    // A failure inside TypeScript drops the isolate; the next job loads a
    // fresh one.
    let ok = match job {
        // One program over the lib so the first real check only checks.
        Job::Warm => call(&mut l, "__check", &["declare const x: number;", "x;"]).is_ok(),
        Job::Check {
            declarations,
            source,
            reply,
        } => {
            let checked = call(&mut l, "__check", &[&declarations, &source]).and_then(|text| {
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
            reply,
        } => {
            let checked = call(&mut l, "__checkDeclarations", &[&declarations]).and_then(|text| {
                serde_json::from_str::<Vec<String>>(&text).map_err(|e| e.to_string())
            });
            let ok = checked.is_ok();
            let _ = reply.send(checked);
            ok
        }
    };
    if ok {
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
}
