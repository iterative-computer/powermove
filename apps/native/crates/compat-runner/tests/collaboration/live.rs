//! What one does shows on the other's Mac without anybody asking.
use super::*;
use pm_compat_runner::live::{Heard, Waits};
use std::{
    sync::mpsc::{Receiver, channel},
    time::{Duration, Instant},
};

fn line(mac: &MacAt) -> (pm_compat_runner::live::Line, Receiver<Heard>) {
    let (account, (tx, rx)) = (SignedIn(mac.2, mac.1.token.clone()), channel());
    let line = pm_compat_runner::live::Line::keep(mac.2, Arc::new(account), "99.0.0", Waits::default(), move |heard| drop(tx.send(heard)));
    (line.unwrap(), rx)
}
/// All that is heard until nothing more comes.
fn all(heard: &Receiver<Heard>) -> BTreeSet<Heard> {
    std::iter::from_fn(|| heard.recv_timeout(Duration::from_millis(700)).ok()).collect()
}

#[test]
fn what_one_pushes_the_other_hears_at_once() {
    let mut p = pair("film", &[layer("a", None)], |_| {});
    let (_line, heard) = line(&p.ada);
    assert_eq!(heard.recv_timeout(Duration::from_secs(10)), Ok(Heard::Open));
    // A look is nothing others would have to look at.
    p.one.state();
    p.two.state();
    assert_eq!(all(&heard), BTreeSet::new());

    p.one.edit(|project| layers(project)[0]["name"] = json!("Sam's"));
    p.one.push();
    let pushed = Instant::now();
    let project = Heard::Project(p.one.link().to_string());
    while heard.recv_timeout(Duration::from_secs(5)).unwrap() != project {}
    assert!(pushed.elapsed() < Duration::from_secs(1), "{:?}", pushed.elapsed());
    assert_eq!(p.two.state().behind.count(), 1);
    all(&heard);
    p.two.pull();
    assert_eq!(all(&heard), BTreeSet::new(), "a pull is nobody else's news");

    // Signed out, wherever that was done, and then without a server.
    let (_mine, sams) = line(&p.sam);
    assert_eq!(sams.recv_timeout(Duration::from_secs(10)), Ok(Heard::Open));
    let at = p.world.origin.trim_start_matches("http://");
    let mut stream = TcpStream::connect(at).unwrap();
    let token = &p.ada.1.token;
    write!(stream, "POST /v1/auth/sign-out HTTP/1.1\r\nHost: {at}\r\nConnection: close\r\nAuthorization: Bearer {token}\r\nContent-Length: 0\r\n\r\n").unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 2"), "{answer}");
    assert_eq!(heard.recv_timeout(Duration::from_secs(5)), Ok(Heard::SignedOut));
    p.world.server.kill().unwrap();
    assert_eq!(sams.recv_timeout(Duration::from_secs(5)), Ok(Heard::Lost));
}

#[test]
fn a_project_moved_to_another_workspace_goes_on_there_for_both() {
    let mut p = pair("film", &[layer("a", None)], |_| {});
    let clip = p.sam.0.path().join("clip.mov");
    fs::write(&clip, "a clip").unwrap();
    p.one.brings(&[&clip], &[]);
    p.one.edit(|project| {
        project["assets"]["clip"] = json!({ "id": "clip", "name": "clip.mov", "kind": "video", "sourcePath": clip, "size": 6 });
    });
    p.one.push();
    p.two.pull();
    let studio = team(&p.world, &p.sam, &[&p.ada]);
    let (_line, heard) = line(&p.ada);
    assert_eq!(heard.recv_timeout(Duration::from_secs(10)), Ok(Heard::Open));
    p.sam.cloud().move_project(&p.one.link(), &studio).unwrap();
    assert!(all(&heard).contains(&Heard::Workspace(studio.to_string())));
    for desk in [&p.one, &p.two] {
        assert_ne!(desk.history().sidecar().unwrap().workspace.as_deref(), Some(studio.as_str()));
        desk.state();
        assert_eq!(desk.history().sidecar().unwrap().workspace.as_deref(), Some(studio.as_str()));
    }
    p.two.edit(|project| layers(project)[0]["name"] = json!("Ada's"));
    p.two.push();
    p.one.pull();
    assert_eq!(layers(&mut p.one.project())[0]["name"], json!("Ada's"));
    // What one says it looks like is there for whoever hasn't got it.
    let jpeg = [0xff, 0xd8, 7, 0xff, 0xd9];
    p.sam.cloud().set_picture(&p.one.link(), &jpeg).unwrap();
    assert_eq!(p.ada.cloud().picture(&p.one.link()).unwrap(), jpeg);
    assert!(p.ada.cloud().project(&p.one.link()).unwrap().picture.is_some());
    // Whoever opens it there first has all of it, the clip too.
    let new = p.ada.cloud().workspace_projects(&studio, false).unwrap();
    assert_eq!(new.iter().map(|project| project.id.clone()).collect::<Vec<_>>(), [p.one.link()]);
}
