//! Follow-up assertions for Opus specs merged at ce36cb6fc.
use super::*;
use crate::surface_backing::{authorization::*, copy, generated::*};

#[test]
fn numeric_generated_edits_clamp_but_imported_control_is_unchanged() {
    let c = json!({"type":"number","label":"Amount","min":0,"max":1,"def":4,"unknown":5});
    assert_eq!(edit_value(&c, json!(4)).unwrap(), 1.);
    assert_eq!(c["def"], 4);
}
struct Os {
    status: Authorization,
    prompts: usize,
    sends: usize,
}
impl AuthorizationHost for Os {
    fn status(&mut self, _: Capability, _: &str) -> Result<Authorization> {
        Ok(self.status)
    }
    fn request(&mut self, _: &AuthorizationRequest) -> Result<Authorization> {
        self.prompts += 1;
        self.status = Authorization::Authorized;
        Ok(self.status)
    }
}
impl NotificationHost for Os {
    fn deliver(&mut self, _: &CompletionNotice) -> Result<()> {
        self.sends += 1;
        Ok(())
    }
    fn activate_thread(&mut self, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}
#[test]
fn notification_permission_asks_on_first_sent_run_and_provisional_is_allowed() {
    let mut n = Notifications::default();
    let mut os = Os {
        status: Authorization::NotDetermined,
        prompts: 0,
        sends: 0,
    };
    n.run_sent(&mut os).unwrap();
    n.run_sent(&mut os).unwrap();
    assert_eq!(os.prompts, 1);
    os.status = Authorization::Provisional;
    let notice = CompletionNotice::finished("e".into(), "r".into(), "t".into(), "w".into());
    assert_eq!(
        n.complete(
            &mut os,
            &notice,
            NotificationContext {
                enabled: true,
                frontmost: true,
                shown_thread: None,
                stopped_by_user: false
            }
        )
        .unwrap(),
        Delivery::Sent
    );
    assert_eq!(notice.identifier(), "t");
}
#[test]
fn in_front_only_the_conversation_on_screen_gives_no_notice() {
    let mut os = Os {
        status: Authorization::Authorized,
        prompts: 0,
        sends: 0,
    };
    let done = CompletionNotice::finished("done".into(), "r".into(), "t".into(), "w".into());
    let mut said = |frontmost, shown_thread| {
        let context = NotificationContext {
            enabled: true,
            frontmost,
            shown_thread,
            stopped_by_user: false,
        };
        Notifications::default().complete(&mut os, &done, context).unwrap()
    };
    assert_eq!(said(true, Some("t")), Delivery::Foreground);
    assert_eq!(said(true, Some("another")), Delivery::Sent);
    assert_eq!(said(true, None), Delivery::Sent, "the Agent is hidden");
    assert_eq!(said(false, Some("t")), Delivery::Sent, "another app is in front");
}
#[test]
fn question_and_completion_in_same_run_are_distinct_thread_replacements() {
    let mut n = Notifications::default();
    let mut os = Os {
        status: Authorization::Authorized,
        prompts: 0,
        sends: 0,
    };
    let question = CompletionNotice::question(
        "q".into(),
        "r".into(),
        "t".into(),
        "w".into(),
        "Which\noption?",
    );
    let done = CompletionNotice::finished("done".into(), "r".into(), "t".into(), "w".into());
    let context = NotificationContext {
        enabled: true,
        frontmost: false,
        shown_thread: None,
        stopped_by_user: false,
    };
    assert_eq!(question.body, "Which option?");
    n.complete(&mut os, &question, context).unwrap();
    n.complete(&mut os, &done, context).unwrap();
    assert_eq!(os.sends, 2);
    assert_eq!(
        n.complete(
            &mut os,
            &done,
            NotificationContext {
                stopped_by_user: true,
                ..context
            }
        )
        .unwrap(),
        Delivery::Stopped
    );
}
#[test]
fn copy_matches_approved_failure_and_archive_states() {
    assert_eq!(
        copy::notification_detail(Authorization::Denied),
        pm_environment::here!("Notifications are off for Powermove in System Settings.")
    );
    assert_eq!(copy::PERFORMANCE_LABELS[2], ("draw_calls", "Draw Calls"));
}
