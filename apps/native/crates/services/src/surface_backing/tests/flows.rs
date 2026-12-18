use super::*;
use crate::surface_backing::{authorization::*, maintenance::*, onboarding::*};
use std::collections::BTreeMap;

fn choice() -> Choice {
    Choice::parse(json!({"workspaceImport":"after-effects","timelineMode":"tracks","agent":{"provider":"chatgpt","model":"model/test"},"future":9})).unwrap()
}
fn welcome() -> Onboarding {
    let mut o = Onboarding::new(true);
    o.welcome();
    // Account, Agent, Your Interface, What You'll Make, How Much You've
    // Edited, Switching From, Mash, Transcription, Workspace.
    for _ in 0..9 {
        o.advance().unwrap();
    }
    o
}
#[test]
fn onboarding_choices_validate_tagged_domains_and_keep_future_keys() {
    assert_eq!(choice().raw["future"], 9);
    assert_eq!(choice().timeline, Timeline::Tracks);
    for v in [
        json!({"workspaceImport":"unknown"}),
        json!({"workspaceImport":null,"timelineMode":4}),
        json!({"workspaceImport":null,"agent":{"provider":"chatgpt","model":"bad model"}}),
    ] {
        assert!(Choice::parse(v).is_err());
    }
}
#[test]
fn onboarding_settle_transitions_completion_and_failure_stays_retryable() {
    let mut o = welcome();
    let r = o.begin(choice()).unwrap();
    assert!(o.replay().is_err());
    assert!(o.settle(&r, Err(failure())).is_err());
    assert_eq!(o.step, Step::Workspace);
    assert!(o.first_run_pending);
    let next = o.begin(choice()).unwrap();
    assert_ne!(next.ticket, r.ticket);
    assert!(
        o.settle(
            &r,
            Ok(Completion {
                warnings: vec![],
                marker_written: true
            })
        )
        .is_err()
    );
    o.settle(
        &next,
        Ok(Completion {
            warnings: vec![],
            marker_written: true,
        }),
    )
    .unwrap();
    assert_eq!(o.step, Step::Complete);
    assert!(!o.first_run_pending);
}
#[test]
fn onboarding_back_and_advance_step_to_transcription_and_workspace() {
    let mut o = welcome();
    o.back().unwrap();
    assert_eq!(o.step, Step::Transcription);
    o.advance().unwrap();
    assert_eq!(o.step, Step::Workspace);
}
fn release(v: &str) -> Release {
    Release {
        version: v.into(),
        draft: false,
        prerelease: v.contains("beta"),
        metadata: json!({"notes":"<script>data, never execute</script>","future":1}),
    }
}
struct ReleaseStore {
    seen: Option<String>,
    fail_fetch: bool,
    fail_write: bool,
    writes: Vec<String>,
}
impl ReleaseHost for ReleaseStore {
    fn seen_version(&mut self) -> Result<Option<String>> {
        Ok(self.seen.clone())
    }
    fn releases(&mut self) -> Result<Vec<Release>> {
        if self.fail_fetch {
            Err(failure())
        } else {
            Ok(vec![release("1.1.0"), release("1.2.0")])
        }
    }
    fn mark_seen(&mut self, v: &str) -> Result<()> {
        if self.fail_write {
            return Err(failure());
        }
        self.writes.push(v.into());
        self.seen = Some(v.into());
        Ok(())
    }
}
fn release_store() -> ReleaseStore {
    ReleaseStore {
        seen: Some("1.0.0".into()),
        fail_fetch: false,
        fail_write: false,
        writes: vec![],
    }
}
#[test]
fn release_filter_uses_semantic_bounds_beta_policy_and_preserves_notes_as_data() {
    let mut draft = release("1.1.5");
    draft.draft = true;
    let input = vec![
        release("1.2.0"),
        release("1.1.0"),
        release("1.2.0-beta.1"),
        release("1.3.0"),
        release("malformed"),
        draft,
    ];
    let stable = releases_between(&input, "1.0.0", "1.2.0").unwrap();
    assert_eq!(
        stable
            .iter()
            .map(|r| r.version.as_str())
            .collect::<Vec<_>>(),
        vec!["1.2.0", "1.1.0"]
    );
    assert_eq!(stable[0].metadata["future"], 1);
    let beta = releases_between(&input, "1.1.0", "1.2.0-beta.1").unwrap();
    assert_eq!(beta.len(), 1);
    assert_eq!(beta[0].version, "1.2.0-beta.1");
}
#[test]
fn fresh_install_records_version_without_showing_notes() {
    let mut store = release_store();
    store.seen = None;
    let mut w = WhatsNew::default();
    assert!(w.pending(&mut store, "window", "1.2.0").unwrap().is_none());
    assert_eq!(store.writes, vec!["1.2.0"]);
}
#[test]
fn release_claim_is_window_scoped_and_seen_only_after_acknowledged_show() {
    let mut store = release_store();
    let mut w = WhatsNew::default();
    let claim = w.pending(&mut store, "one", "1.2.0").unwrap().unwrap();
    assert!(store.writes.is_empty());
    assert!(w.pending(&mut store, "two", "1.2.0").unwrap().is_none());
    let mut forged = claim.clone();
    forged.window_id = "two".into();
    assert!(w.shown(&mut store, &forged).is_err());
    store.fail_write = true;
    assert!(w.shown(&mut store, &claim).is_err());
    store.fail_write = false;
    w.shown(&mut store, &claim).unwrap();
    assert_eq!(store.writes, vec!["1.2.0"]);
}
#[test]
fn offline_release_fetch_remains_retryable() {
    let mut store = release_store();
    let mut w = WhatsNew::default();
    store.fail_fetch = true;
    assert!(w.pending(&mut store, "one", "1.2.0").is_err());
    store.fail_fetch = false;
    assert!(w.pending(&mut store, "one", "1.2.0").unwrap().is_some());
    assert!(store.writes.is_empty());
}
#[test]
fn native_diagnostics_throttle_visibility_and_missing_metrics_are_explicit() {
    let mut p = Performance {
        visible: true,
        ..Default::default()
    };
    let metrics = BTreeMap::from([
        ("gpu_completion_ms".into(), Metric::Milliseconds(3.)),
        (
            "draws".into(),
            Metric::Unavailable(ServiceErrorCode::Unavailable),
        ),
    ]);
    assert!(
        p.observe(PerformanceSample {
            at_ms: 10,
            metrics: metrics.clone()
        })
        .unwrap()
    );
    assert!(
        !p.observe(PerformanceSample {
            at_ms: 509,
            metrics: metrics.clone()
        })
        .unwrap()
    );
    assert!(
        p.observe(PerformanceSample {
            at_ms: 510,
            metrics: metrics.clone()
        })
        .unwrap()
    );
    p.visible = false;
    assert!(
        !p.observe(PerformanceSample {
            at_ms: 1010,
            metrics
        })
        .unwrap()
    );
    assert!(
        p.observe(PerformanceSample {
            at_ms: 2000,
            metrics: BTreeMap::from([("invalid".into(), Metric::PerSecond(f64::NAN))])
        })
        .is_err()
    );
}
struct Os {
    status: Authorization,
    requests: u32,
    sent: u32,
    fail_send: bool,
    activated: Vec<(String, String)>,
}
impl AuthorizationHost for Os {
    fn status(&mut self, _: Capability, _: &str) -> Result<Authorization> {
        Ok(self.status)
    }
    fn request(&mut self, _: &AuthorizationRequest) -> Result<Authorization> {
        self.requests += 1;
        Ok(self.status)
    }
}
impl NotificationHost for Os {
    fn deliver(&mut self, _: &CompletionNotice) -> Result<()> {
        if self.fail_send {
            return Err(failure());
        }
        self.sent += 1;
        Ok(())
    }
    fn activate_thread(&mut self, w: &str, t: &str) -> Result<()> {
        self.activated.push((w.into(), t.into()));
        Ok(())
    }
}
fn os() -> Os {
    Os {
        status: Authorization::Authorized,
        requests: 0,
        sent: 0,
        fail_send: false,
        activated: vec![],
    }
}
fn notice() -> CompletionNotice {
    CompletionNotice {
        event_id: "e".into(),
        question: false,
        run_id: "r".into(),
        thread_id: "t".into(),
        window_id: "w".into(),
        title: "supplied title".into(),
        body: "supplied body".into(),
    }
}
#[test]
fn authorization_denial_cancellation_restriction_and_unavailable_remain_distinct() {
    for expected in [
        Authorization::Denied,
        Authorization::Cancelled,
        Authorization::Restricted,
        Authorization::Unavailable,
        Authorization::NotDetermined,
    ] {
        let mut f = AuthorizationFlow::default();
        let r = f
            .begin(Some(session(1)), Capability::FileAccess, "sampler".into())
            .unwrap();
        assert_eq!(
            f.settle(&r, Some(&session(1)), Ok(expected)).unwrap(),
            expected
        );
        assert_eq!(f.outcome, Some(expected));
    }
}
#[test]
fn authorization_callbacks_cannot_cross_project_reopen_or_detach() {
    let mut f = AuthorizationFlow::default();
    let r = f
        .begin(
            Some(session(1)),
            Capability::SelectedFile,
            "chosen-bookmark".into(),
        )
        .unwrap();
    assert!(
        f.settle(&r, Some(&session(2)), Ok(Authorization::Authorized))
            .is_err()
    );
    assert!(f.outcome.is_none());
    let r = f.begin(None, Capability::Notifications, "".into()).unwrap();
    f.detach();
    assert!(f.settle(&r, None, Ok(Authorization::Authorized)).is_err());
}
#[test]
fn notification_completion_never_prompts_and_failed_delivery_can_retry() {
    let mut h = os();
    let mut n = Notifications::default();
    h.status = Authorization::Denied;
    assert_eq!(
        n.complete(&mut h, &notice(), notification_context(true, false))
            .unwrap(),
        Delivery::Authorization(Authorization::Denied)
    );
    assert_eq!(h.requests, 0);
    h.status = Authorization::Authorized;
    h.fail_send = true;
    assert!(
        n.complete(&mut h, &notice(), notification_context(true, false))
            .is_err()
    );
    h.fail_send = false;
    assert_eq!(
        n.complete(&mut h, &notice(), notification_context(true, false))
            .unwrap(),
        Delivery::Sent
    );
    assert_eq!(
        n.complete(&mut h, &notice(), notification_context(true, false))
            .unwrap(),
        Delivery::Duplicate
    );
    assert_eq!(h.sent, 1);
    n.activate(&mut h, &notice()).unwrap();
    assert_eq!(h.activated, vec![("w".into(), "t".into())]);
}
#[test]
fn disabled_foreground_notifications_never_call_os_delivery() {
    let mut h = os();
    let mut n = Notifications::default();
    assert_eq!(
        n.complete(&mut h, &notice(), notification_context(false, false))
            .unwrap(),
        Delivery::Disabled
    );
    assert_eq!(
        n.complete(&mut h, &notice(), notification_context(true, true))
            .unwrap(),
        Delivery::Foreground
    );
    assert_eq!(h.sent, 0);
    assert!(n.activate(&mut h, &notice()).is_err());
}

fn notification_context(enabled: bool, visible: bool) -> NotificationContext {
    NotificationContext {
        enabled,
        frontmost: visible,
        agent_visible: visible,
        stopped_by_user: false,
    }
}
