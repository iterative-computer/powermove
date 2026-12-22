//! Cases that run in a real V8 realm: reload, stop, and the v1 extension API.
use pm_runtime_v8::*;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};
#[derive(Default)]
struct Host {
    storage: Mutex<Value>,
    ops: Mutex<Vec<Value>>,
}
impl KernelHooks for Host {
    fn load_storage(&self, _: &str) -> Result<Value> {
        Ok(self.storage.lock().unwrap().clone())
    }
    fn commit_activation(
        &self,
        _: Option<&Generation>,
        _: &Generation,
        ops: &[Value],
        storage: &Value,
    ) -> Result<()> {
        *self.storage.lock().unwrap() = storage.clone();
        self.ops.lock().unwrap().extend_from_slice(ops);
        Ok(())
    }
    fn commit_retained(&self, _: &Generation, ops: &[Value]) -> Result<()> {
        self.ops.lock().unwrap().extend_from_slice(ops);
        Ok(())
    }
    fn revoke_generation(&self, _: &Generation) {}
    fn seal_open_gestures(&self, _: &Generation) {}
}
impl HostProxy for Host {
    fn fetch(
        &self,
        _: &Generation,
        _: FetchRequest,
        _: Cancellation,
    ) -> Result<Box<dyn HostRequest>> {
        Err(Error::Host("No network in synthetic acceptance".into()))
    }
    fn console(&self, _: &Generation, _: &str, _: &str) {}
}
impl WatchdogHooks for Host {
    fn notice(&self, _: &Generation, _: u64) {}
    fn prompt(&self, _: &Generation, _: u64) -> WatchdogDecision {
        WatchdogDecision::Wait
    }
}
fn wait<T>(mut ticket: Ticket<T>) -> Result<T> {
    wait_until(&mut ticket, Instant::now() + Duration::from_secs(10))
        .unwrap_or_else(|| Err(Error::Host("acceptance execution timeout".into())))
}
fn eval(realm: &Realm, source: impl Into<String>) -> Result<Evaluation> {
    wait(realm.eval(source)?)
}
/// Runs `body` in a fresh compat realm, then requires every V8 owner released.
fn in_realm(body: impl FnOnce(&Host, &RuntimePool, &Realm) -> Result<()>) -> Result<()> {
    let host = Arc::new(Host {
        storage: Mutex::new(json!({})),
        ..Default::default()
    });
    let admission = Admission::new(512 * 1024 * 1024);
    let pool = RuntimePool::new(
        "acceptance-synthetic",
        Config {
            limits: Limits::default(),
            watchdog: WatchdogPolicy::default(),
            kernel: host.clone(),
            host: host.clone(),
            watchdog_hooks: host.clone(),
            cache: CodeCache::new(4 * 1024 * 1024),
            engine: None,
            admission: admission.clone(),
        },
    )?;
    let realm = pool.realm(RealmKind::Compat)?;
    body(&host, &pool, &realm)?;
    realm.close();
    drop(realm);
    drop(pool);
    let end = Instant::now() + Duration::from_secs(5);
    while admission.used() != 0 {
        assert!(Instant::now() < end, "V8 owners did not dispose");
        thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}
/// A failed activation leaves the running generation and its storage alone.
pub fn reload() -> crate::Check {
    in_realm(|host, _, realm| {
        let before = eval(
            realm,
            "storage.deep={n:7};hot.data.deep={n:11};globalThis.provider={value:19};runtime.stage({id:'kept'});typeof process+':'+typeof document",
        )?;
        assert_eq!(before.value, "undefined:undefined");
        assert!(wait(realm.reload("storage.deep.n=99;hot.data.deep.n=99;runtime.stage({id:'refused'});throw Error('synthetic activation refusal')")?).is_err());
        let after = eval(
            realm,
            "storage.deep.n+':'+hot.data.deep.n+':'+provider.value",
        )?;
        assert_eq!(after.value, "7:11:19");
        assert_eq!(after.generation, before.generation);
        assert!(
            !host
                .ops
                .lock()
                .unwrap()
                .iter()
                .any(|op| op["id"] == "refused")
        );
        Ok(())
    })
    .map_err(|e| e.to_string())
}
/// Stopping a hung realm leaves other realms running.
pub fn stop() -> crate::Check {
    in_realm(|_, pool, realm| {
        let other = pool.realm(RealmKind::V4Extension("other".into()))?;
        let ticket = realm.eval("while(true){}")?;
        assert_eq!(eval(&other, "6*7")?.value, "42");
        let end = Instant::now() + Duration::from_secs(3);
        while realm.active_execution().is_none() {
            assert!(Instant::now() < end);
            thread::yield_now();
        }
        assert!(realm.stop(ticket.execution));
        assert!(matches!(wait(ticket), Err(Error::Terminated)));
        assert_eq!(eval(&other, "40+2")?.value, "42");
        other.close();
        Ok(())
    })
    .map_err(|e| e.to_string())
}
/// The cases in `compat-probes.ts` and the files it imports.
pub const PROBES: &[&str] = &[
    "commands",
    "keybindings",
    "effects",
    "transitions",
    "layers",
    "themes",
    "menus",
    "status",
    "inspector_sections",
    "services",
    "events",
    "vars",
    "menu_locations",
    "inspector_placements",
    "status_items",
    "live_time_source",
    "typed_commands",
    "work_area_clamp",
    "transaction_label",
    "click_cancels",
    "one_shot_origin",
    "local_gesture",
    "history_gesture",
    "remote_dom",
    "live_services",
    "recorder",
];
/// The compat sources as they are now, bundled once with the probes.
fn bundle() -> &'static str {
    static BUNDLE: OnceLock<String> = OnceLock::new();
    BUNDLE.get_or_init(|| {
        let _process = crate::fixture::processes();
        let built = std::process::Command::new("bun")
            .arg("build")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/src/runtime/compat-probes.ts"
            ))
            .args(["--target=browser", "--format=iife"])
            .output()
            .expect("Bun is required to bundle the compat sources");
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        String::from_utf8(built.stdout).unwrap()
    })
}
pub fn probe(id: &str) -> crate::Check {
    in_realm(|_, _, realm| {
        eval(realm, bundle())?;
        assert_eq!(
            eval(realm, format!("globalThis.__acceptanceResult = null; Promise.resolve(PowermoveAcceptance.run({})).then(v => {{ __acceptanceResult = v }}, e => {{ __acceptanceResult = String(e) }}); true", json!(id)))?.value,
            "true"
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let result = eval(realm, "JSON.stringify(__acceptanceResult)")?.value;
            if result == "true" {
                break;
            }
            if result != "null" || Instant::now() >= deadline {
                return Err(Error::Host(format!("{id}: {result}")));
            }
            thread::sleep(Duration::from_millis(1));
        }
        if id == "remote_dom" {
            let evidence = eval(realm, "JSON.stringify(PowermoveAcceptance.evidence())")?;
            let evidence: Value = serde_json::from_str(&evidence.value)
                .map_err(|e| Error::Host(e.to_string()))?;
            super::portable::admit_remote_evidence(evidence, |event| {
                let reply = eval(
                    realm,
                    format!("JSON.stringify(PowermoveAcceptance.receive({event}))"),
                )
                .map_err(|e| e.to_string())?;
                serde_json::from_str(&reply.value).map_err(|e| e.to_string())
            })
            .map_err(Error::Host)?;
        }
        Ok(())
    })
    .map_err(|e| e.to_string())
}
