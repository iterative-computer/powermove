//! Follow-up assertions for Opus specs merged at ce36cb6fc.
use super::*;
use crate::surface_backing::{authorization::*, copy, generated::*, projects::*};

#[test]
fn notes_focused_external_change_follow_spec() {
    let s = session(1);
    let mut n = Notes::default();
    n.attach(s.clone(), "a".into());
    n.focus(&s, true).unwrap();
    n.input(&s, "local".into(), 0).unwrap();
    n.observe(&s, "remote".into()).unwrap();
    let w = n.flush(&s, 0, true).unwrap().unwrap();
    assert_eq!(w.expected, "remote");
    assert_eq!(w.text, "local");
}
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
                agent_visible: false,
                stopped_by_user: false
            }
        )
        .unwrap(),
        Delivery::Sent
    );
    assert_eq!(notice.identifier(), "t");
    assert_eq!(notice.sound(), "Little Victory (Deep)");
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
        agent_visible: false,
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
        "Notifications are off for Powermove in System Settings."
    );
    assert_eq!(copy::PERFORMANCE_LABELS[2], ("draw_calls", "Draw Calls"));
}
