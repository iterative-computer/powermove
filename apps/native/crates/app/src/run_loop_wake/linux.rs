use std::{
    sync::{Condvar, Mutex},
    time::Duration,
};
#[derive(Default)]
pub(crate) struct RunLoopWake {
    ready: Mutex<bool>,
    changed: Condvar,
}
impl RunLoopWake {
    pub(crate) fn for_this_thread() -> anyhow::Result<Self> {
        Ok(Self::default())
    }
    pub(crate) fn wake(&self) {
        *self.ready.lock().unwrap() = true;
        self.changed.notify_one();
    }
    pub(crate) fn wait(&self, limit: Option<Duration>) {
        let ready = self.ready.lock().unwrap();
        let mut ready = match limit {
            Some(t) => {
                self.changed
                    .wait_timeout_while(ready, t, |v| !*v)
                    .unwrap()
                    .0
            }
            None => self.changed.wait_while(ready, |v| !*v).unwrap(),
        };
        *ready = false;
    }
}
