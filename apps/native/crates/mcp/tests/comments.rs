//! `pm.comments`: what the person pinned to the picture, read, answered and
//! resolved by an agent.
use pm_kernel::{CommentAuthor, CommentCommand, NewComment, Origin};
use pm_mcp::{Automation, McpSession};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

struct Fixture {
    _dir: tempfile::TempDir,
    host: Arc<Mutex<Automation>>,
    session: McpSession,
    project: String,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let (profile, exports) = (dir.path().join("profile"), dir.path().join("exports"));
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::create_dir_all(&exports).unwrap();
    let mut host = Automation::new(profile, exports).unwrap();
    let created = host
        .create_project(&json!({"name":"Comments","width":1280,"height":720,"fps":30,"duration":10}))
        .unwrap();
    let project = created["projectId"].as_str().unwrap().to_owned();
    let host = Arc::new(Mutex::new(host));
    let mut session = McpSession::new(host.clone());
    session.set_client("claude-code", "1");
    let started = session.call("start_session", json!({"prompt":"Comments","context":"project"}));
    assert_ne!(started["isError"], true, "{started}");
    Fixture { _dir: dir, host, session, project }
}

impl Fixture {
    /// What the comment tool writes.
    fn pin(&mut self, id: &str, time: f64, area: [f64; 4], layer: Option<&str>, text: &str) {
        let new = NewComment {
            id: id.into(),
            message_id: format!("{id}-m"),
            comp: None,
            time,
            area,
            layer: layer.map(Into::into),
            anchor: None,
            place: None,
            text: text.into(),
            author: CommentAuthor::person(),
            at: 1_760_000_000_000. + time,
            ink: vec![],
            files: vec![],
        };
        let mut host = self.host.lock().unwrap();
        let revision = host.revision(&self.project).unwrap();
        host.apply_commands(
            &self.project,
            vec![CommentCommand::Add(Box::new(new)).into()],
            "Add Comment",
            Origin::Mcp,
            revision,
            1,
        )
        .unwrap();
    }
    fn run(&mut self, script: &str) -> Value {
        let (ok, body) = self.try_run(script);
        assert!(ok, "{script}\n{body}");
        body["value"].clone()
    }
    fn try_run(&mut self, script: &str) -> (bool, Value) {
        let reply = self.session.call("run_script", json!({"script": script}));
        let body: Value = serde_json::from_str(reply["content"][0]["text"].as_str().unwrap_or("{}"))
            .unwrap_or(reply["content"][0]["text"].clone());
        (reply["isError"] != true && body["ok"] == true, body)
    }
}

#[test]
fn an_agent_lists_answers_and_resolves_what_the_person_marked() {
    let mut f = fixture();
    let title = f.run("return await pm.layers.add('solid', { name: 'Title', duration: 5 });");
    let title = title.as_str().unwrap().to_owned();
    f.pin("later", 4., [10., 20., 0., 0.], None, "Hold this longer");
    f.pin("first", 1., [100., 80., 300., 120.], Some(&title), "Make the title bigger");

    // Open threads, in playing order, with what each is pinned to.
    let read = f.run(
        "const s = await pm.project.state(); const l = await pm.comments.list(); return { counts: s.comments, l };",
    );
    assert_eq!(read["counts"], json!({"open": 2, "resolved": 0}));
    let threads = &read["l"]["threads"];
    assert_eq!(threads[0]["id"], "first", "{read}");
    assert_eq!(threads[1]["id"], "later");
    assert_eq!(threads[0]["number"], 2);
    assert_eq!(threads[1]["number"], 1);
    assert_eq!(threads[0]["area"], json!({"x":100,"y":80,"width":300,"height":120}));
    assert_eq!(threads[0]["layer"], json!({"id":title,"name":"Title","deleted":false}));
    assert_eq!(threads[1]["layer"], Value::Null);
    assert_eq!(threads[0]["preview"], "Make the title bigger");
    assert_eq!(threads[0]["author"], "user");

    // Answered and resolved in one script, signed with the agent's own name.
    f.run(
        "const [c] = (await pm.comments.list()).threads; await pm.properties.set(c.layer!.id, 'scale.x', 130); \
         await pm.comments.reply(c.id, 'Scaled it to 130%.'); await pm.comments.setStatus(c.id, 'resolved');",
    );
    let after = f.run(
        "return { open: await pm.comments.list(), done: await pm.comments.list({ status: 'resolved' }), \
         mine: await pm.comments.list({ status: 'all', participant: 'agent' }), \
         found: await pm.comments.list({ status: 'all', search: '130' }), \
         onLayer: await pm.comments.list({ status: 'all', layer: (await pm.comments.get('first')).layer!.id }), \
         page: await pm.comments.list({ status: 'all', limit: 1 }), \
         thread: await pm.comments.get('first') };",
    );
    let ids = |v: &Value| -> Vec<String> {
        v["threads"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().into()).collect()
    };
    assert_eq!(ids(&after["open"]), ["later"]);
    for key in ["done", "mine", "found", "onLayer"] {
        assert_eq!(ids(&after[key]), ["first"], "{key}: {after}");
    }
    assert_eq!(after["page"]["total"], 2);
    assert_eq!(after["page"]["nextOffset"], 1);
    let thread = &after["thread"];
    assert_eq!(thread["number"], 2);
    assert_eq!(after["done"]["threads"][0]["number"], 2);
    assert_eq!(thread["status"], "resolved");
    assert_eq!(thread["resolvedBy"], "Claude");
    assert_eq!(thread["messages"][1]["author"], "agent");
    assert_eq!(thread["messages"][1]["name"], "Claude");
    assert_eq!(thread["messages"][1]["text"], "Scaled it to 130%.");
}

#[test]
fn a_caller_cannot_sign_as_someone_else_or_name_a_missing_thread() {
    let mut f = fixture();
    f.pin("one", 0., [0.; 4], None, "Too dark");
    // A field the command doesn't take is refused, or dropped: either way the
    // session's own name signs.
    let _ = f.try_run(
        "await pm.edit([{ type: 'reply_comment', comment: 'one', text: 'hi', agent: 'Somebody' } as any]);",
    );
    f.run("await pm.comments.reply('one', 'Lifted the shadows.');");
    let thread = f.run("return await pm.comments.get('one');");
    for m in thread["messages"].as_array().unwrap().iter().skip(1) {
        assert_eq!(m["name"], "Claude", "{thread}");
    }
    for bad in [
        "await pm.comments.get('nope');",
        "await pm.comments.setStatus('nope', 'resolved');",
        "await pm.comments.reply('one', '  ');",
        "await pm.comments.list({ status: 'done' as any });",
    ] {
        assert!(!f.try_run(bad).0, "{bad}");
    }
    assert_eq!(f.run("return (await pm.comments.get('one')).status;"), "open");
}
