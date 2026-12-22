//! `CASE=mcp_cases cargo test -p pm-acceptance` runs the cases with that in
//! their id; `-- --nocapture` lists each one as it passes.
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

#[test]
fn every_case_passes() {
    if std::env::var_os("PM_RECORD").is_some() {
        pm_acceptance::record().unwrap();
    }
    let only = std::env::var("CASE").unwrap_or_default();
    let mut cases = pm_acceptance::cases();
    cases.retain(|case| case.id.contains(&only));
    assert!(!cases.is_empty(), "no case has {only:?} in its id");
    let (next, failures) = (AtomicUsize::new(0), Mutex::new(vec![]));
    thread::scope(|scope| {
        for _ in 0..thread::available_parallelism().map_or(1, usize::from) {
            scope.spawn(|| {
                while let Some(case) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let result =
                        catch_unwind(AssertUnwindSafe(&case.run)).unwrap_or_else(|panic| {
                            let text = panic.downcast_ref::<String>().map(String::as_str);
                            let text = text.or_else(|| panic.downcast_ref::<&str>().copied());
                            Err(text.unwrap_or("panicked").into())
                        });
                    match result {
                        Ok(()) => println!("ok {}", case.id),
                        Err(error) => failures
                            .lock()
                            .unwrap()
                            .push(format!("{}: {error}", case.id)),
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    assert!(
        failures.is_empty(),
        "{} of {} cases failed:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}
