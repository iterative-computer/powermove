//! The GitHub-star notice. Like an App Store review prompt: after the
//! person's third successful export a quiet toast in the window's corner asks
//! for a star; let go or declined, it asks once more ten exports later, then
//! never. Never in the launch that ran onboarding, never while playback,
//! another export or an agent run is going (that export is skipped; a later
//! one may ask), and never after a star, here or in onboarding
//! (`communityStarred`, which earlier versions of onboarding could set).
use crate::session::Controller;
use gpui::*;
use pm_kernel::KernelHandle;
use pm_model::Value;
use pm_telemetry::StarAction;
use std::time::Duration;

/// The person starred Powermove on GitHub (here or in onboarding).
pub(crate) const STARRED: &str = "communityStarred";
/// The notice's own count: `{"exports", "asks", "askedAt"}`.
const STATE: &str = "starNudge";
pub(crate) const URL: &str = "https://github.com/iterative-computer/powermove";
pub(crate) const MESSAGE: &str = "Enjoying Powermove? A star on GitHub helps a lot.";
const FIRST_AT: u64 = 3;
const AGAIN_AFTER: u64 = 10;
const ASKS: u64 = 2;
const LIFE: Duration = Duration::from_secs(8);
/// A queued export starts within this, so "another export" is known.
const SETTLE: Duration = Duration::from_secs(1);

/// Successful exports across sessions, and the asks made so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Count {
    pub exports: u64,
    pub asks: u64,
    /// The export count when the last ask was shown.
    pub asked_at: u64,
}

impl Count {
    pub(crate) fn read(value: Option<&Value>) -> Self {
        let n = |key| {
            value
                .and_then(|v| v.get(key))
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite() && *n >= 0.)
                .map_or(0, |n| n as u64)
        };
        Self {
            exports: n("exports"),
            asks: n("asks"),
            asked_at: n("askedAt"),
        }
    }
    pub(crate) fn value(self) -> Value {
        let mut map = std::collections::BTreeMap::new();
        map.insert("exports".into(), Value::from(self.exports as f64));
        map.insert("asks".into(), Value::from(self.asks as f64));
        map.insert("askedAt".into(), Value::from(self.asked_at as f64));
        Value::Object(map.into())
    }
    /// One more export finished successfully.
    pub(crate) fn exported(self) -> Self {
        Self {
            exports: self.exports + 1,
            ..self
        }
    }
    /// The ask (1 or 2) this moment earns, if any.
    pub(crate) fn due(self, starred: bool, first_session: bool, busy: bool) -> Option<u8> {
        if starred || first_session || busy || self.asks >= ASKS {
            return None;
        }
        let at = if self.asks == 0 {
            FIRST_AT
        } else {
            self.asked_at + AGAIN_AFTER
        };
        (self.exports >= at).then_some(self.asks as u8 + 1)
    }
    /// The ask was shown.
    pub(crate) fn asked(self) -> Self {
        Self {
            asks: self.asks + 1,
            asked_at: self.exports,
            ..self
        }
    }
}

fn starred(kernel: &KernelHandle) -> bool {
    kernel.state().settings.get(STARRED) == Some(&Value::Bool(true))
}

fn write(kernel: &KernelHandle, key: &str, value: Value) {
    drop(
        kernel.state_transaction(pm_kernel::state::StateTransaction {
            expected_revision: None,
            ops: vec![pm_kernel::state::StateOp::Setting {
                key: key.into(),
                value: Some(value),
            }],
        }),
    );
}

fn report(action: StarAction, ask: u8) {
    pm_telemetry::capture(pm_telemetry::Event::StarAsk(pm_telemetry::StarAsk {
        action,
        ask,
    }));
}

/// One more successful export, counted in the profile; whether an ask may
/// be due once the window settles.
pub(crate) fn count_export(kernel: &KernelHandle, first_session: bool) -> bool {
    let count = Count::read(kernel.state().settings.get(STATE)).exported();
    write(kernel, STATE, count.value());
    count.due(starred(kernel), first_session, false).is_some()
}

/// The ask (1 or 2) this moment earns, recorded as made.
pub(crate) fn take_ask(kernel: &KernelHandle, first_session: bool, busy: bool) -> Option<u8> {
    let count = Count::read(kernel.state().settings.get(STATE));
    let ask = count.due(starred(kernel), first_session, busy)?;
    write(kernel, STATE, count.asked().value());
    Some(ask)
}

/// Starred, here or in onboarding: never asked again.
pub(crate) fn mark_starred(kernel: &KernelHandle) {
    write(kernel, STARRED, Value::Bool(true));
}

/// An export this window started finished successfully: count it, and once
/// the window has settled, ask if this is the moment.
pub(crate) fn exported(c: &mut Controller, cx: &mut Context<Controller>) {
    if !count_export(&c.kernel, crate::first_run::onboarded_this_launch()) {
        return;
    }
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(SETTLE).await;
        let _ = this.update(cx, consider);
    })
    .detach();
}

/// Playback, an export or an agent run in any editor window.
fn busy(c: &Controller, me: EntityId, cx: &App) -> bool {
    let here = c.builtins.export_job.is_some() || c.builtins.agent_working || c.running();
    here || crate::entry::editors(cx)
        .into_iter()
        .filter(|e| e.entity_id() != me)
        .any(|e| {
            let e = e.read(cx);
            e.builtins.export_job.is_some() || e.builtins.agent_working || e.running()
        })
}

