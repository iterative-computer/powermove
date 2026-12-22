use pm_agents::{Access, Provider, workspace};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "pm-agents-ws-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn session_paths_separate_provider_thread_and_authority() {
    let t = Temp::new();
    let chat =
        workspace::session_path(&t.0, "p", Provider::Chatgpt, Access::Project, Some("t")).unwrap();
    let claude =
        workspace::session_path(&t.0, "p", Provider::Claude, Access::Project, Some("t")).unwrap();
    let computer =
        workspace::session_path(&t.0, "p", Provider::Chatgpt, Access::Computer, Some("t")).unwrap();
    assert!(chat.ends_with("Agent State/p/threads/t/session-v2-project.txt"));
    assert!(claude.ends_with("session-v2-claude-project.txt"));
    assert!(computer.ends_with("session-v2-computer.txt"));
    assert!(
        workspace::session_path(
            &t.0,
            "p",
            Provider::Chatgpt,
            Access::Project,
            Some("../escape")
        )
        .is_err()
    );
}
#[test]
fn resume_handles_archive_replaced_values_and_reject_flags() {
    let t = Temp::new();
    let p = t.0.join("state/session.txt");
    workspace::write_session_record(&p, "thread-1", b"thread-1").unwrap();
    workspace::write_session_record(&p, "thread-2", b"thread-2").unwrap();
    assert_eq!(fs::read_to_string(&p).unwrap().trim(), "thread-2");
    assert_eq!(fs::read_dir(t.0.join("state")).unwrap().count(), 2);
    assert!(!workspace::valid_session_id("--dangerously"));
    assert_eq!(fs::read_to_string(&p).unwrap(), "thread-2");
}
/// Subagent 3: a sign-out or new sign-in kept every session, so the next
/// person signed in continued the last one's transcripts.
#[test]
fn a_sign_in_or_sign_out_forgets_that_providers_sessions_and_moves_its_mark() {
    let t = Temp::new();
    let session = |provider, access, thread| {
        let path = workspace::session_path(&t.0, "p", provider, access, Some(thread)).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        workspace::write_session_record(&path, "019b-session", b"019b-session").unwrap();
        path
    };
    let codex = [
        session(Provider::Chatgpt, Access::Project, "t1"),
        session(Provider::Chatgpt, Access::Computer, "t2"),
    ];
    let claude = session(Provider::Claude, Access::Project, "t1");
    assert_eq!(workspace::sign_in_mark(&t.0, Provider::Chatgpt), "");
    workspace::sign_in_changed(&t.0, Provider::Chatgpt);
    let first = workspace::sign_in_mark(&t.0, Provider::Chatgpt);
    assert!(!first.is_empty());
    assert!(codex.iter().all(|path| !path.exists()));
    // Another provider's sign-in is its own.
    assert!(claude.exists());
    assert_eq!(workspace::sign_in_mark(&t.0, Provider::Claude), "");
    workspace::sign_in_changed(&t.0, Provider::Chatgpt);
    assert_ne!(workspace::sign_in_mark(&t.0, Provider::Chatgpt), first);
}
