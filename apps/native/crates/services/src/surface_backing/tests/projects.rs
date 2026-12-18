use super::*;
use crate::surface_backing::projects::*;

#[test]
fn notes_debounce_and_switch_keep_original_session() {
    let mut notes = Notes::default();
    let old = session(1);
    let new = session(2);
    notes.attach(old.clone(), "before".into());
    notes.input(&old, "after".into(), 10).unwrap();
    assert!(notes.flush(&old, 259, false).unwrap().is_none());
    notes.attach(new.clone(), "other".into());
    let write = notes.flush(&old, 260, false).unwrap().unwrap();
    assert_eq!(write.session, old);
    assert_eq!(write.expected, "before");
    assert!(!notes.can_release(&old));
    notes.settle(&write, Ok(())).unwrap();
    assert!(notes.can_release(&old));
    assert_eq!(notes.draft(&new).unwrap().text, "other");
}
#[test]
fn notes_failure_retains_text_and_force_flush_retries() {
    let mut notes = Notes::default();
    let s = session(1);
    notes.attach(s.clone(), "old".into());
    notes.input(&s, "new".into(), 0).unwrap();
    let first = notes.flush(&s, 0, true).unwrap().unwrap();
    assert!(notes.settle(&first, Err(failure())).is_err());
    assert_eq!(
        notes.draft(&s).unwrap().failure,
        Some(ServiceErrorCode::DiskFull)
    );
    notes.observe(&s, "external".into()).unwrap();
    assert_eq!(notes.draft(&s).unwrap().text, "new");
    let retry = notes.flush(&s, 0, true).unwrap().unwrap();
    assert_ne!(retry.ticket, first.ticket);
    assert!(notes.settle(&first, Ok(())).is_err());
    notes.settle(&retry, Ok(())).unwrap();
    assert!(notes.can_release(&s));
}
#[test]
fn notes_edit_while_inflight_cannot_be_acknowledged_as_saved() {
    let mut notes = Notes::default();
    let s = session(1);
    notes.attach(s.clone(), "a".into());
    notes.input(&s, "b".into(), 0).unwrap();
    let first = notes.flush(&s, 250, false).unwrap().unwrap();
    notes.input(&s, "c".into(), 300).unwrap();
    notes.settle(&first, Ok(())).unwrap();
    assert!(!notes.can_release(&s));
    let second = notes.flush(&s, 550, false).unwrap().unwrap();
    assert_eq!(second.expected, "b");
    assert_eq!(second.text, "c");
}
#[test]
fn focused_notes_reject_external_replacement_and_clean_unfocused_notes_refresh() {
    let mut notes = Notes::default();
    let s = session(1);
    notes.attach(s.clone(), "a".into());
    notes.focus(&s, true).unwrap();
    notes.observe(&s, "b".into()).unwrap();
    assert_eq!(notes.draft(&s).unwrap().text, "a");
    notes.focus(&s, false).unwrap();
    notes.observe(&s, "b".into()).unwrap();
    assert_eq!(notes.draft(&s).unwrap().text, "b");
}
#[test]
fn reopened_project_is_distinct_from_pending_old_notes() {
    let mut notes = Notes::default();
    let old = session(1);
    let reopened = session(2);
    notes.attach(old.clone(), "a".into());
    notes.input(&old, "b".into(), 0).unwrap();
    notes.attach(reopened.clone(), "a".into());
    assert!(!notes.can_release(&old));
    assert!(notes.can_release(&reopened));
}
fn take(n: u64) -> Value {
    let mut t = take_record(
        format!("t{n}"),
        format!("authored {n}"),
        n,
        "{\"future\":true}".into(),
    );
    t["unknown"] = json!([1, 2]);
    t
}
#[test]
fn takes_keep_24_visible_and_archive_older_authored_snapshots() {
    let before = records((0..26).map(take).collect());
    let mut host = MemoryRecords {
        current: Some(before.clone()),
        ..Default::default()
    };
    let saved = save_take(&mut host, &before, take(27)).unwrap();
    assert_eq!(saved.oldest_archived, 3);
    assert_eq!(host.current.as_ref().unwrap().entries.len(), 24);
    assert_eq!(host.current.as_ref().unwrap().entries[23], take(22));
    assert_eq!(host.history, vec![before]);
}
#[test]
fn take_archive_failure_never_removes_original() {
    let before = records(vec![take(1)]);
    let mut host = MemoryRecords {
        current: Some(before.clone()),
        fail: true,
        ..Default::default()
    };
    assert!(archive_take(&mut host, &before, "t1").is_err());
    assert_eq!(host.current, Some(before.clone()));
    host.fail = false;
    archive_take(&mut host, &before, "t1").unwrap();
    assert_eq!(host.history, vec![before]);
}
#[test]
fn take_restore_passes_exact_snapshot_and_session_to_one_undo_adapter() {
    struct Restore;
    impl TakeRestoreHost for Restore {
        fn restore(&mut self, s: &Session, rev: u64, snapshot: &str) -> Result<u64> {
            assert_eq!(s, &session(3));
            assert_eq!(rev, 5);
            assert_eq!(snapshot, "{\"future\":true}");
            Ok(6)
        }
    }
    assert_eq!(
        restore_take(&mut Restore, &session(3), 5, &records(vec![take(1)]), "t1").unwrap(),
        6
    );
}
#[test]
fn takes_refuse_duplicate_ids_and_stale_writes() {
    let before = records(vec![take(1)]);
    let mut host = MemoryRecords::default();
    assert!(save_take(&mut host, &before, take(1)).is_err());
    assert!(archive_take(&mut host, &before, "t1").is_err());
    assert!(host.history.is_empty());
}
#[test]
fn mods_preserve_unknown_health_and_provenance_without_optimistic_enablement() {
    let before = records(vec![
        json!({"id":"user","scope":"user","enabled":true,"health":{"state":"needs-setup"},"manifest":{"vars":[{}],"forkedFrom":"x@1"},"future":{"n":3}}),
        json!({"id":"builtin","scope":"builtin","enabled":false,"health":{"state":"replaced","by":"user"}}),
    ]);
    let rows = mods(&before).unwrap();
    assert!(rows[0].needs_setup);
    assert!(rows[0].needs_attention);
    assert!(rows[0].actions.contains(&ModAction::SetUp));
    assert!(!rows[1].actions.contains(&ModAction::Archive));
    assert!(!rows[1].needs_attention);
    assert_eq!(rows[0].record, before.entries[0]);
}
#[test]
fn builtin_mod_archive_is_refused_and_host_failure_propagates() {
    struct Host;
    impl ModsHost for Host {
        fn act(&mut self, _: u64, _: &str, _: ModAction) -> Result<()> {
            Err(failure())
        }
    }
    let r = records(vec![
        json!({"id":"b","scope":"builtin","enabled":true,"health":{"state":"ok"}}),
    ]);
    assert_eq!(
        act_on_mod(&mut Host, &r, "b", ModAction::Archive)
            .unwrap_err()
            .code,
        ServiceErrorCode::InvalidInput
    );
    assert_eq!(
        act_on_mod(&mut Host, &r, "b", ModAction::Disable)
            .unwrap_err()
            .code,
        ServiceErrorCode::DiskFull
    );
    assert_eq!(r.entries[0]["enabled"], true);
}
