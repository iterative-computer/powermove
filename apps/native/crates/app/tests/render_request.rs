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
    // Set out from how a version keeps it: every composition apart.
    let project = pm_model::json::parse(&project.to_string()).unwrap();
    let project = pm_model::canonical::canonical_project(project);
    assert!(project.get("layers").is_none());
    let file = folder.join("Render.pmv");
    let whole = pm_cloud_client::shared::render::project_file(project, pm_model::Value::Object(Default::default()));
    fs::write(&file, whole).unwrap();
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
/// Sets the same out with `more` done to its file.
fn set_out_with(folder: &Path, more: impl FnOnce(&mut Value)) {
    set_out(folder, "main", EFFECT);
    let file = folder.join("Render.pmv");
    let mut whole = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    more(&mut whole);
    fs::write(file, whole.to_string()).unwrap();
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

#[test]
fn a_request_with_footage_that_isnt_here_fails_by_name() {
    let clip = json!({
        "id": "l", "name": "Shot", "type": "video", "from": 0, "dur": 1, "parent": null, "p": {},
        "fx": [], "masks": [], "d": { "asset": "asset_night", "speed": 1, "trim": 0 },
    });
    let grade = json!({
        "id": "lut", "type": "applyColorLut", "on": true, "p": {},
        "inputs": { "lut": { "kind": "asset", "assetId": "asset_look" } },
    });
    let assets = json!({
        // Neither has a hash: they were never read whole where they were added.
        "asset_night": { "id": "asset_night", "name": "Night.mov", "kind": "video" },
        "asset_look": { "id": "asset_look", "name": "Look.cube", "kind": "lut" },
    });
    let nested = json!({ "id": "in", "name": "In", "w": 320, "h": 180, "fps": 30, "dur": 1, "layers": [clip] });
    let within = json!({
        "id": "p", "name": "In", "type": "precomp", "from": 0, "dur": 1, "parent": null, "p": {},
        "fx": [], "masks": [], "d": { "comp": "in" },
    });
    let cases: [(&str, Option<&str>, &dyn Fn(&mut Value)); 4] = [
        ("a clip", Some("Night.mov"), &|project| project["layers"][0] = clip.clone()),
        ("a clip in a composition", Some("Night.mov"), &|project| {
            project["comps"]["in"] = nested.clone();
            project["layers"][0] = within.clone();
        }),
        ("an effect", Some("Look.cube"), &|project| project["layers"][0]["fx"][0] = grade.clone()),
        // What it has but doesn't draw stands in nobody's way.
        ("nothing", None, &|project| project["comps"]["in"] = nested.clone()),
    ];
    for (what, name, change) in cases {
        let folder = tempfile::tempdir().unwrap();
        set_out_with(folder.path(), |whole| {
            whole["proj"]["assets"] = assets.clone();
            change(&mut whole["proj"]);
        });
        let said = draw(folder.path());
        match name {
            Some(name) => {
                let failed = &said.last().unwrap()["failed"];
                assert_eq!(failed[0], "files_missing", "{what}: {said:?}");
                assert!(failed[1].as_str().unwrap().contains(name), "{what}: {said:?}");
                assert!(!folder.path().join("Reel.mp4").exists(), "{what}");
            }
            None => assert_eq!(said.last(), Some(&json!("done")), "{what}: {said:?}"),
        }
    }
}

#[test]
fn a_request_set_in_another_version_of_apples_font_or_one_that_isnt_here_says_so() {
    let title = |font: &str| json!({
        "id": "t", "name": "Title", "type": "text", "from": 0, "dur": 1, "parent": null, "p": {},
        "fx": [], "masks": [], "d": { "text": "Reel", "font": font, "weight": 400, "size": 40, "color": "#ffffff" },
    });
    let other = json!({ "system": { "version": "1.0", "fingerprint": "another" } });
    let (here, another, nobody) = if cfg!(target_os = "macos") {
        ("Helvetica", "another version", "isn’t on this Mac")
    } else {
        ("Inter", "a different version", "isn’t on this computer")
    };
    for (font, lock, says) in [
        (here, json!({}), None),
        (here, json!({ here: { "400": other } }), Some(another)),
        ("Nobody Has This", json!({}), Some(nobody)),
    ] {
        let folder = tempfile::tempdir().unwrap();
        set_out_with(folder.path(), |whole| {
            whole["proj"]["layers"][0] = title(font);
            whole["fonts"] = json!({ "fonts": lock });
        });
        let said = draw(folder.path());
        match says {
            Some(says) => {
                let failed = &said.last().unwrap()["failed"];
                assert_eq!(failed[0], "fonts_missing", "{font}: {said:?}");
                assert!(failed[1].as_str().unwrap().contains(says), "{font}: {said:?}");
            }
            None => assert_eq!(said.last(), Some(&json!("done")), "{font}: {said:?}"),
        }
    }
}
