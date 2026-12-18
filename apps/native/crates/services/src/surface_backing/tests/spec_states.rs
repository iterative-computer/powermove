//! Follow-up assertions for Opus specs merged at ce36cb6fc.
use super::*;
use crate::surface_backing::{authorization::*, copy, generated::*, projects::*};

#[test]
fn notes_readonly_and_focused_external_change_follow_spec() {
    let s = session(1);
    let mut n = Notes::default();
    n.attach(s.clone(), "a".into());
    n.set_read_only(&s, true).unwrap();
    assert!(n.input(&s, "refused".into(), 0).is_err());
    assert!(n.draft(&s).unwrap().read_only);
    n.set_read_only(&s, false).unwrap();
    n.focus(&s, true).unwrap();
    n.input(&s, "local".into(), 0).unwrap();
    n.observe(&s, "remote".into()).unwrap();
    let w = n.flush(&s, 0, true).unwrap().unwrap();
    assert_eq!(w.expected, "remote");
    assert_eq!(w.text, "local");
}
#[test]
fn take_delete_undo_keeps_archive_and_refuses_intervening_revision() {
    let before = records(vec![take_record(
        "t".into(),
        "Authored".into(),
        1,
        "{}".into(),
    )]);
    let mut h = MemoryRecords {
        current: Some(before.clone()),
        ..Default::default()
    };
    let revision = archive_take(&mut h, &before, "t").unwrap();
    let current = h.current.clone().unwrap();
    undo_take_delete(&mut h, &current, &before, revision).unwrap();
    assert_eq!(h.history.len(), 2);
    assert_eq!(h.current.as_ref().unwrap().entries, before.entries);
    let later = h.current.clone().unwrap();
    assert!(undo_take_delete(&mut h, &later, &before, revision).is_err());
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
fn forbidden_extension_requests_do_not_need_system_authorization() {
    for c in [
        ForbiddenExtensionCapability::Camera,
        ForbiddenExtensionCapability::Microphone,
        ForbiddenExtensionCapability::Screen,
    ] {
        assert_eq!(extension_request(c), Authorization::Denied);
    }
    assert!(!std::hint::black_box(COLOUR_SAMPLER_REQUIRES_AUTHORIZATION));
}
#[test]
fn copy_matches_approved_failure_and_archive_states() {
    assert_eq!(
        copy::notification_detail(Authorization::Denied),
        "Notifications are off for Powermove in System Settings."
    );
    assert_eq!(copy::PERFORMANCE_LABELS[2], ("draw_calls", "Draw Calls"));
}

#[test]
fn main_reference_unchanged_meter_size_preserves_backing_and_scale_change_invalidates_once() {
    use crate::surface_backing::mixer::MeterBacking;
    let mut backing = MeterBacking::new(12., 30., 2.).unwrap();
    assert!(!backing.replace_if_changed(MeterBacking::new(12., 30., 2.).unwrap()));
    assert!(backing.replace_if_changed(MeterBacking::new(12., 30., 1.).unwrap()));
    assert!(!backing.replace_if_changed(MeterBacking::new(12., 30., 1.).unwrap()));
    assert_eq!(backing.pixels, [12, 30]);
    assert!(MeterBacking::new(f64::NAN, 0., 1.).is_err());
}
