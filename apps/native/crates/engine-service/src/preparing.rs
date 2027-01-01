//! How long the card's driver has been making the programs 3D is drawn with.
//! Vulkan's drivers take seconds over the first picture of a kind, with the
//! picture waiting for it; the viewer and an export say so. Metal is quick
//! enough: on the Mac nothing ever waits here.
use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// A wait shorter than this is not worth a word.
pub const WORTH_SAYING: Duration = Duration::from_secs(1);
/// Programs made this soon after one another are one wait.
const TOGETHER: Duration = Duration::from_millis(300);

struct Wait {
    making: usize,
    since: Option<Instant>,
    /// When the last one was there.
    made: Option<Instant>,
    /// Woken when one begins: who wants to show it has to look again.
    news: Vec<async_channel::Sender<()>>,
}
static WAIT: Mutex<Wait> = Mutex::new(Wait {
    making: 0,
    since: None,
    made: None,
    news: Vec::new(),
});
fn wait() -> MutexGuard<'static, Wait> {
    WAIT.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Wait {
    fn begins(&mut self, now: Instant) {
        if self.lasts(now).is_none() {
            self.since = Some(now);
        }
        self.making += 1;
    }
    fn ends(&mut self, now: Instant) {
        self.making = self.making.saturating_sub(1);
        self.made = Some(now);
    }
    fn lasts(&self, now: Instant) -> Option<Duration> {
        let until = match self.making {
            0 => self.made.filter(|made| now - *made < TOGETHER)?,
            _ => now,
        };
        Some(until - self.since?)
    }
}

/// How long 3D has waited for its programs, if it does now.
pub fn lasts() -> Option<Duration> {
    wait().lasts(Instant::now())
}
/// Whether that is worth saying ([`WORTH_SAYING`]).
pub fn is_long() -> bool {
    lasts().is_some_and(|lasts| lasts > WORTH_SAYING)
}

/// From now on this process knows; `news` is woken when a wait may begin.
pub(crate) fn watch(news: Option<async_channel::Sender<()>>) {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut wait = wait();
    wait.news.retain(|news| !news.is_closed());
    wait.news.extend(news);
    drop(wait);
    wgpu::watch_pipelines(|label, took| {
        if !of_3d(label) {
            return;
        }
        let mut wait = self::wait();
        match took {
            None => {
                wait.begins(Instant::now());
                for news in &wait.news {
                    let _ = news.try_send(());
                }
            }
            Some(_) => wait.ends(Instant::now()),
        }
    });
}
/// What is made while a 3D picture is drawn, and the tracer in its forms, by
/// their labels, which other threads make too. What is made ahead counts only
/// while a picture waits for it.
fn of_3d(label: &str) -> bool {
    use pm_studio3d_engine::drawing;
    drawing::here()
        || !drawing::ahead()
            && ["trace ", "main", "studio native"]
                .iter()
                .any(|name| label.starts_with(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_made_one_after_another_are_one_wait() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let ms = Duration::from_millis;
        let mut wait = Wait { making: 0, since: None, made: None, news: vec![] };
        assert_eq!(wait.lasts(at(0)), None);
        wait.begins(at(0));
        assert_eq!(wait.lasts(at(700)), Some(ms(700)));
        // Two at a time: it lasts until both are there.
        wait.begins(at(700));
        wait.ends(at(800));
        assert_eq!(wait.lasts(at(900)), Some(ms(900)));
        wait.ends(at(900));
        // Nothing is made: the wait no longer grows, and is soon over.
        assert_eq!(wait.lasts(at(1100)), Some(ms(900)));
        wait.begins(at(1150));
        assert_eq!(wait.lasts(at(1200)), Some(ms(1200)));
        wait.ends(at(1200));
        assert_eq!(wait.lasts(at(1500)), None);
        wait.begins(at(5000));
        assert_eq!(wait.lasts(at(5010)), Some(ms(10)));
    }
}
