use pm_mcp::{Automation, McpSession, catalog};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
struct Fixture {
    root: PathBuf,
    host: Arc<Mutex<Automation>>,
    id: String,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(pm_kernel::new_id("pm-scene3d-mcp"));
        let mut host = Automation::new(root.clone(), root.join("exports")).unwrap();
        let id = host
            .create_project(&json!({"name":"Studio fixture","duration":10}))
            .unwrap()["projectId"]
            .as_str()
            .unwrap()
            .into();
        Self {
            root,
            host: Arc::new(Mutex::new(host)),
            id,
        }
    }
    fn session(&self) -> McpSession {
        let mut s = McpSession::new(self.host.clone());
        ok(s.call("start_session", json!({"prompt":"Synthetic 3D contract"})));
        s
    }
    fn read(&self) -> Value {
        self.host.lock().unwrap().read_document(&self.id).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn ok(v: Value) -> Value {
    assert_eq!(v["isError"], false, "{v}");
    serde_json::from_str(v["content"][0]["text"].as_str().unwrap()).unwrap()
}
fn error(s: &mut McpSession, args: Value) -> Value {
    let error = s.dispatch("edit_3d", &args).unwrap_err();
    assert_eq!(
        pm_mcp::failure(error.clone())["content"][0]["text"],
        error.message
    );
    serde_json::to_value(error).unwrap()
}
#[test]
fn only_pinned_native_overlays_change_the_frozen_catalog() {
    use pm_environment::words::local;
    let original: Value =
        serde_json::from_str(&local(include_str!("../fixtures/catalog-main-c7f46a056.json"))).unwrap();
    let source: Value =
        serde_json::from_str(&local(include_str!("../fixtures/studio3d-native-catalog.json"))).unwrap();
    let projects: Value =
        serde_json::from_str(&local(include_str!("../fixtures/project-native-catalog.json"))).unwrap();
    let speed: Value =
        serde_json::from_str(&local(include_str!("../fixtures/mcp-speed-catalog.json"))).unwrap();
    let extensions: Value =
        serde_json::from_str(&local(include_str!("../fixtures/extension-session-native-catalog.json")))
            .unwrap();
    let viewer: Value =
        serde_json::from_str(&local(include_str!("../fixtures/viewer-handles-native-catalog.json")))
            .unwrap();
    assert_eq!(catalog::tools().len(), 67);
    for tool in catalog::tools() {
        let name = tool["name"].as_str().unwrap();
        // The composition tools add only an optional `compositionId`
        // (9a88988d2); every other field is compared without it.
        let mut tool = tool.clone();
        let target = tool["inputSchema"]["properties"]
            .as_object_mut()
            .and_then(|p| p.remove("compositionId"));
        let composition = catalog::COMPOSITION_TOOLS.contains(&name);
        assert_eq!(target.is_some(), composition, "{name}");
        if target.is_some() {
            let required = tool["inputSchema"]["required"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            assert!(!required.contains(&Value::from("compositionId")), "{name}");
        }
        if name == "get_project_state" {
            let prefix = "Honor the project memory index (goal, rules, open items and latest decisions); use project_memory for details. ";
            tool["description"] = json!(format!("{prefix}{}", tool["description"].as_str().unwrap()));
        }
        if name == "edit_layer_strips" {
            tool["description"] = json!(tool["description"].as_str().unwrap().replace(
                "To unlock a layer, first send a state patch containing only locked: false.",
                "Locks and protected hand edits are respected; locked layers must be unlocked in the editor.",
            ));
        }
        if name == "set_panel_layout" {
            // Saved panel arrangements are layouts now; no other word differs.
            let mut text = tool["description"].as_str().unwrap().to_owned();
            for (now, frozen) in [
                ("NEW named Powermove layout", "NEW named Powermove workspace"),
                ("previous layouts", "previous workspaces"),
            ] {
                assert_eq!(text.matches(now).count(), 1, "{now}");
                text = text.replace(now, frozen);
            }
            tool["description"] = json!(text);
        }
        if name == "apply_commands" {
            // The composition commands' note, after the frozen description.
            let text = tool["description"].as_str().unwrap();
            let (frozen, _) = text.split_once(" add_composition {id?").expect("composition commands");
            tool["description"] = json!(frozen);
        }
        if name == "computer_use_panel" {
            let text = tool["description"].as_str().unwrap();
            let (frozen, _) = text.split_once("\n\npanelId \"toolbar\"").expect("the toolbar note");
            tool["description"] = json!(frozen);
            let actions = tool["inputSchema"]["properties"]["action"]["enum"].as_array_mut().unwrap();
            assert_eq!(actions.remove(1), "doubleClick");
        }
        // Inputs added since, and only those.
        let added: &[&str] = match name {
            "get_project_state" => &["comments"],
            "generate_captions" => &["maxWords", "replace", "fromEdit", "into"],
            "sample_media_frames" => {
                &["compare", "faces", "insets", "layout", "luma", "structure", "path", "measure"]
            }
            "render_frames" => &["measure"],
            "probe_media" | "media_contact_sheet" => &["path"],
            "media_waveform" => &["path", "spans", "beats", "align"],
            "export_video" => &["stems", "bitrateKbps", "targetMegabytes", "at", "start", "end", "layers"],
            "export_captions" => &["sentences", "translate", "rules", "path", "replace", "returnCues"],
            _ => &[],
        };
        for key in added {
            let properties = tool["inputSchema"]["properties"].as_object_mut().unwrap();
            assert!(properties.remove(*key).is_some(), "{name}.{key}");
        }
        // Choices added to an input keep every frozen one.
        let widened = match name {
            "generate_captions" => Some(("style", &original)),
            "export_video" => Some(("format", &source)),
            _ => None,
        };
        if let Some((key, frozen)) = widened {
            let frozen = frozen["tools"].as_array().unwrap().iter().find(|t| t["name"] == name).unwrap();
            let frozen = &frozen["inputSchema"]["properties"][key];
            let served = &mut tool["inputSchema"]["properties"][key];
            for choice in frozen["enum"].as_array().unwrap() {
                assert!(served["enum"].as_array().unwrap().contains(choice), "{name}.{key}: {choice}");
            }
            *served = frozen.clone();
        }
        if name == "render_frames" {
            assert_eq!(tool["inputSchema"]["properties"]["width"]["maximum"], json!(8192));
            tool["inputSchema"]["properties"]["width"]["maximum"] = json!(1280);
        }
        let overlay = &speed["overlays"][name];
        if let Some(note) = overlay["note"].as_str() {
            let base = tool["description"].as_str().unwrap()
                .strip_prefix(&format!("{note}\n\n")).unwrap();
            tool["description"] = json!(base);
        }
        if let Some(properties) = overlay["properties"].as_object() {
            let required = tool["inputSchema"]["required"].as_array().cloned().unwrap_or_default();
            for (key, schema) in properties {
                assert_eq!(
                    tool["inputSchema"]["properties"].as_object_mut().unwrap().remove(key).as_ref(),
                    Some(schema), "{name}.{key}"
                );
                // A frozen input that gained choices keeps every one it had.
                let frozen = original["tools"].as_array().unwrap().iter()
                    .find(|t| t["name"] == name)
                    .and_then(|t| t["inputSchema"]["properties"].get(key))
                    .filter(|_| (name, key.as_str()) == ("edit_video", "operation"));
                if let Some(frozen) = frozen {
                    for choice in frozen["enum"].as_array().unwrap() {
                        assert!(schema["enum"].as_array().unwrap().contains(choice), "{name}.{key}: {choice}");
                    }
                    tool["inputSchema"]["properties"][key] = frozen.clone();
                    continue;
                }
                assert!(!required.contains(&json!(key)), "{name}.{key}");
            }
        }
        let tool = &tool;
        if ["edit_3d", "get_3d_scene", "export_video"].contains(&name) {
            assert_eq!(
                tool,
                source["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|t| t["name"] == name)
                    .unwrap()
            );
        } else if let Some(project) = projects["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
        {
            assert_eq!(tool, project);
        } else if let Some(extension) = extensions["tools"]
            .as_array()
            .unwrap()
            .iter()
            .chain(viewer["tools"].as_array().unwrap())
            .find(|t| t["name"] == name)
        {
            assert_eq!(tool, extension);
        } else if ["import_media", "import_media_to_timeline", "replace_media"].contains(&name) {
            // The media importer takes an image sequence (additive).
            let media: Value =
                serde_json::from_str(&local(include_str!("../fixtures/media-native-catalog.json"))).unwrap();
            assert_eq!(
                tool,
                media["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|t| t["name"] == name)
                    .unwrap()
            );
        } else if name == "validate_effect" {
            let effects: Value = serde_json::from_str(include_str!(
                "../fixtures/viewer-handles-native-catalog.json"
            ))
            .unwrap();
            assert_eq!(tool, &effects["tools"][0]);
        } else {
            assert_eq!(
                tool,
                original["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|t| t["name"] == name)
                    .unwrap()
            );
        }
    }
}

#[test]
fn export_quality_is_a_separate_validated_job_option() {
    let args = json!({"studioQuality":{"maxSamples":512}});
    catalog::validate("export_video", &args).unwrap();
    assert_eq!(
        pm_mcp::services::VideoOptions::parse(&args)
            .unwrap()
            .studio_quality,
        Some(args["studioQuality"].clone())
    );
    for quality in [
        json!("unknown"),
        json!("draft"),
        json!({"preset":"draft"}),
        json!({"maxSamples":4097}),
        json!({"denoise":7}),
        json!({"unknown":true}),
        json!({"noiseThreshold":-0.1}),
    ] {
        assert!(catalog::validate("export_video", &json!({"studioQuality":quality})).is_err());
    }
}
#[test]
fn create_read_material_and_ordinary_animation_are_drivable_by_id() {
    let f = Fixture::new();
    let mut s = f.session();
    let r=ok(s.call("edit_3d",json!({"operation":"add_object","id":"model","object":{"source":{"primitive":"roundedBox"}}})));
    assert_eq!(r["result"]["id"], "model");
    ok(s.call("edit_3d",json!({"operation":"apply_material","target":"model","preset":"glass","p":{"dispersion":0.2}})));
    ok(s.call("apply_commands",json!({"commands":[{"type":"set_property","target":"model","path":"m.clearcoat","value":0.5}]})));
    let read = ok(s.call("get_3d_scene", json!({"target":"model"})));
    assert_eq!(
        read["scene"]["objects"][0]["material"]["p"]["transmission"]["v"],
        1
    );
    assert_eq!(
        read["scene"]["objects"][0]["material"]["p"]["clearcoat"]["v"],
        0.5
    );
    assert!(
        read["channels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["layerId"] == "model" && c["path"] == "m.dispersion")
    );
}
#[test]
fn invalid_edit_rolls_back_every_channel() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call("edit_3d", json!({"operation":"add_camera","id":"camera"})));
    let before = f.read();
    error(
        &mut s,
        json!({"operation":"set_camera","target":"camera","patch":{"p":{"x":30,"near":500,"far":1}}}),
    );
    assert_eq!(f.read(), before);
}
#[test]
fn studio_geometry_ops_and_rollback_are_real_kernel_edits() {
    let f = Fixture::new();
    let before = f.read();
    let mut s = f.session();
    ok(s.call("edit_3d", json!({"operation":"add_object","id":"model"})));
    ok(s.call(
        "edit_3d",
        json!({"operation":"drop_to_floor","target":"model"}),
    ));
    ok(s.call("edit_3d", json!({"operation":"auto_studio"})));
    assert_eq!(f.read()["layers"].as_array().unwrap().len(), 5);
    ok(s.call("edit_3d", json!({"operation":"shot","shot":"push_in"})));
    ok(s.call("rollback_changes", json!({})));
    let mut after = f.read();
    let mut expected = before;
    after.as_object_mut().unwrap().remove("revision");
    expected.as_object_mut().unwrap().remove("revision");
    assert_eq!(after, expected);
}
#[test]
fn stale_session_cannot_apply_3d_commands() {
    let f = Fixture::new();
    let mut first = f.session();
    let mut second = f.session();
    ok(first.call("edit_3d", json!({"operation":"add_object","id":"model"})));
    let e = error(&mut second, json!({"operation":"add_light","id":"light"}));
    assert_eq!(e["code"], "revision_conflict");
    assert_eq!(f.read()["layers"].as_array().unwrap().len(), 1);
}
#[test]
fn headless_light_and_camera_content_is_inspectable() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call(
        "edit_3d",
        json!({"operation":"add_light","id":"key","light":{"type":"area"}}),
    ));
    ok(s.call("edit_3d",json!({"operation":"add_camera","id":"camera","camera":{"camera":{"p":{"fStop":2.8,"focusDistance":5}},"environment":{"samples":256}}})));
    let read = ok(s.call("get_3d_scene", json!({})));
    assert_eq!(read["layers"][0]["name"], "Camera");
    assert_eq!(read["layers"][1]["name"], "Softbox");
    assert_eq!(read["scene"]["lights"][0]["p"]["width"]["v"], 2);
    assert_eq!(read["scene"]["camera"]["p"]["fStop"]["v"], 2.8);
    assert_eq!(read["scene"]["environment"]["samples"], 256);
}
#[test]
fn unloaded_imported_geometry_is_a_visible_failure() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call(
        "edit_3d",
        json!({"operation":"add_object","id":"model","object":{"source":{"assetId":"offline"}}}),
    ));
    let before = f.read();
    let e = error(
        &mut s,
        json!({"operation":"drop_to_floor","target":"model"}),
    );
    assert!(e["message"].as_str().unwrap().contains("not loaded"));
    assert_eq!(f.read(), before);
}

struct GeometryEngine { path: PathBuf }
impl pm_mcp::EngineHook for GeometryEngine {
    fn capture(&self, _: &pm_mcp::CaptureRequest) -> pm_mcp::Result<Value> {
        Err(pm_mcp::Error::unavailable("no renderer needed for geometry commands"))
    }
    fn scene3d_assets(&self, _: &pm_mcp::services::FrozenProject) -> pm_mcp::Result<Arc<dyn pm_scene3d::geometry::AssetGeometry>> {
        Ok(Arc::new(pm_scene3d::geometry::FileAssets::new([("asset".into(), self.path.clone())].into())))
    }
}
#[test]
fn headless_auto_studio_and_floor_tools_load_imported_geometry() {
    let f = Fixture::new();
    let path = f.root.join("original.bin");
    std::fs::write(&path, pm_scene3d::import::triangle_glb(&[[0.,0.,0.],[2.,0.,0.],[0.,4.,0.]], &[0,1,2])).unwrap();
    {
        let mut host = f.host.lock().unwrap();
        let revision = host.revision(&f.id).unwrap();
        host.apply_commands(&f.id, vec![pm_kernel::MediaCommand::AddAsset {
            asset_id:"asset".into(), asset:pm_scene3d::to_model(&json!({"id":"asset","kind":"model","name":"triangle.glb","format":"glb"})),
        }.into()], "Synthetic model", pm_kernel::Origin::Mcp, revision, 1).unwrap();
        host.engine = Some(Arc::new(GeometryEngine { path }));
    }
    let mut session = f.session();
    ok(session.call("edit_3d", json!({"operation":"add_object","id":"model","object":{"source":{"assetId":"asset"}}})));
    ok(session.call("edit_3d", json!({"operation":"auto_studio","target":"model"})));
    ok(session.call("edit_3d", json!({"operation":"drop_to_floor","target":"model"})));
    let scene = ok(session.call("get_3d_scene", json!({})));
    assert!(scene["scene"]["objects"][0]["p"]["y"]["v"].as_f64().unwrap() > 0.);
    assert_eq!(scene["scene"]["lights"].as_array().unwrap().len(), 3);
}

#[test]
fn real_world_import_preserves_relative_glb_size_and_shared_source_origin() {
    let f = Fixture::new();
    let mut paths = std::collections::HashMap::new();
    let mut commands = vec![];
    for (id, points) in [
        ("large", [[0.,0.,0.],[0.2,0.,0.],[0.,0.4,0.]]),
        ("small", [[0.3,0.,0.],[0.4,0.,0.],[0.3,0.2,0.]]),
    ] {
        let path = f.root.join(format!("{id}.bin"));
        std::fs::write(&path, pm_scene3d::import::triangle_glb(&points, &[0,1,2])).unwrap();
        paths.insert(id.into(), path);
        commands.push(pm_kernel::MediaCommand::AddAsset {
            asset_id:id.into(), asset:pm_scene3d::to_model(&json!({"id":id,"kind":"model","name":format!("{id}.glb"),"format":"glb"})),
        }.into());
    }
    {
        let mut host = f.host.lock().unwrap();
        let revision = host.revision(&f.id).unwrap();
        host.apply_commands(&f.id, commands, "Synthetic product parts", pm_kernel::Origin::Mcp, revision, 1).unwrap();
        host.scene3d_assets = Some(Arc::new(pm_scene3d::geometry::FileAssets::new(paths)));
    }
    let mut session = f.session();
    ok(session.call("edit_3d", json!({"operation":"set_world","world":{"mode":"none","p":{"metersPerUnit":0.01}}})));
    for source in ["large", "small"] {
        for keep in [false, true] {
            ok(session.call("edit_3d", json!({"operation":"add_object","id":format!("{source}-{keep}"),"object":{"source":{"assetId":source}},"keepRealWorldScale":keep})));
        }
    }
    let read = ok(session.call("get_3d_scene", json!({})));
    let objects = read["scene"]["objects"].as_array().unwrap();
    let property = |id: &str, key: &str| objects.iter().find(|o| o["id"] == id).unwrap()["p"][key]["v"].as_f64().unwrap();
    assert_eq!(property("large-false", "sx"), 1.);
    assert_eq!(property("small-false", "sx"), 1.);
    assert!((property("large-true", "sx") / property("small-true", "sx") - 2.).abs() < 1e-6);
    for (id, key, value) in [("large-true","x",10.),("large-true","y",20.),("small-true","x",35.),("small-true","y",10.)] {
        assert!((property(id,key)-value).abs() < 1e-5, "{id} {key}");
    }
    // Ambiguous transforms and unsupported combinations fail atomically.
    let before = f.read();
    for args in [
        json!({"operation":"add_object","object":{"source":{"assetId":"large"},"p":{"sx":2}},"keepRealWorldScale":true}),
        json!({"operation":"add_object","object":{"source":{"primitive":"box"}},"keepRealWorldScale":true}),
        json!({"operation":"auto_studio","keepRealWorldScale":true}),
    ] { assert!(session.dispatch("edit_3d", &args).is_err()); }
    assert_eq!(f.read(), before);
}

#[test]
fn object_scale_factors_and_percent_keyframes_evaluate_identically() {
    let f = Fixture::new();
    let mut session = f.session();
    ok(session.call("edit_3d", json!({"operation":"add_object","id":"model","object":{"source":{"primitive":"box"},"p":{"sx":1.188}}})));
    let factor = ok(session.call("get_3d_scene", json!({"target":"model"})))["scene"]["objects"][0]["p"]["sx"]["v"].as_f64().unwrap();
    ok(session.call("apply_commands", json!({"commands":[{"type":"replace_keyframes","target":"model","path":"scale.x","keyframes":[{"time":0,"value":118.8},{"time":1,"value":118.8}]}]})));
    let keyed = ok(session.call("get_3d_scene", json!({"target":"model"})))["scene"]["objects"][0]["p"]["sx"]["v"].as_f64().unwrap();
    assert!((factor - 1.188).abs() < 1e-12);
    assert!((keyed - factor).abs() < 1e-12);
    let before = f.read();
    for p in [json!({"sx":"118.8%"}), json!({"scale.x":118.8})] {
        assert!(session.dispatch("edit_3d", &json!({"operation":"update_object","target":"model","patch":{"p":p}})).is_err());
    }
    assert_eq!(f.read(), before);
}

#[test]
fn highlight_command_clears_the_floor_and_rejects_impossible_placements_atomically() {
    let f = Fixture::new();
    let mut session = f.session();
    ok(session.call("edit_3d", json!({"operation":"add_camera","camera":{"camera":{"p":{"x":0,"y":4,"z":6}},"environment":{"shadowCatcher":true}}})));
    let id = ok(session.call("edit_3d", json!({"operation":"light_highlight","at":[0,1,0],"normal":[0,0,1]})))["result"]["id"].clone();
    let scene = ok(session.call("get_3d_scene", json!({})));
    let light = scene["scene"]["lights"].as_array().unwrap().iter().find(|l| l["id"] == id).unwrap();
    assert!(light["p"]["y"]["v"].as_f64().unwrap() - light["p"]["height"]["v"].as_f64().unwrap()/2. > 0.);
    let before = f.read();
    assert!(session.dispatch("edit_3d", &json!({"operation":"light_highlight","at":[0,0,0],"normal":[0,0,1]})).is_err());
    assert_eq!(f.read(), before);
}

#[test]
fn environment_and_quality_ops_reach_the_kernel_and_readback() {
    let fixture = Fixture::new();
    let mut session = fixture.session();
    ok(session.call(
        "edit_3d",
        json!({"operation":"set_world","id":"world","world":{"p":{"elevation":8}}}),
    ));
    ok(session.call(
        "edit_3d",
        json!({"operation":"add_fog","id":"mist","fog":{"p":{"density":0.03}}}),
    ));
    ok(session.call(
        "edit_3d",
        json!({"operation":"set_render_quality","patch":{"maxSamples":256}}),
    ));
    let result = ok(session.call("get_3d_scene", json!({})));
    assert_eq!(result["scene"]["studioQuality"]["maxSamples"], 256);
    assert!(
        result["channels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["path"] == "world.elevation" && c["value"] == 8)
    );
    assert!(
        result["channels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["path"] == "fog.density")
    );
    let before = fixture.read();
    assert!(
        session.call(
            "edit_3d",
            json!({"operation":"set_world","patch":{"source":{"layerId":"world"}}})
        )["isError"]
            == true
    );
    assert_eq!(fixture.read(), before);
}
#[test]
fn sparse_material_commands_and_channels_are_agent_reachable() {
    let fixture = Fixture::new();
    let mut s = fixture.session();
    ok(s.call(
        "edit_3d",
        json!({"operation":"add_object","id":"model","object":{"source":{"primitive":"box"}}}),
    ));
    ok(s.call("edit_3d", json!({"operation":"update_object","target":"model","patch":{
        "materialProperties":{"opacity":75,"roughness":0.6,"emissionIntensity":2,"ambientResponse":25},
        "sourceMaterialProperties":{"1":{"metallic":0.3,"emissionColor":"#00FF00"}},
        "sourceMaterials":{"1":{"color":"paint"}}
    }})));
    ok(s.call("apply_commands", json!({"commands":[{"type":"set_property","target":"model","path":"mi.1.metallic","value":0.8}]})));
    let read = ok(s.call("get_3d_scene", json!({"target":"model"})));
    assert_eq!(
        read["scene"]["objects"][0]["sourceMaterials"]["1"]["color"],
        "paint"
    );
    for (path, value) in [
        ("mi.opacity", json!(75)),
        ("mi.ambientResponse", json!(25)),
        ("mi.1.metallic", json!(0.8)),
    ] {
        assert!(
            read["channels"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["path"] == path && c["value"] == value),
            "{path}: {read}"
        );
    }
}

#[test]
fn extrusion_commands_and_surface_channels_are_exposed_to_agents(){
    let f=Fixture::new();let mut s=f.session();
    ok(s.call("apply_commands",json!({"commands":[{"type":"add_layer","id":"title","layerType":"text","content":{"text":"Studio","size":60}}]})));
    ok(s.call("edit_3d",json!({"operation":"set_extrusion","target":"title","patch":{"enabled":true,"depth":25,"bevelStyle":"convex"}})));
    ok(s.call("edit_3d",json!({"operation":"set_surface_material_properties","target":"title","surface":"bevel","patch":{"metallic":0.8,"color":"#FFFFFF"}})));
    ok(s.call("edit_3d",json!({"operation":"set_surface_material_map","target":"title","materialIndex":2,"slot":"color","map":"paint"})));
    ok(s.call("apply_commands",json!({"commands":[{"type":"set_property","target":"title","path":"ms.bevel.metallic","value":0.6}]})));
    let read=ok(s.call("get_3d_scene",json!({"target":"title"})));
    assert_eq!(read["layers"][0]["role"],"extrusion");
    assert_eq!(read["scene"]["extrusions"][0]["extrusion"]["p"]["depth"]["v"],25);
    assert_eq!(read["scene"]["extrusions"][0]["extrusion"]["surfaces"]["side"]["maps"]["color"],"paint");
    assert!(read["channels"].as_array().unwrap().iter().any(|c|c["path"]=="ms.bevel.metallic" && c["value"]==0.6));
}

#[test]
fn video_render_scale_is_explicit_validated_and_defaults_to_full_size() {
    use pm_mcp::{catalog,services::VideoOptions};
    let args=serde_json::json!({"studioRenderScale":0.75});
    catalog::validate("export_video",&args).unwrap();
    assert_eq!(VideoOptions::parse(&args).unwrap().studio_render_scale,Some(0.75));
    assert_eq!(VideoOptions::parse(&serde_json::json!({})).unwrap().studio_render_scale,None);
    for value in [serde_json::json!(0),serde_json::json!(-1),serde_json::json!(1.1),serde_json::json!(true)] {
        let args=serde_json::json!({"studioRenderScale":value});
        assert!(catalog::validate("export_video",&args).is_err());
        assert!(VideoOptions::parse(&args).is_err());
    }
}

#[test]
fn a_high_export_is_asked_for_by_name_and_never_kept_in_the_project() {
    use pm_mcp::{catalog, services::VideoOptions};
    let args = json!({"studioRender": "high"});
    catalog::validate("export_video", &args).unwrap();
    let quality = VideoOptions::parse(&args).unwrap().studio_quality.unwrap();
    let standard = pm_scene3d::quality::standard();
    assert_eq!(pm_scene3d::quality::resolve(&standard, &quality).unwrap(), pm_scene3d::quality::high());
    for off in [json!({}), json!({"studioRender": "fast"})] {
        assert_eq!(VideoOptions::parse(&off).unwrap().studio_quality, None);
    }
    assert!(VideoOptions::parse(&json!({"studioRender": "high", "studioQuality": {"maxSamples": 64}})).is_err());
    let f = Fixture::new();
    let mut s = f.session();
    let reply = s.call("edit_3d", json!({"operation":"set_render_quality","preset":"high"}));
    assert!(reply["isError"] == true, "{reply}");
}

#[test]
fn light_presets_aim_and_part_materials_are_headless_commands() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call("edit_3d", json!({"operation":"add_camera","id":"camera","camera":{"p":{"x":0,"y":0,"z":5}}})));
    ok(s.call(
        "edit_3d",
        json!({"operation":"add_object","id":"model","object":{"source":{"assetId":"offline"}}}),
    ));
    // A rim strip lands behind and left of the model as the camera sees it.
    ok(s.call("edit_3d", json!({"operation":"light_preset","preset":"rim_left","temperature":3200})));
    let read = ok(s.call("get_3d_scene", json!({})));
    let light = read["scene"]["lights"].as_array().unwrap().last().unwrap().clone();
    let p = &light["p"];
    // Behind (away from the camera on +z) and to the left, sized to the model.
    assert!(p["x"]["v"].as_f64().unwrap() < -0.5 && p["z"]["v"].as_f64().unwrap() < -0.5, "{light}");
    assert!(p["height"]["v"].as_f64().unwrap() > 10. * p["width"]["v"].as_f64().unwrap());
    assert_eq!(p["color"]["v"], pm_scene3d::light_tool::kelvin_hex(3200.));
    assert!(error(&mut s, json!({"operation":"light_preset","preset":"disco"}))["message"]
        .as_str()
        .unwrap()
        .contains("preset"));
    // Aim it at a point.
    let id = read["layers"].as_array().unwrap().iter().find(|l| l["role"] == "light").unwrap()["id"].clone();
    ok(s.call("edit_3d", json!({"operation":"aim_light","target":id,"at":[0,1,0]})));
    let read = ok(s.call("get_3d_scene", json!({})));
    assert_eq!(read["scene"]["lights"].as_array().unwrap().last().unwrap()["p"]["targetY"]["v"], 1);
    // Part 3's material: sparse overrides on the model's own materials.
    ok(s.call("edit_3d", json!({"operation":"set_material_properties","target":"model","materialIndex":3,
        "patch":{"roughness":0.06,"clearcoat":0.4,"iridescence":400}})));
    let read = ok(s.call("get_3d_scene", json!({"target":"model"})));
    assert_eq!(read["scene"]["objects"][0]["useSourceMaterials"], true, "{read}");
    for (path, value) in [("mi.3.roughness", json!(0.06)), ("mi.3.clearcoat", json!(0.4)), ("mi.3.iridescence", json!(400))] {
        assert!(
            read["channels"].as_array().unwrap().iter().any(|c| c["path"] == path && c["value"] == value),
            "{path}: {read}"
        );
    }
    // A layer as the part's colour; null puts the part's own back.
    ok(s.call("apply_commands",json!({"commands":[{"type":"add_layer","id":"label","layerType":"text","content":{"text":"A","size":60}}]})));
    ok(s.call("edit_3d", json!({"operation":"set_material_map","target":"model","materialIndex":3,"slot":"color","map":{"layerId":"label"}})));
    let read = ok(s.call("get_3d_scene", json!({"target":"model"})));
    assert_eq!(read["scene"]["objects"][0]["sourceMaterials"]["3"]["color"], json!({"layerId":"label"}));
    ok(s.call("edit_3d", json!({"operation":"set_material_properties","target":"model","materialIndex":3,"patch":{"roughness":null}})));
    let read = ok(s.call("get_3d_scene", json!({"target":"model"})));
    assert!(!read["channels"].as_array().unwrap().iter().any(|c| c["path"] == "mi.3.roughness"), "{read}");
}

/// A viewer double-click's part pick, headless: get_3d_scene {pick:[x, y]}
/// names the imported part under a composition pixel and its material slot.
#[test]
fn get_3d_scene_picks_the_imported_part_under_a_pixel() {
    let f = Fixture::new();
    let path = f.root.join("camera.bin");
    // The body covers the middle of the frame; the lens sits to its right.
    std::fs::write(
        &path,
        pm_scene3d::import::quads_glb(&[
            (
                "Body",
                [[-2., -1., 0.], [0.3, -1., 0.], [0.3, 1., 0.], [-2., 1., 0.]],
            ),
            (
                "Lens",
                [[0.6, -1., 0.], [2., -1., 0.], [2., 1., 0.], [0.6, 1., 0.]],
            ),
        ]),
    )
    .unwrap();
    {
        let mut host = f.host.lock().unwrap();
        let revision = host.revision(&f.id).unwrap();
        host.apply_commands(&f.id, vec![pm_kernel::MediaCommand::AddAsset {
            asset_id:"asset".into(), asset:pm_scene3d::to_model(&json!({"id":"asset","kind":"model","name":"camera.glb","format":"glb","native3dMaterials":[{"index":0,"name":"Body"},{"index":1,"name":"Lens"}]})),
        }.into()], "Synthetic camera", pm_kernel::Origin::Mcp, revision, 1).unwrap();
        host.engine = Some(Arc::new(GeometryEngine { path }));
    }
    let mut session = f.session();
    ok(session.call("edit_3d", json!({"operation":"add_object","id":"model","object":{"source":{"assetId":"asset"},"useSourceMaterials":true}})));
    let doc = f.read();
    let (w, h) = (
        doc["w"].as_f64().unwrap_or(1920.),
        doc["h"].as_f64().unwrap_or(1080.),
    );
    let body = ok(session.call("get_3d_scene", json!({"pick":[w / 2., h / 2.]})));
    assert_eq!(body["pick"]["layerId"], "model");
    assert_eq!(body["pick"]["materialIndex"], 0);
    assert_eq!(body["pick"]["slotName"], "Body");
    assert!(body["pick"]["distance"].as_f64().unwrap() > 0.);
    // Sweep right across the frame's middle until the lens answers.
    let lens = (1..40)
        .map(|i| w / 2. + i as f64 * w / 80.)
        .map(|x| ok(session.call("get_3d_scene", json!({"pick":[x, h / 2.]})))["pick"].clone())
        .find(|p| p["materialIndex"] == 1)
        .expect("the lens is to the right of the body");
    assert_eq!(lens["slotName"], "Lens");
    // A corner of the frame is empty; the read stays read-only.
    let before = f.read();
    assert!(ok(session.call("get_3d_scene", json!({"pick":[1., 1.]})))["pick"].is_null());
    assert_eq!(f.read(), before);
    assert!(
        session
            .dispatch("get_3d_scene", &json!({"pick":[1.]}))
            .is_err()
    );
}

#[test]
fn procedural_models_are_editable_across_scripts_and_studio_reuses_its_lights() {
    let f = Fixture::new();
    let mut s = f.session();
    let make = ok(s.call("run_script",json!({"script":r##"
        const parts: pm.ModelPart[] = [
          {id:"cap", on:"body", solid:{shape:pm.model.cylinder(0.23,0.24)}, material:{preset:"gold"}},
          {id:"body", floor:true, solid:{shape:pm.model.box(1,1.5,1),
            ops:[{op:"bevel",edges:"vertical",width:0.1}]}}
        ];
        const inspection = await pm.scene.inspect(parts,{pairs:[["body","cap"]]});
        pm.show(await pm.scene.preview(parts));
        const built = await pm.scene.build(parts);
        await pm.scene.studio();
        return [inspection.clearances[0].distance,built.changed];
    "##})));
    assert_eq!(make["value"], json!([0, ["body", "cap"]]), "{make}");
    let before = f.read();
    assert_eq!(before["layers"].as_array().unwrap().len(), 6);
    let update = ok(s.call("run_script",json!({"script":r#"
        const parts = await pm.scene.parts();
        const body = parts.find(p=>p.id==="body")!;
        body.solid.shape = pm.model.box(1,1.95,1);
        const report = await pm.scene.build([body]);
        await pm.scene.studio();
        const shot = await pm.scene.measure(0);
        if (shot.objects.length !== 2 || shot.objects.some(p=>p.framing !== "inside")) throw Error(JSON.stringify(shot));
        return report.changed;
    "#})));
    assert_eq!(update["value"], json!(["body", "cap"]), "{update}");
    let after = f.read();
    let layers = after["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 6);
    for old in before["layers"].as_array().unwrap() {
        assert!(layers.iter().any(|l| l["id"] == old["id"]));
    }
    let cap = layers.iter().find(|l| l["id"] == "cap").unwrap();
    assert!((cap["p"]["position.y"]["v"].as_f64().unwrap() - 2.07).abs() < 1e-6);
    assert_eq!(cap["d"]["data"]["object"]["modeling"]["on"], "body");
    let rejected = s.call(
        "run_script",
        json!({"script":r#"
        await pm.scene.build([{id:"body",on:"cap",solid:{shape:pm.model.box(1,1,1)}}]);
    "#}),
    );
    assert!(rejected.to_string().contains("cycle"), "{rejected}");
    assert_eq!(f.read()["layers"], after["layers"]);
}

#[test]
fn rejected_assembly_rolls_back_and_ordinary_models_are_protected() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call("edit_3d", json!({"operation":"add_object","id":"existing"})));
    let before = f.read();
    let attempt = ok(s.call(
        "run_script",
        json!({"script":r#"
        const solid = {shape:pm.model.box(1,1,1)};
        const errors: string[] = [];
        try { await pm.scene.build([{id:"existing",solid}]); }
        catch(e) { errors.push(String(e)); }
        try {
          await pm.scene.build([
            {id:"first",solid},
            {id:"second",solid,on:"first",material:{preset:"ceramic",p:{roughness:99}}}
          ]);
        } catch(e) { errors.push(String(e)); }
        return errors;
    "#}),
    ));
    assert_eq!(attempt["value"].as_array().unwrap().len(), 2, "{attempt}");
    assert!(
        attempt["value"][0]
            .as_str()
            .unwrap()
            .contains("not a procedural model")
    );
    assert_eq!(f.read()["layers"], before["layers"]);
}

#[test]
fn setup_never_adopts_a_hand_light_with_the_same_name() {
    let f = Fixture::new();
    let mut s = f.session();
    ok(s.call("edit_3d", json!({"operation":"add_object","id":"model"})));
    ok(s.call(
        "edit_3d",
        json!({"operation":"add_light","id":"custom","name":"Key softbox",
        "light":{"type":"area","p":{"intensity":17}}}),
    ));
    for _ in 0..2 {
        ok(s.call("edit_3d", json!({"operation":"auto_studio"})));
    }
    let doc = f.read();
    let layers = doc["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 6);
    let custom = layers.iter().find(|l| l["id"] == "custom").unwrap();
    assert_eq!(custom["d"]["data"]["light"]["p"]["intensity"]["v"], 17);
    assert_eq!(
        layers
            .iter()
            .filter(|l| l["d"]["data"]["light"]["studioSlot"].is_string())
            .count(),
        3
    );
}

#[test]
fn documented_bottle_script_returns_a_geometry_preview_and_measured_shot() {
    let f = Fixture::new();
    let mut s = f.session();
    let script = include_str!("../../../../../docs/native/agent-modeling.md")
        .split_once("```ts\n").unwrap().1.split_once("```").unwrap().0;
    let reply = s.call("run_script", json!({"script":script}));
    let output = ok(reply.clone());
    assert_eq!(output["value"]["changed"], json!(["body","cap"]), "{output}");
    assert_eq!(output["value"]["shot"]["objects"].as_array().unwrap().len(), 2);
    assert!(reply["content"].as_array().unwrap().iter().any(|part|
        part["type"] == "image" && part["mimeType"] == "image/png"
    ), "{output}");
}

#[test]
fn modeling_is_discoverable_through_script_types_and_scene_reads() {
    let f = Fixture::new();
    let mut s = f.session();
    let reply = s.call("run_script", json!({"types":["model","scene"]}));
    assert_eq!(reply["isError"], false, "{reply}");
    let text = reply["content"][0]["text"].as_str().unwrap();
    for name in ["function revolve(", "function build(", "function measure("] {
        assert!(text.contains(name), "missing {name} in {text}");
    }
    let scene = catalog::tools().iter().find(|t| t["name"] == "get_3d_scene").unwrap();
    let properties = &scene["inputSchema"]["properties"];
    for field in ["recipes", "measure", "time", "pick"] {
        assert!(properties.get(field).is_some(), "{field}");
    }
    let empty = ok(s.call("get_3d_scene", json!({"recipes":true})));
    assert_eq!(empty["layers"], json!([]));
}

#[test]
fn procedural_geometry_script_builds_editable_instances_and_replaces_only_the_mesh() {
    let f = Fixture::new();
    let mut s = f.session();
    let help = ok(s.call("run_script", json!({"types":["geometry"]})));
    assert!(
        help["declarations"]
            .as_str()
            .unwrap()
            .contains("function sweep")
    );
    let script = r##"
        const g = pm.geometry;
        const field = g.subtract(g.box([2,2,2],0.1), g.cylinder(0.45,3),0.06);
        const solid = g.surface(field,[2.5,2.5,2.5],12);
        const mesh = g.pattern(g.subdivide(solid,1,0.2),"wood",{seed:4});
        const poses = g.radial(2,3);
        const ids = await g.instances(mesh,2,i=>({
          id:"leaf"+i, p:{...poses[i],y:g.track([0,1],t=>t+i)},
          material:{p:{color:"#FFDDBB"}}
        }));
        const wire = g.sweep(g.curve([[0,0,0],[1,1,0],[0,2,1]],4),0.2);
        await g.replace(ids[0],g.bend(g.twist(g.taper(wire,0.1),0.4),0.3));
        return ids;
    "##;
    let result = ok(s.call("run_script", json!({"script":script})));
    assert_eq!(result["value"], json!(["leaf0", "leaf1"]));
    for id in ["leaf0", "leaf1"] {
        let scene = ok(s.call("get_3d_scene", json!({"target":id})));
        let obj = scene["scene"]["objects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["id"] == id)
            .unwrap();
        let mesh = &obj["source"]["mesh"];
        assert_eq!(obj["material"]["p"]["color"]["v"], "#FFDDBB");
        assert_eq!(
            mesh["positions"].as_array().unwrap().len(),
            mesh["normals"].as_array().unwrap().len()
        );
        assert_eq!(mesh["colors"].is_array(), id == "leaf1");
    }
}

#[test]
fn procedural_geometry_invalid_color_or_track_cannot_partially_edit_a_scene() {
    let f = Fixture::new();
    let mut s = f.session();
    // A failed script is undone: the project is as it was, its revision later.
    let content = || {
        let mut project = f.read();
        project.as_object_mut().unwrap().remove("revision");
        project
    };
    let before = content();
    for failure in [
        "g.track([1,1], t=>t)",
        "g.surface(g.sphere(5), [1,1,1])",
        "g.paint(m,()=>[1,2,0])",
        "g.subdivide(m,7)",
    ] {
        let script = format!(
            r#"
            const g = pm.geometry;
            const m = g.surface(g.sphere(1),[3,3,3],8);
            await g.create(m);
            {failure};
        "#
        );
        let result = s.call("run_script", json!({"script":script}));
        assert_eq!(result["isError"], true, "{result}");
        assert!(
            result["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("pm.geometry:"),
            "{result}"
        );
        assert_eq!(content(), before);
    }
    let bad = json!({"operation":"add_object","object":{"source":{"mesh":{
        "positions":[0,0,0,1,0,0,0,1,0],"colors":[1,0,0]
    }}}});
    assert_eq!(s.call("edit_3d", bad)["isError"], true);
}
/// The studio lighting calls `pm.scene3d.edit`'s declaration writes out are
/// taken as written there.
#[test]
fn the_documented_lighting_calls_work() {
    let f = Fixture::new();
    let mut s = f.session();
    let mut edit = |args: Value| ok(s.call("edit_3d", args));
    edit(json!({"operation":"add_object","id":"model","object":{"source":{"primitive":"sphere"}}}));
    edit(json!({"operation":"add_camera","id":"cam","camera":{"camera":{"p":{"z":6}}}}));
    edit(json!({"operation":"set_camera","target":"cam","patch":{"p":{"x":1,"y":2,"z":6,"targetX":0,"targetY":0,"targetZ":0,"fov":30}}}));
    edit(json!({"operation":"set_world","world":{"mode":"sky","preset":"studio","p":{"visible":false,"intensity":0.5,"rotation":30}}}));
    for preset in ["clear-noon", "golden-hour", "overcast", "blue-hour", "night"] {
        edit(json!({"operation":"set_world","world":{"mode":"sky","preset":preset}}));
    }
    edit(json!({"operation":"set_world","world":{"mode":"none"}}));
    edit(json!({"operation":"light_highlight","at":[0,0,1],"normal":[0,0,1],"size":1,"intensity":4,"distance":3,"color":"#FFFFFF","name":"Streak"}));
    for preset in ["rim_left", "rim_right", "top", "edge_card", "strip"] {
        edit(json!({"operation":"light_preset","target":"model","preset":preset,"intensity":5,"temperature":5600,"name":preset}));
    }
    edit(json!({"operation":"add_light","id":"key","light":{"type":"area","p":{"x":1,"y":2,"z":3,"targetX":0,"targetY":0,"targetZ":0,"width":0.2,"height":2,"intensity":5,"color":"#FFFFFF"}}}));
    edit(json!({"operation":"aim_light","target":"key","at":[0,1,0]}));
    edit(json!({"operation":"soften","target":"key","amount":1.5}));
    for preset in ["anodized", "brushed", "polished", "gold", "glass", "frosted", "lacquer", "soft-touch", "ceramic", "rubber", "screen"] {
        edit(json!({"operation":"apply_material","target":"model","preset":preset}));
    }
    edit(json!({"operation":"auto_studio","target":"model"}));
    edit(json!({"operation":"set_studio","on":false}));
    ok(s.call("apply_commands", json!({"commands":[{"type":"set_layer","target":"key","patch":{"parent":"cam"}}]})));
    let doc = f.read();
    let key = doc["layers"].as_array().unwrap().iter().find(|l| l["id"] == "key").unwrap();
    assert_eq!(key["parent"], "cam");
    assert_eq!(key["d"]["data"]["light"]["p"]["width"]["v"].as_f64().map(|w| (w * 100.).round()), Some(30.));
}
