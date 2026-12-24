//! Someone else's render request, drawn by a second copy of the app's own
//! executable whose profile is the folder it was set out in.
use pm_ext_history::{History, registry::Registry};
use serde_json::{Value, json};
use std::{fs, path::Path, process::{Command, Stdio}};

const EFFECT: &str = "export default function(api){api.effects.register({id:'probe.fx',label:'Probe',group:'Test',params:[],frag:'o=src(v_uv)*0.5;'})}";

/// Sets out a one-second project whose one layer wears the effect of its own
/// extension, as `pm_cloud_client::shared::render` does. `source`: that one's.
fn set_out(folder: &Path, comp: &str, source: &str) {
    let probe = json!({
        "id": "probe", "name": "Probe", "version": "1.0.0", "apiVersion": 3,
        "entry": "index.ts", "contributes": ["effects"],
    });
    let held = History::new(folder).lock().unwrap();
    let copy = Registry::change(folder, &held, |r| r.put_copy("reel", "ext_6f052594-8f27-4399-96b4-446f4243feca", "probe", None)).unwrap();
    fs::create_dir_all(&copy).unwrap();
    fs::write(copy.join("manifest.json"), probe.to_string()).unwrap();
    fs::write(copy.join("index.ts"), source).unwrap();
    let uses = [("ext_6f052594-8f27-4399-96b4-446f4243feca".to_owned(), "probe".to_owned())].into();
    Registry::change(folder, &held, |r| r.set_uses("reel", uses)).unwrap();
    drop(held);

    let layer = json!({
        "id": "a", "name": "a", "type": "solid", "from": 0, "dur": 1, "parent": null, "p": {},
        "fx": [{ "id": "fx", "type": "probe.fx", "on": true, "p": {} }], "masks": [],
        "d": { "color": "#ff0000" },
    });
    let project = json!({
        "id": "reel", "name": "Reel", "compId": "main", "compName": "Main", "w": 320, "h": 180,
        "fps": 30, "dur": 1, "bg": "#000000", "layers": [layer], "assets": {}, "comps": {},
    });
    let file = folder.join("Render.pmv");
    fs::write(&file, json!({ "proj": project, "fonts": {} }).to_string()).unwrap();
    let settings = json!({
        "format": { "kind": "h264" }, "alpha": "none", "quality": "high",
        "size": { "width": 320, "height": 180 }, "frameRate": { "num": 30, "den": 1 },
        "range": { "start": 0, "end": 705_600_000 }, "audio": true, "motionBlur": true,
        "color": { "kind": "rec709Broadcast" }, "precision": "float16", "dither": true,
        "draftFromProxies": false, "delivery": { "hideCaptions": false, "withoutDolbyVision": false },
    });
    let order = json!({
        "file": file, "comp": comp, "settings": settings, "store": [], "video": folder.join("Reel.mp4"),
    });
    fs::write(folder.join("order.json"), order.to_string()).unwrap();
}
/// Everything the copy said, one value a line.
fn draw(folder: &Path) -> Vec<Value> {
    let mut copy = Command::new(env!("CARGO_BIN_EXE_powermove-native"))
        .args(["--draw-request", "--profile"])
        .arg(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // It ends when its input does.
    let _input = copy.stdin.take();
    let said = copy.wait_with_output().unwrap();
    let said = String::from_utf8(said.stdout).unwrap();
    said.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

#[test]
fn a_request_is_drawn_with_its_own_extensions_or_says_why_not() {
    let folder = tempfile::tempdir().unwrap();
    set_out(folder.path(), "main", EFFECT);
    let said = draw(folder.path());
    assert_eq!(said.last(), Some(&json!("done")), "{said:?}");
    assert!(said.iter().any(|line| line["drawn"].is_number()), "{said:?}");
    assert!(fs::metadata(folder.path().join("Reel.mp4")).unwrap().len() > 1000);

    let folder = tempfile::tempdir().unwrap();
    set_out(folder.path(), "nowhere", EFFECT);
    let said = draw(folder.path());
    assert_eq!(said.last().unwrap()["failed"][0], "failed", "{said:?}");

    // Without its extension it isn't the picture that was asked for.
    let folder = tempfile::tempdir().unwrap();
    set_out(folder.path(), "main", "throw new Error('no');");
    let said = draw(folder.path());
    assert!(said.last().unwrap()["failed"].is_array(), "{said:?}");
    assert!(!folder.path().join("Reel.mp4").exists());
}
