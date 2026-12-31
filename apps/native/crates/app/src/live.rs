//! What others do shows here at once: the cloud says on one line that
//! something changed ([`Line`]), and what looks for that by itself looks. What
//! is said in a burst is one look. The line is there while someone is signed
//! in; with the slow look beside it nothing is missed where none can be had.
use async_channel::Receiver;
use gpui::{App, Global, Task};
use pm_compat_runner::live::{Heard, Line, Waits};
use std::{collections::BTreeSet, time::Duration};

/// What comes this soon after the first is looked at with it.
const BURST: Duration = Duration::from_millis(150);
/// From one look to the next.
const REST: Duration = Duration::from_secs(1);
/// Beside the line: where it can't be had, and for what a look left undone.
const ANYWAY: Duration = Duration::from_secs(15 * 60);
/// Nobody touched this Mac for so long: that look waits until they do, and the
/// cloud's database can sleep.
const AWAY: Duration = Duration::from_secs(5 * 60);

struct Live {
    /// Of whom it is, and what looks when it says something.
    line: Option<(String, Line, Task<()>)>,
    up: bool,
}
impl Global for Live {}

pub fn init(cx: &mut App) {
    cx.set_global(Live { line: None, up: false });
    crate::cloud::on_change(cx, |_, cx| follow(cx));
    follow(cx);
    let moved = crate::platform::moved();
    cx.spawn(async move |cx| {
        while let Ok(away) = moved.recv().await {
            cx.update(|cx| {
                let live = cx.global::<Live>();
                let Some((_, line, _)) = &live.line else { return };
                line.moved(away);
                if away && !live.up {
                    look(&[Heard::Open].into(), cx);
                }
            });
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(ANYWAY).await;
            cx.update(|cx| {
                if cx.global::<Live>().line.is_some() && !nobody_here() {
                    look(&[Heard::Open].into(), cx);
                }
            });
        }
    })
    .detach();
}
#[cfg(target_os = "macos")]
fn nobody_here() -> bool {
    use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGEventType};
    let any = CGEventType(u32::MAX); // kCGAnyInputEventType
    CGEventSource::seconds_since_last_event_type(CGEventSourceStateID::CombinedSessionState, any) > AWAY.as_secs_f64()
}
#[cfg(not(target_os = "macos"))]
fn nobody_here() -> bool {
    false
}
/// One line for who is signed in, and none for nobody.
fn follow(cx: &mut App) {
    let who = crate::cloud::account_id(cx);
    let live = cx.global_mut::<Live>();
    if live.line.as_ref().map(|(who, ..)| who) == who.as_ref() {
        return;
    }
    (live.line, live.up) = (None, false);
    let Some(who) = who else { return };
    let (tx, rx) = async_channel::unbounded();
    let heard = move |heard| drop(tx.try_send(heard));
    let Some(line) = crate::cloud::line(Waits::default(), heard, cx) else { return };
    let looks = looks(rx, cx);
    cx.global_mut::<Live>().line = Some((who, line, looks));
}
/// Looks at what is heard, once for all that comes together.
fn looks(rx: Receiver<Heard>, cx: &mut App) -> Task<()> {
    cx.spawn(async move |cx| {
        while let Ok(first) = rx.recv().await {
            cx.background_executor().timer(BURST).await;
            let mut heard = BTreeSet::from([first]);
            while let Ok(next) = rx.try_recv() {
                heard.insert(next);
            }
            cx.update(|cx| {
                cx.global_mut::<Live>().up = !heard.contains(&Heard::Lost) || heard.contains(&Heard::Open);
                look(&heard, cx);
            });
            cx.background_executor().timer(REST).await;
        }
    })
}
fn look(heard: &BTreeSet<Heard>, cx: &mut App) {
    let says = |is: fn(&Heard) -> bool| heard.iter().any(is);
    let all = heard.contains(&Heard::Open);
    let project = says(|one| matches!(one, Heard::Project(_)));
    let workspace = says(|one| matches!(one, Heard::Workspace(_)));
    // Refused where it asks, the person is signed out everywhere.
    let own = says(|one| matches!(one, Heard::You | Heard::SignedOut));
    let editors = crate::entry::editors(cx);
    let mut settings = false;
    for editor in &editors {
        editor.update(cx, |editor, cx| {
            settings |= editor.shows_cloud_page();
            let open = || editor.cloud_link().project.is_some_and(|id| heard.contains(&Heard::Project(id.to_string())));
            if all || project && open() {
                editor.look_again(cx);
            }
        });
    }
    if all || workspace || own || project {
        crate::collab::refresh(cx);
    }
    let reviews: BTreeSet<_> = heard.iter().filter_map(|one| match one {
        Heard::Review(id) => Some(id.clone()),
        _ => None,
    }).collect();
    if settings && (all || workspace || own || !reviews.is_empty()) {
        crate::collab::settings::refresh(cx);
    }
    if all || workspace {
        crate::library_sync::look_again(cx);
    }
    if all {
        crate::review::links::look_at_open(cx);
    }
    if !all && !reviews.is_empty() {
        crate::review::links::heard(&reviews, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use pm_cloud_client::{Cloud, Failed, Moved, Reply, Request, Transport};
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Instant,
    };

    /// Counts how often the account's lists are read.
    struct Asked(Arc<AtomicUsize>);
    impl Transport for Asked {
        fn send(&self, _: Request, _: &mut dyn FnMut(Moved) -> bool) -> Result<Reply, Failed> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(Failed::SignedOut)
        }
    }

    #[test]
    fn a_burst_is_one_look_and_what_comes_meanwhile_the_next() {
        let mut cx = TestAppContext::single();
        let asked = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = async_channel::unbounded();
        let _looks = cx.update(|cx| {
            crate::collab::signed_in_to(Cloud::new(Arc::new(Asked(asked.clone()))), cx);
            cx.set_global(Live { line: None, up: false });
            looks(rx, cx)
        });
        let burst = || {
            for n in 0..50 {
                let heard = [Heard::You, Heard::Workspace(n.to_string()), Heard::Open];
                heard.into_iter().for_each(|one| tx.try_send(one).unwrap());
            }
        };
        let after = |cx: &mut TestAppContext, wait: Duration, looks: usize| {
            cx.executor().advance_clock(wait);
            // The lists are read on a thread of their own.
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(100) || asked.load(Ordering::Relaxed) < looks {
                assert!(start.elapsed() < Duration::from_secs(10), "{looks}");
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(asked.load(Ordering::Relaxed), looks);
        };
        burst();
        after(&mut cx, BURST, 1);
        assert!(cx.update(|cx| cx.global::<Live>().up));
        burst();
        after(&mut cx, REST / 2, 1);
        after(&mut cx, REST / 2 + BURST, 2);
        // Someone's project changed, whatever the windows here show.
        tx.try_send(Heard::Project("one".into())).unwrap();
        after(&mut cx, REST + BURST, 3);
        // In front again with lists that are old, they are read; not at once after.
        cx.update(crate::sharing::look_at_all);
        after(&mut cx, BURST, 3);
        cx.update(|cx| {
            crate::collab::read_long_ago(cx);
            crate::sharing::look_at_all(cx);
        });
        after(&mut cx, BURST, 4);
        // Lost, there is nothing to look at.
        tx.try_send(Heard::Lost).unwrap();
        after(&mut cx, REST + BURST, 4);
        assert!(!cx.update(|cx| cx.global::<Live>().up));
    }
}
