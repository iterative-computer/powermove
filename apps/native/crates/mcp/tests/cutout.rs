//! pm.media.cutout through run_script: which seconds of the media are cut
//! out, and where the cutout and what goes behind it land.
use pm_kernel::{MediaCommand, Origin};
use pm_mcp::media_tools::Stop;
use pm_mcp::services::{Cutout, FrozenProject, ImportedMedia, MediaImport, MediaImporter, MediaRequest};
use pm_mcp::{Automation, CaptureRequest, EngineHook, Error, McpSession, Result};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

/// Writes the movie it is asked for and says which seconds it was asked for.
#[derive(Default)]
struct Scissors(Mutex<Vec<(f64, f64, String)>>);
impl EngineHook for Scissors {
    fn capture(&self, _: &CaptureRequest) -> Result<Value> {
        Err(Error::unavailable("no pictures here"))
    }
    fn cut_out(
        &self,
        request: &MediaRequest,
        (folder, name): (&Path, &str),
        (from, to): (f64, f64),
        subject: &str,
        progress: &dyn Fn(f64),
        _: &Stop,
    ) -> Result<Cutout> {
        let asset = request.asset.as_ref().unwrap();
        let path = folder.join(format!("{name}.{}", if asset["kind"] == "image" { "png" } else { "mov" }));
        std::fs::write(&path, "movie").unwrap();
        progress(1.);
        self.0.lock().unwrap().push((from, to, subject.into()));
        Ok(Cutout { path, person: true, coverage: 0.25, frames: 60, source: asset.clone() })
    }
}
/// The cutout is in the project already: importing it finds it.
struct Shelf;
impl MediaImporter for Shelf {
    fn import(&self, r: &MediaImport) -> Result<ImportedMedia> {
        let name = r.path.file_name().unwrap().to_str().unwrap();
        assert!(["talk cutout.mov", "photo cutout.png"].contains(&name), "{name}");
        assert_eq!(std::fs::read(&r.path).unwrap(), b"movie");
        // Read as the media it was cut out of.
        let source = r.cut_out_of.as_ref().unwrap();
        assert_eq!(name.split(' ').next().unwrap(), source["id"].as_str().unwrap());
        let FrozenProject { revision, .. } = r.frozen;
        Ok(ImportedMedia {
            status: "already_available",
            asset: "talk-cutout".into(),
            name: "talk cutout.mov".into(),
            kind: "video".into(),
            width: Some(1280.),
            height: Some(720.),
            duration: Some(300.),
            has_audio: false,
            fingerprint: "print".into(),
            revision,
            note: None,
            layer: None,
            svg_report: None,
        })
    }
}

fn ok(v: Value) -> Value {
    assert_eq!(v["isError"], false, "{v}");
    v
}

#[test]
fn a_title_goes_behind_the_speaker() {
    let root = std::env::temp_dir().join(pm_kernel::new_id("mcp-cutout"));
    let mut host = Automation::new(root.clone(), root.join("exports")).unwrap();
    let id: String = host
        .create_project(&json!({"name":"Synthetic cutout","width":1920,"height":1080,"duration":20}))
        .unwrap()["projectId"]
        .as_str()
        .unwrap()
        .into();
    let asset = |id: &str| {
        let record = json!({"id":id,"name":format!("{id}.mp4"),"kind":"video","dur":300,"w":1280,"h":720,"persisted":true,
            "sourcePath":format!("/synthetic/{id}.mp4"),"fingerprint":id});
        MediaCommand::AddAsset { asset_id: id.into(), asset: pm_model::json::parse(&record.to_string()).unwrap() }.into()
    };
    let record = json!({"id":"photo","name":"photo.heic","kind":"image","w":800,"h":600,"persisted":true,
        "sourcePath":"/synthetic/photo.heic","fingerprint":"photo"});
    let photo = MediaCommand::AddAsset { asset_id: "photo".into(), asset: pm_model::json::parse(&record.to_string()).unwrap() }.into();
    let r = host.revision(&id).unwrap();
    host.apply_commands(&id, vec![asset("talk"), asset("talk-cutout"), photo], "Synthetic fixture", Origin::Mcp, r, 1).unwrap();
    let scissors = Arc::new(Scissors::default());
    host.engine = Some(scissors.clone());
    host.media_importer = Some(Arc::new(Shelf));
    let host = Arc::new(Mutex::new(host));
    let mut s = McpSession::new(host.clone());
    ok(s.call("start_session", json!({"prompt":"Synthetic cutout"})));
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"add_layer","id":"clip","layerType":"video","name":"Talk","from":2,"duration":10,
         "content":{"asset":"talk","trim":30,"speed":2,"embeddedAudio":true}},
        {"type":"add_layer","id":"title","layerType":"text","name":"Title","from":4,"duration":3,"content":{"text":"BIG"}}]})));
    let out = ok(s.call("run_script", json!({"script":r#"
        return await pm.media.cutout("clip" as LayerId, { behind: "title" as LayerId });
    "#})));
    let reply: Value = serde_json::from_str(out["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(reply["ok"], true, "{reply}");
    let made = &reply["value"];
    assert_eq!((&made["subject"], &made["start"], &made["end"]), (&json!("person"), &json!(4), &json!(7)), "{made}");

    // The clip plays its media at double speed: 34–40 s of it, and a little around.
    let asked = scissors.0.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    assert!((asked[0].0 - 33.9).abs() < 1e-6 && (asked[0].1 - 40.1).abs() < 1e-6, "{asked:?}");
    assert_eq!(asked[0].2, "auto");

    let doc = host.lock().unwrap().read_document(&id).unwrap();
    let layers = doc["layers"].as_array().unwrap();
    let order: Vec<_> = layers.iter().map(|l| l["id"].as_str().unwrap()).collect();
    assert_eq!(order, [made["layer"].as_str().unwrap(), "title", "clip"]);
    let cutout = &layers[0];
    assert_eq!((&cutout["name"], &cutout["d"]["asset"]), (&json!("Talk cutout"), &json!("talk-cutout")));
    let number = |v: &Value| v["v"].as_f64().or(v.as_f64()).unwrap();
    assert_eq!([&cutout["from"], &cutout["dur"], &cutout["d"]["trim"], &cutout["d"]["speed"]].map(number), [4., 3., 34., 2.]);

    // A still has no seconds to choose: the whole picture is cut out.
    ok(s.call("apply_commands", json!({"commands":[
        {"type":"add_layer","id":"still","layerType":"image","name":"Photo","from":0,"duration":5,"content":{"asset":"photo"}}]})));
    let out = ok(s.call("run_script", json!({"script":r#"
        return await pm.media.cutout("still" as LayerId);
    "#})));
    let reply: Value = serde_json::from_str(out["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(scissors.0.lock().unwrap()[1].0, 0.);
    let doc = host.lock().unwrap().read_document(&id).unwrap();
    let names: Vec<_> = doc["layers"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap()).collect();
    let at = names.iter().position(|n| *n == "Photo cutout").unwrap();
    assert_eq!(names[at + 1], "Photo", "{names:?}");

    // A title is neither.
    let out = s.call("run_script", json!({"script":r#"return await pm.media.cutout("title" as LayerId);"#}));
    assert!(out.to_string().contains("is not a video or an image"), "{out}");
    let _ = std::fs::remove_dir_all(root);
}
