//! What the branches and the history open with, drawn in a quiet moment: the
//! pictures are there once somebody opens them. It ends as soon as they do.
use super::{branches, history, history_panel};
use crate::session::Controller;
use gpui::{AppContext as _, Context, Task, WeakEntity};
use pm_shell::versions::{room, room_in_glass};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// How long nothing happened before it starts.
const QUIET: Duration = Duration::from_secs(2);
pub struct Ahead {
    stop: Arc<AtomicBool>,
    _work: Task<()>,
}
impl Drop for Ahead {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
impl Controller {
    pub(super) fn draw_ahead(&mut self, cx: &mut Context<Self>) {
        let stop = Arc::new(AtomicBool::new(false));
        let ends = stop.clone();
        let work = cx.spawn(async move |this: WeakEntity<Self>, cx| {
            loop {
                cx.background_executor().timer(QUIET).await;
                // Playing has the machine to itself.
                match this.update(cx, |v, _| v.playing()) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(_) => return,
                }
            }
            let Ok(Some(work)) = this.update(cx, |v, cx| {
                let history = v.published.as_ref().and_then(|published| history::of(&v.profile, published))?;
                let versions = v.versions()?;
                let (ratio, times, seen, t) = (v.frame_ratio(), [v.time(), v.stands()], v.sync.drawn.clone(), v.host.borrow().tokens.clone());
                let beside = [false, true].map(|two| room(&t, ratio, two, true));
                let glass = [room_in_glass(ratio); 2];
                Some(cx.background_spawn(async move {
                    let newest: Vec<_> = history.branches().ok()?.into_iter().map(|branch| branch.newest.id).collect();
                    let stop = || ends.load(Ordering::Relaxed);
                    if newest != seen {
                        // What can't be read now is said when it is opened.
                        let _ = branches::draw_first(&history, &versions, ratio, times, glass, &stop);
                        let _ = history_panel::draw_first(&history, &versions, ratio, times, beside, &stop);
                    }
                    (!stop()).then_some(newest)
                }))
            }) else {
                return;
            };
            let Some(newest) = work.await else { return };
            let _ = this.update(cx, |v, cx| {
                if std::mem::replace(&mut v.sync.drawn, newest.clone()) != newest {
                    v.read_removed(cx);
                }
            });
        });
        self.sync.ahead = Some(Ahead { stop, _work: work });
    }
}