fn consider(c: &mut Controller, cx: &mut Context<Controller>) {
    let busy = busy(c, cx.entity_id(), cx);
    let Some(ask) = take_ask(&c.kernel, crate::first_run::onboarded_this_launch(), busy) else {
        return;
    };
    report(StarAction::Shown, ask);
    let kernel = c.kernel.clone();
    c.action_toast = Some(cx.new(|cx| {
        crate::action_toast::ToastView::ask(
            MESSAGE.into(),
            ("Star on GitHub", move |_: &mut App| {
                crate::platform::open_url(URL);
                mark_starred(&kernel);
                report(StarAction::Starred, ask);
            }),
            ("Not now", move |_: &mut App| {
                report(StarAction::Dismissed, ask)
            }),
            LIFE,
            cx,
        )
    }));
    cx.notify();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(exports: u64, from: Count) -> Count {
        (0..exports).fold(from, |c, _| c.exported())
    }

    #[::core::prelude::v1::test]
    fn the_third_export_asks_first() {
        let two = after(2, Count::default());
        assert_eq!(two.due(false, false, false), None);
        let three = two.exported();
        assert_eq!(three.due(false, false, false), Some(1));
    }

    #[::core::prelude::v1::test]
    fn a_skipped_moment_waits_for_the_next_export() {
        let three = after(3, Count::default());
        assert_eq!(three.due(false, false, true), None, "busy: skipped");
        assert_eq!(three.exported().due(false, false, false), Some(1));
    }

    #[::core::prelude::v1::test]
    fn never_in_the_launch_that_ran_onboarding() {
        let five = after(5, Count::default());
        assert_eq!(five.due(false, true, false), None);
        // The next launch's next export asks.
        assert_eq!(five.exported().due(false, false, false), Some(1));
    }

    #[::core::prelude::v1::test]
    fn a_star_anywhere_ends_it() {
        assert_eq!(after(3, Count::default()).due(true, false, false), None);
        let asked = after(3, Count::default()).asked();
        assert_eq!(after(10, asked).due(true, false, false), None);
    }

    #[::core::prelude::v1::test]
    fn asks_again_ten_exports_later_then_never() {
        let first = after(3, Count::default());
        assert_eq!(first.due(false, false, false), Some(1));
        let asked = first.asked();
        assert_eq!(asked.due(false, false, false), None);
        assert_eq!(after(9, asked).due(false, false, false), None);
        let second = after(10, asked);
        assert_eq!(second.due(false, false, false), Some(2));
        let done = second.asked();
        assert_eq!(after(100, done).due(false, false, false), None);
        assert_eq!(done.asks, 2);
    }

    #[::core::prelude::v1::test]
    fn the_count_round_trips_through_its_setting() {
        let count = Count {
            exports: 14,
            asks: 1,
            asked_at: 4,
        };
        assert_eq!(Count::read(Some(&count.value())), count);
        assert_eq!(Count::read(None), Count::default());
        assert_eq!(Count::read(Some(&Value::from("junk"))), Count::default());
    }

    /// A real kernel over a real library: the counts and asks persist in the
    /// profile's settings, and a star from onboarding (the same setting)
    /// ends the asks.
    #[::core::prelude::v1::test]
    fn the_profile_keeps_the_count_and_a_star_from_onboarding_ends_it() {
        use pm_kernel::{KernelActor, KernelConfig, persistence::DiskFormat, session::ShellCall};
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path().canonicalize().unwrap();
        drop(
            pm_kernel::persistence::LibraryWriter::open(&profile, DiskFormat::V1_2, None).unwrap(),
        );
        let actor = KernelActor::spawn(KernelConfig::default());
        actor
            .handle()
            .shell(ShellCall::AttachLibrary {
                profile: profile.clone(),
                format: DiskFormat::V1_2,
                electron_profile: None,
            })
            .wait()
            .unwrap()
            .unwrap();
        let kernel = actor.handle();
        let settle = |what: &dyn Fn(&KernelHandle) -> bool| {
            let start = std::time::Instant::now();
            while !what(&kernel) {
                assert!(start.elapsed() < Duration::from_secs(10), "never stored");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let exports = |n: u64| {
            move |k: &KernelHandle| Count::read(k.state().settings.get(STATE)).exports == n
        };
        let export = |n: u64, first: bool| {
            let near = count_export(&kernel, first);
            settle(&exports(n));
            near
        };
        assert!(!export(1, false));
        assert!(!export(2, false));
        // The third, in the launch that ran onboarding: counted, not asked.
        assert!(!export(3, true));
        assert_eq!(take_ask(&kernel, true, false), None);
        // The next launch's next export, while playback runs: skipped.
        assert!(export(4, false));
        assert_eq!(take_ask(&kernel, false, true), None);
        assert!(export(5, false));
        assert_eq!(take_ask(&kernel, false, false), Some(1));
        settle(&|k| Count::read(k.state().settings.get(STATE)).asks == 1);
        assert_eq!(take_ask(&kernel, false, false), None);
        // Onboarding's Star writes the same setting: no second ask, ever.
        mark_starred(&kernel);
        settle(&|k| starred(k));
        for n in 6..=30 {
            assert!(!export(n, false));
        }
        assert_eq!(take_ask(&kernel, false, false), None);
    }

    #[::core::prelude::v1::test]
    fn the_setting_keys_are_profile_settings() {
        assert!(pm_kernel::state::is_setting(STARRED));
        assert!(pm_kernel::state::is_setting(STATE));
    }
}
