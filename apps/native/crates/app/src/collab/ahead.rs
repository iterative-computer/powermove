//! What the branches and the history open with, found out in a quiet moment:
//! what each branch has, which the list keeps ([`super::branches`]), and the
//! pictures. It is all there once somebody opens them; it ends as soon as they
//! do, something is changed or the project plays.
use crate::session::Controller;
use gpui::{Context, Task, WeakEntity};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// How long nothing happened before it starts.
const QUIET: Duration = Duration::from_secs(2);
/// How often it looks whether the project plays, once it did.
const LOOKS: Duration = Duration::from_millis(250);
pub struct Ahead {
    /// Ends what is drawn for it.
    pub(super) stop: Arc<AtomicBool>,
    /// When something happened last; `None` once it was quiet since.
    since: Option<Instant>,
    /// There is something left to do.
    on: bool,
    _work: Task<()>,
}
impl Ahead {
    /// It goes on now.
    pub(super) fn is_quiet(&self) -> bool {
        self.on && self.since.is_none()
    }
}
impl Drop for Ahead {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
impl Controller {
    /// Something happened: finds out what is new by it, once nothing more does.
    pub(crate) fn look_ahead(&mut self, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        if super::fake_project::project().is_some() {
            return;
        }
        let looks = self.sync.history.as_ref().is_some_and(|list| list.is_open()) || self.sync.branches.as_ref().is_some_and(|list| list.is_open());
        if looks {
            return;
        }
        if let Some(since) = self.sync.ahead.as_mut().and_then(|ahead| ahead.since.as_mut()) {
            *since = Instant::now();
            return;
        }
        if let Some(list) = &self.sync.branches {
            list.leave_off();
        }
        if let Some(list) = &self.sync.history {
            list.leave_off();
        }
        let work = cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let mut wait = QUIET;
            loop {
                cx.background_executor().timer(wait).await;
                match this.update(cx, |v, cx| v.goes_ahead(cx)) {
                    Ok(Some(next)) => wait = next,
                    _ => return,
                }
            }
        });
        self.sync.ahead = Some(Ahead { stop: Arc::default(), since: Some(Instant::now()), on: true, _work: work });
    }
    /// Starts once it is quiet, and ends once it isn't. When to look again.
    fn goes_ahead(&mut self, cx: &mut Context<Self>) -> Option<Duration> {
        let playing = self.playing();
        let ahead = self.sync.ahead.as_mut()?;
        let Some(since) = ahead.since else {
            // Playing has the machine to itself.
            if ahead.on && playing {
                self.look_ahead(cx);
                return None;
            }
            return ahead.on.then_some(LOOKS);
        };
        let left = if playing { QUIET } else { QUIET.saturating_sub(since.elapsed()) };
        if !left.is_zero() {
            return Some(left);
        }
        ahead.since = None;
        self.list_branches(cx).then_some(LOOKS)
    }
    /// All of it is known by now; which can be brought back is asked.
    pub(super) fn known_ahead(&mut self, cx: &mut Context<Self>) {
        let Some(ahead) = &mut self.sync.ahead else { return };
        ahead.on = false;
        let newest = self.sync.branches.as_ref().map(|list| list.newest()).unwrap_or_default();
        if std::mem::replace(&mut self.sync.drawn, newest.clone()) != newest {
            self.read_removed(cx);
        }
    }
}
