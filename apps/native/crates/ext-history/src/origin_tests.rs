use super::*;
use crate::{Author, registry::Blocks};

const GLOW: &str = "ext_00000000-0000-4000-8000-000000000001";

fn write(folder: &Path, body: &str) {
    fs::create_dir_all(folder).unwrap();
    fs::write(folder.join("index.ts"), body).unwrap();
}
fn change<T>(profile: &Path, f: impl FnOnce(&mut Registry) -> Result<T>) -> T {
    let held = History::new(profile).lock().unwrap();
    Registry::change(profile, &held, f).unwrap()
}
fn copy(profile: &Path) -> PathBuf {
    change(profile, |r| r.put_copy("p1", GLOW, "glow", None))
}
fn tree(folder: &Path) -> ObjectId {
    tree_of(&read_folder(folder).unwrap()).unwrap()
}
fn runs(folder: &Path) -> std::result::Result<Runs, Refused> {
    let origin = Origin::of(folder);
    let body = fs::read(folder.join("index.ts")).unwrap();
    origin.may_run([("index.ts", &body[..])])
}

#[test]
fn only_what_was_accepted_runs_freely() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let mine = profile.join("extensions/glow");
    write(&mine, "mine");
    assert_eq!(runs(&mine), Ok(Runs::Freely));
    fs::write(mine.join(crate::STORE_MARKER), "{}").unwrap();
    assert_eq!(runs(&mine), Ok(Runs::AsStore));

    let held = copy(profile);
    write(&held, "guest");
    assert_eq!(runs(&held), Ok(Runs::Unaccepted));
    // Whatever its files say of where they are from.
    fs::write(held.join(crate::STORE_MARKER), "{}").unwrap();
    assert_eq!(runs(&held), Ok(Runs::Unaccepted));
    fs::remove_file(held.join(crate::STORE_MARKER)).unwrap();
    assert!(change(profile, |r| r.trust_copy("p1", GLOW, tree(&held))));
    assert_eq!(runs(&held), Ok(Runs::Freely));
    // An edit made here is this person's.
    write(&held, "guest, and mine");
    assert_eq!(runs(&held), Ok(Runs::Freely));

    // What is made from files is no better than they are.
    let draft = profile.join("draft");
    write(&draft, "changed");
    let body = b"changed";
    let drafted = |origin: Origin, unaccepted| {
        origin.drafted(&draft, unaccepted).may_run([("index.ts", &body[..])])
    };
    assert_eq!(drafted(Origin::of(&held), false), Ok(Runs::Freely));
    assert_eq!(drafted(Origin::of(&held), true), Ok(Runs::Unaccepted));
    copy(profile);
    assert_eq!(drafted(Origin::of(&held), false), Ok(Runs::Unaccepted));

    // A project folder nobody recorded is nobody's to trust.
    let stray = profile.join("project-extensions/p2").join(GLOW).join("glow");
    write(&stray, "stray");
    assert_ne!(runs(&stray), Ok(Runs::Freely));
}

/// A pull lets other files in between the question and the answer.
#[test]
fn an_answer_is_never_about_other_files_than_those_read() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let held = copy(profile);
    write(&held, "accepted");
    let accepted = tree(&held);
    change(profile, |r| r.trust_copy("p1", GLOW, accepted));
    let origin = Origin::of(&held);
    copy(profile);
    write(&held, "guest");
    assert_eq!(origin.may_run([("index.ts", &b"guest"[..])]), Err(Refused::Changed));
    // Even when the accepted ones are back by the time of the answer.
    write(&held, "accepted");
    change(profile, |r| r.trust_copy("p1", GLOW, accepted));
    assert_eq!(origin.may_run([("index.ts", &b"guest"[..])]), Err(Refused::Changed));
    assert_eq!(runs(&held), Ok(Runs::Freely));

    // A Store install swapped into a local one's place.
    let mine = profile.join("extensions/glow");
    write(&mine, "mine");
    let origin = Origin::of(&mine);
    fs::rename(&mine, profile.join("before")).unwrap();
    write(&mine, "the store's");
    fs::write(mine.join(crate::STORE_MARKER), "{}").unwrap();
    assert_eq!(origin.may_run([("index.ts", &b"the store's"[..])]), Err(Refused::Changed));
}

#[test]
fn an_older_version_put_back_is_what_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let history = History::new(profile);
    let held = copy(profile);
    let key = key(&held, "glow");
    let keep = |body: &str| {
        write(&held, body);
        history.record(&key, &held, &Author::app(), "x").unwrap();
        tree(&held)
    };
    let guests = keep("guest");
    change(profile, |r| r.note_arrival("p1", GLOW, guests, false));
    let accepted = keep("accepted");
    change(profile, |r| r.trust_copy("p1", GLOW, accepted));
    assert_eq!(runs(&held), Ok(Runs::Freely));
    keep("edited here");
    assert_eq!(runs(&held), Ok(Runs::Freely));
    keep("guest");
    assert_eq!(runs(&held), Ok(Runs::Unaccepted));
    keep("guest, edited here");
    assert_eq!(runs(&held), Ok(Runs::Unaccepted));
    keep("accepted");
    assert_eq!(runs(&held), Ok(Runs::Freely));
    // Put back on top of the accepted one, it still isn't made from that.
    keep("guest, edited here");
    assert_eq!(runs(&held), Ok(Runs::Unaccepted));
    keep("edited here");
    assert_eq!(runs(&held), Ok(Runs::Freely));
}

