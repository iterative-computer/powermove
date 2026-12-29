//! What a list of branches or versions finds out about its rows: one thing at
//! a time, on another thread, what is looked at first.
use super::sync::Sync;
use crate::{session::Controller, versions::Versions};
use gpui::{Context, Task, WeakEntity};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// What is found out just now, `T`.
pub(super) struct Finds<T> {
    now: Option<(T, Arc<AtomicBool>)>,
    /// Goes on from what the one before read.
    reads: Option<Versions>,
}
impl<T> Default for Finds<T> {
    fn default() -> Self {
        Self { now: None, reads: None }
    }
}
impl<T> Drop for Finds<T> {
    fn drop(&mut self) {
        self.leave_off();
    }
}
impl<T> Finds<T> {
    pub(super) fn now(&self) -> Option<&T> {
        self.now.as_ref().map(|(what, _)| what)
    }
    /// Begins with `what`: by what it is read, and what ends it.
    pub(super) fn begin(&mut self, what: T, versions: &Versions) -> (Versions, Arc<AtomicBool>) {
        let stop = Arc::new(AtomicBool::new(false));
        self.now = Some((what, stop.clone()));
        (self.reads.get_or_insert_with(|| versions.keeping()).clone(), stop)
    }
    /// Ends what goes on: nobody needs it.
    pub(super) fn leave_off(&self) {
        if let Some((_, stop)) = &self.now {
            stop.store(true, Ordering::Relaxed);
        }
    }
    /// There is nothing left to find out.
    pub(super) fn done(&mut self) {
        self.reads = None;
    }
}
impl Controller {
    /// Has `then` go on from what `work` came to: `None` where that was left
    /// off. `of` is what began it, unless another project is open by now.
    pub(super) fn when_found<T: 'static, R: 'static>(
        &mut self,
        (work, stop): (Task<R>, Arc<AtomicBool>),
        of: fn(&mut Sync) -> Option<&mut Finds<T>>,
        then: impl FnOnce(&mut Self, Option<R>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let found = work.await;
            let _ = this.update(cx, |v, cx| {
                let ours = |now: &mut (T, Arc<AtomicBool>)| Arc::ptr_eq(&now.1, &stop);
                if of(&mut v.sync).and_then(|finds| finds.now.take_if(ours)).is_some() {
                    then(v, Some(found).filter(|_| !stop.load(Ordering::Relaxed)), cx);
                }
            });
        })
        .detach();
    }
}
