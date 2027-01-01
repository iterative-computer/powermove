//! Powermove: who wants to know that a pipeline is being made. A driver can take
//! seconds over one, and whoever asked for it waits (POWERMOVE.md).
use std::boxed::Box;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

type Watch = dyn Fn(&str, Option<Duration>) + Send + Sync;
static WATCH: OnceLock<Box<Watch>> = OnceLock::new();

/// Calls `watch` with a pipeline's label when it begins to be made, and again
/// with the time it took, both on the thread that waits for it. One for the
/// process: the first stays. One that is in a cache takes no time, so a notice
/// should wait a moment before it shows.
pub fn watch_pipelines(watch: impl Fn(&str, Option<Duration>) + Send + Sync + 'static) {
    let _ = WATCH.set(Box::new(watch));
}

/// Tells the watch of a pipeline as it is made, or as a thread waits for one
/// that another thread makes.
pub fn watched<T>(label: Option<&str>, make: impl FnOnce() -> T) -> T {
    let Some(watch) = WATCH.get() else { return make() };
    let (label, start) = (label.unwrap_or_default(), Instant::now());
    watch(label, None);
    let made = make();
    watch(label, Some(start.elapsed()));
    made
}
