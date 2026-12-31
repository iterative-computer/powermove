//! Recursive inotify watches. The document worker batches bursts before scanning.
use notify::{Config, EventKind, INotifyWatcher, RecursiveMode, Watcher};
use std::path::PathBuf;

pub const MUST_SCAN: u32 = 0x7;
pub const ROOT_CHANGED: u32 = 0x20;
pub type Event = (PathBuf, u32);

pub struct Watch {
    _watcher: INotifyWatcher,
}

impl Watch {
    pub fn new(
        paths: &[PathBuf],
        _latency: f64,
        sink: impl Fn(Vec<Event>) + Send + 'static,
    ) -> Option<Self> {
        if paths.is_empty() {
            return None;
        }
        let roots = paths.to_vec();
        let mut watcher = INotifyWatcher::new(
            move |result: notify::Result<notify::Event>| {
                let event = match result {
                    Ok(e) if !e.need_rescan() && !e.paths.is_empty() => e,
                    _ => return sink(vec![(PathBuf::new(), MUST_SCAN)]),
                };
                if matches!(event.kind, EventKind::Access(_)) {
                    return;
                }
                let flags = if event.paths.iter().any(|p| roots.contains(p)) {
                    ROOT_CHANGED
                } else {
                    0
                };
                sink(event.paths.into_iter().map(|path| (path, flags)).collect());
            },
            Config::default().with_follow_symlinks(false),
        )
        .ok()?;
        for path in paths {
            watcher.watch(path, RecursiveMode::Recursive).ok()?;
        }
        Some(Self { _watcher: watcher })
    }
}