#[test]
fn what_was_made_from_a_blocked_version_waits_until_it_is_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let history = History::new(profile);
    let shelf = change(profile, |r| r.put_team("studio", GLOW, "glow"));
    let key = key(&shelf, "glow");
    let keep = |body: &str| {
        write(&shelf, body);
        history.record(&key, &shelf, &Author::app(), "x").unwrap();
        tree(&shelf)
    };
    let judge = |blocked: &[ObjectId], cleared: &[ObjectId]| {
        let names = |of: &[ObjectId]| of.iter().map(ToString::to_string).collect();
        let blocks = Blocks { versions: names(blocked), cleared: names(cleared) };
        change(profile, |r| Ok(r.note_blocked("studio", [(GLOW.into(), blocks)].into())));
    };
    let one = keep("one");
    let bad = keep("bad");
    judge(&[bad], &[]);
    assert_eq!(runs(&shelf), Err(Refused::Blocked));
    // Whichever version the folder has.
    let older = |tree| Registry::read(profile).unwrap().is_version_blocked(&shelf, tree);
    assert!(older(bad) && !older(one));
    // A fix on top of it, recorded or not.
    write(&shelf, "fixed");
    assert_eq!(runs(&shelf), Err(Refused::Blocked));
    let fixed = keep("fixed");
    assert_eq!(runs(&shelf), Err(Refused::Blocked));
    judge(&[bad], &[fixed]);
    assert_eq!(runs(&shelf), Ok(Runs::Freely));
    keep("fixed, and more");
    assert_eq!(runs(&shelf), Ok(Runs::Freely));
    // The one from before it runs at once.
    judge(&[bad], &[]);
    keep("one");
    assert_eq!(runs(&shelf), Ok(Runs::Freely));
    keep("one, and more");
    assert_eq!(runs(&shelf), Err(Refused::Blocked), "it follows the blocked one here");
    // Put back on top of one that was cleared, a fix nobody cleared stays off.
    let clean = keep("clean");
    judge(&[bad], &[clean]);
    assert_eq!(runs(&shelf), Ok(Runs::Freely));
    keep("fixed");
    assert_eq!(runs(&shelf), Err(Refused::Blocked));
}

#[test]
fn a_version_the_cloud_has_is_as_the_cloud_judged_it() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let history = History::new(profile);
    let shelf = change(profile, |r| r.put_team("studio", GLOW, "glow"));
    let key = key(&shelf, "glow");
    write(&shelf, "bad");
    history.record(&key, &shelf, &Author::app(), "x").unwrap();
    let bad = tree(&shelf);
    let blocks = Blocks { versions: [bad.to_string()].into(), ..Blocks::default() };
    change(profile, |r| Ok(r.note_blocked("studio", [(GLOW.into(), blocks)].into())));
    write(&shelf, "theirs");
    history.record(&key, &shelf, &Author::app(), "x").unwrap();
    assert_eq!(runs(&shelf), Err(Refused::Blocked));
    let held = history.lock().unwrap();
    let theirs = tree(&shelf);
    history.follow_tree(&held, &key, crate::HELD, &[], theirs, None).unwrap();
    drop(held);
    assert_eq!(runs(&shelf), Ok(Runs::Freely));
}

/// Unreadable, nothing is known of what was blocked or accepted: what came
/// from others doesn't run, and what never left this Mac does.
#[test]
fn an_unreadable_registry_stops_only_what_came_from_others() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let history = History::new(profile);
    let (mine, shared) = (profile.join("extensions/mine"), profile.join("extensions/shared"));
    let shelf = change(profile, |r| r.put_team("studio", GLOW, "glow"));
    let held = copy(profile);
    for folder in [&mine, &shared, &shelf, &held] {
        write(folder, "one");
        let id = folder.file_name().unwrap().to_str().unwrap();
        history.record(&key(folder, id), folder, &Author::app(), "x").unwrap();
    }
    let lock = history.lock().unwrap();
    history.follow_tree(&lock, "local~shared", "studio", &[], tree(&shared), None).unwrap();
    drop(lock);
    fs::write(profile.join(registry::FILE), "{\"version\":1,").unwrap();
    assert_eq!(runs(&mine), Ok(Runs::Freely));
    for folder in [&shared, &shelf, &held] {
        assert_eq!(runs(folder), Err(Refused::Unknown), "{}", folder.display());
    }
}
