//! Owner-pinned main catalog with the two owner-selected Studio 3D contracts.
//! Tagged data stays available as compatibility evidence.
use pm_environment::{here, words::local};
use crate::{Error, Result};
use serde_json::{Value, json};
use std::sync::OnceLock;

fn replace_tools(value: &mut Value, src: &str, label: &str) {
    let overlay: Value = serde_json::from_str(src).expect(label);
    let tools = value["tools"].as_array_mut().unwrap();
    for replacement in overlay["tools"].as_array().unwrap() {
        let tool = tools
            .iter_mut()
            .find(|t| t["name"] == replacement["name"])
            .expect(label);
        *tool = replacement.clone();
    }
}

pub fn catalog() -> &'static Value {
    static VALUE: OnceLock<Value> = OnceLock::new();
    VALUE.get_or_init(|| {
        let mut value: Value =
            serde_json::from_str(&local(include_str!("../fixtures/catalog-main-c7f46a056.json")))
                .expect("frozen catalog");
        replace_tools(&mut value, &local(include_str!("../fixtures/studio3d-native-catalog.json")), "3D source catalog");
        replace_tools(&mut value, &local(include_str!("../fixtures/project-native-catalog.json")), "native project catalog");
        // The media importer takes image sequences as File ▸ Import Image
        // Sequence does (an additive `sequence` argument).
        let media: Value =
            serde_json::from_str(&local(include_str!("../fixtures/media-native-catalog.json")))
                .expect("native media catalog");
        for replacement in media["tools"].as_array().unwrap() {
            let tool = value["tools"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|t| t["name"] == replacement["name"])
                .expect("existing media tool");
            *tool = replacement.clone();
        }
        // The frozen catalog predates the retirement of agent project notes.
        let tools = value["tools"].as_array_mut().unwrap();
        tools.retain(|tool| tool["name"] != "project_memory");
        for tool in tools {
            let description = tool["description"].as_str().unwrap_or_default();
            let guidance = match tool["name"].as_str() {
                Some("get_project_state") => description.trim_start_matches(
                    "Honor the project memory index (goal, rules, open items and latest decisions); use project_memory for details. ",
                ).to_owned(),
                Some("edit_layer_strips") => description.replace(
                    "Locks and protected hand edits are respected; locked layers must be unlocked in the editor.",
                    "To unlock a layer, first send a state patch containing only locked: false.",
                ),
                // Saved panel arrangements are layouts; the contract is older.
                Some("set_panel_layout") => description
                    .replace("NEW named Powermove workspace", "NEW named Powermove layout")
                    .replace("previous workspaces", "previous layouts"),
                _ => continue,
            };
            tool["description"] = json!(guidance);
        }
        // Native authoring guidance extends the frozen compatibility catalog.
        let viewer_handles: Value =
            serde_json::from_str(include_str!("../fixtures/viewer-handles-native-catalog.json"))
                .expect("viewer-handle authoring catalog");
        let extensions: Value =
            serde_json::from_str(include_str!("../fixtures/extension-session-native-catalog.json"))
                .expect("native extension session catalog");
        for replacement in viewer_handles["tools"]
            .as_array()
            .unwrap()
            .iter()
            .chain(extensions["tools"].as_array().unwrap())
        {
            let tool = value["tools"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|t| t["name"] == replacement["name"])
                .expect("existing authoring tool");
            *tool = replacement.clone();
        }
        for tool in value["tools"].as_array_mut().unwrap() {
            if COMPOSITION_TOOLS.contains(&tool["name"].as_str().unwrap_or("")) {
                tool["inputSchema"]["properties"]["compositionId"] = serde_json::json!({
                    "type":"string", "minLength":1,
                    "description":"Target composition ID from get_project_state.compositions. Omit for the open composition. Does not navigate the editor."
                });
            }
            if tool["name"] == "get_project_state" {
                tool["inputSchema"]["properties"]["comments"] = serde_json::json!({
                    "type":"boolean",
                    "description":"Also return commentThreads: every comment thread of the project, open and resolved, with its messages."
                });
            }
            if tool["name"] == "apply_commands" {
                let description = tool["description"].as_str().unwrap();
                tool["description"] = Value::String(format!(
                    "{description} add_composition {{id?, name?, width?, height?, fps?, duration?, background?}} adds an empty composition (the open one's settings fill what is left out); duplicate_composition {{target, id?}} copies one with its layers; neither opens it (open_composition {{target}} does); rename_composition {{target, name}} names one (set_composition's name is the project's); delete_composition {{target, fallback?}} removes one with the pre-comp layers that use it (never the last): pass its id as compositionId to edit or export it. edit_vector accepts target, action, pathId, animatorId, time (composition seconds) and patch. Vector actions are {}. Use zero-based contour and segment indices and stable point IDs. Use set_property or replace_keyframes for Path and animator channels.", crate::vector_commands::ACTIONS
                ));
            }
            if tool["name"] == "sample_media_frames" {
                let properties = tool["inputSchema"]["properties"].as_object_mut().unwrap();
                // How much the picture moves across a cut (review's jump cuts, w222).
                properties.insert("compare".into(), serde_json::json!({
                    "type":"array","minItems":1,"maxItems":64,
                    "items":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number"}},
                    "description":"Pairs [from, to] of source seconds: returns how much the picture changes between them (change 0–1) instead of images."
                }));
                // How far a face jumps across a cut decides how to hide it (w236).
                properties.insert("faces".into(), serde_json::json!({
                    "type":"boolean",
                    "description":"With compare: also each side's faces and how far the picture slid (shift)."
                }));
                properties.insert("insets".into(), serde_json::json!({
                    "type":"boolean",
                    "description":"Return where a picture-in-picture inset (a call's face, a webcam) sits across the sampled frames, as fractions of the frame, instead of the frames."
                }));
                properties.insert("layout".into(), serde_json::json!({
                    "type":"boolean",
                    "description":"Return what each sampled frame holds instead of the frames: its faces and the lines of text drawn into the picture (subtitles, banners, tags), and the graphics that stay put across the frames, as fractions of the frame."
                }));
                properties.insert("luma".into(), serde_json::json!({
                    "type":"array","maxItems":16,"items":{"type":"array","items":{"type":"number"},"minItems":4,"maxItems":4},
                    "description":"Regions [x0, y0, x1, y1] (fractions of the source frame): return how light, dark and busy the picture is under each, per sampled frame, instead of the frames."
                }));
                properties.insert("structure".into(), serde_json::json!({
                    "type":"boolean",
                    "description":"Return the source's shots and transitions (hard cuts, dissolves, fades to and from black) over start–end (source seconds, default the whole file), each shot with its faces and text, instead of frames. pm.media.structure reads programme sections from it."
                }));
            }
            if tool["name"] == "generate_captions" {
                // Reels show 1–4 words at a time, and a transcript mishears
                // names: both asked at generation, not cue by cue (w221).
                let properties = tool["inputSchema"]["properties"].as_object_mut().unwrap();
                // Every caption preset the caption engine ships (w254 added
                // cinematic and documentary to the frozen six).
                let styles: Value = serde_json::from_str(include_str!(
                    "../../../../../engine/crates/pm-captions/src/styles.json"
                ))
                .expect("caption styles");
                let ids: Vec<Value> = styles["presets"].as_array().unwrap().iter().map(|p| p["id"].clone()).collect();
                properties.insert("style".into(), serde_json::json!({"type":"string","enum":ids}));
                properties.insert("maxWords".into(), serde_json::json!({
                    "type":"integer","minimum":1,"maximum":12,
                    "description":"Most words a cue shows. Default: 3 for the pop style, else as many as fit two lines."
                }));
                properties.insert("fromEdit".into(), serde_json::json!({
                    "type":"boolean",
                    "description":"Caption the edit as it plays: every piece's kept words from its media's dialogue read, in composition time, without transcribing (layerIds not needed). Cuts made since need no remapping."
                }));
                properties.insert("into".into(), serde_json::json!({
                    "type":"string","minLength":1,
                    "description":"With fromEdit: the captions layer whose cues are made again from the edit (its style and placement kept) instead of adding a layer."
                }));
                properties.insert("replace".into(), serde_json::json!({
                    "type":"object","additionalProperties":{"type":"string","maxLength":80},
                    "description":"Misheard words or phrases (matched case- and punctuation-insensitively) and what was said, e.g. {\"power move\":\"Powermove\"}. A phrase becomes one word spanning the words it replaced."
                }));
            }
            if tool["name"] == "render_frames" {
                tool["inputSchema"]["properties"]["width"]["maximum"] = serde_json::json!(8192);
                // Colour reads of the frames instead of the frames (w262).
                tool["inputSchema"]["properties"]["measure"] = serde_json::json!({
                    "type":"object","additionalProperties":false,
                    "properties":{"region":{"type":"array","minItems":4,"maxItems":4,"items":{"type":"number","minimum":0,"maximum":1}}},
                    "description":"Return colour measurements of each frame (luma and RGB statistics, white-balance cast, black and white levels, saturation, a waveform and vectorscope summary) instead of the frames; region [x0, y0, x1, y1] as fractions of the frame."
                });
            }
            if matches!(tool["name"].as_str(), Some("probe_media" | "sample_media_frames" | "media_waveform" | "media_contact_sheet")) {
                // A file read by path without importing it (an export, any media; w262).
                tool["inputSchema"]["properties"]["path"] = serde_json::json!({
                    "type":"string","minLength":1,
                    "description":"An absolute path to a media file to read instead of assetId/layerId (an export or any file; not imported)."
                });
                if tool["name"] == "sample_media_frames" {
                    tool["inputSchema"]["properties"]["measure"] = serde_json::json!({
                        "type":"object","additionalProperties":false,
                        "properties":{"region":{"type":"array","minItems":4,"maxItems":4,"items":{"type":"number","minimum":0,"maximum":1}}},
                        "description":"Return colour measurements of each decoded frame instead of the frames; region [x0, y0, x1, y1] as fractions of the frame."
                    });
                }
            }
            if tool["name"] == "media_waveform" {
                tool["inputSchema"]["properties"]["spans"] = serde_json::json!({
                    "type":"array","maxItems":4000,
                    "items":{"type":"array","minItems":2,"maxItems":3,"items":{"type":["number","string"]}},
                    "description":"Loudness of each [start, end, group?] span from the same read (composition or source seconds as the target reads them): integrated, short-term and momentary maxima, true peak; spans sharing a group are also measured together."
                });
                tool["inputSchema"]["properties"]["beats"] = serde_json::json!({
                    "type":["boolean","object"],
                    "properties":{"tempo":{"type":"number","minimum":30,"maximum":300}},
                    "additionalProperties":false,
                    "description":"Read the music instead: tempo (with confidence and half/double-time alternatives), beat and downbeat times, meter, and onsets with their strength, over the window. tempo: beats per minute to prefer when the pulse is ambiguous."
                });
                tool["inputSchema"]["properties"]["align"] = serde_json::json!({
                    "type":"object","additionalProperties":false,
                    "properties":{
                        "assetId":{"type":"string","minLength":1},
                        "layerId":{"type":"string","minLength":1},
                        "path":{"type":"string","minLength":1},
                        "search":{"type":"number","exclusiveMinimum":0}
                    },
                    "description":"Line up a second recording of the same sound (another camera, a separate recorder) with this one: returns the offset (b's time of a sound minus this one's), confidence, drift, and for clips how far to move the second. search: the largest offset tried, seconds."
                });
            }
            if tool["name"] == "export_video" {
                // Sound only, stills, a data rate or size limit, stems (w262).
                let properties = tool["inputSchema"]["properties"].as_object_mut().unwrap();
                properties.insert("format".into(), serde_json::json!({
                    "type":"string","enum":["mp4","prores","webm","wav","m4a","mp3","png","jpeg","png-sequence","gif"],
                    "description":"mp4 (default), prores or webm video; wav (24-bit 48 kHz) or m4a (AAC) sound only; png or jpeg: one still frame (at); png-sequence: a folder of every frame; gif: an animation that loops (fps default 15, no sound). mp3 is refused: no licence-clean encoder ships."
                }));
                properties.insert("stems".into(), serde_json::json!({
                    "type":"boolean",
                    "description":"With wav or m4a: also one file per track (each audio clip or video's sound, as it plays in the mix, master and limiter left off), named after the track."
                }));
                properties.insert("bitrateKbps".into(), serde_json::json!({
                    "type":"number","minimum":64,"maximum":400000,
                    "description":"Data rate in kb/s: the picture's for mp4/webm (instead of quality), the sound's for m4a (default 256)."
                }));
                properties.insert("targetMegabytes".into(), serde_json::json!({
                    "type":"number","exclusiveMinimum":0,
                    "description":"mp4/webm: stay under this file size (MB); the picture's data rate is set from the length."
                }));
                properties.insert("at".into(), serde_json::json!({
                    "type":"number","minimum":0,
                    "description":"png/jpeg: the composition time of the still. Default the playhead."
                }));
                for (key, end) in [("start", "first"), ("end", "last")] {
                    properties.insert(key.into(), serde_json::json!({
                        "type":"number","minimum":0,
                        "description":format!("Only a part: its {end} second (start and end together, instead of range).")
                    }));
                }
                properties.insert("layers".into(), serde_json::json!({
                    "type":"array","minItems":1,"maxItems":2000,"items":{"type":"string","minLength":1},
                    "description":"Only these layers (ids), as they look and sound without the others; a group brings its own layers. With alpha (prores, png, png-sequence, gif) the background stays transparent."
                }));
            }
            if tool["name"] == "export_captions" {
                let properties = tool["inputSchema"]["properties"].as_object_mut().unwrap();
                properties.insert("sentences".into(), serde_json::json!({"type":"boolean","description":"Return the spoken sentences the cues hold (to translate), not a file."}));
                properties.insert("translate".into(), serde_json::json!({"type":"array","maxItems":5000,"items":{"type":"string","maxLength":2000},"description":"One translated line per sentence (from sentences: true), in order: returns cues timed to the speech each translates, cut to rules."}));
                properties.insert("rules".into(), serde_json::json!({
                    "type":"object","additionalProperties":false,
                    "properties":{"maxCharsPerLine":{"type":"integer","minimum":8,"maximum":200},"maxLines":{"type":"integer","minimum":1,"maximum":4},
                        "minDuration":{"type":"number","minimum":0},"maxDuration":{"type":"number","minimum":0.5},"maxCps":{"type":"number","minimum":5},
                        "dropFillers":{"type":"boolean"},"gap":{"type":"number","minimum":0}},
                    "description":"Re-cut the cues by phrase from their words to these deliverable rules before writing them."
                }));
                properties.insert("path".into(), serde_json::json!({"type":"string","minLength":1,"description":"Write the file into the export folder under this name."}));
                properties.insert("replace".into(), serde_json::json!({"type":"boolean"}));
                properties.insert("returnCues".into(), serde_json::json!({"type":"boolean","description":"With rules: also return the re-cut cues (layer seconds, with their words)."}));
            }
            let overlay = &speed_catalog()["overlays"][tool["name"].as_str().unwrap()];
            if let Some(note) = overlay["note"].as_str() {
                let existing = tool["description"].as_str().unwrap();
                tool["description"] = Value::String(format!("{note}\n\n{existing}"));
            }
            if let Some(properties) = overlay["properties"].as_object() {
                tool["inputSchema"]["properties"].as_object_mut().unwrap().extend(properties.clone());
            }
        }
        transition_fields(&mut value);
        value["commandFields"]["group_layers"] = serde_json::json!(["type", "targets", "name", "smartControls"]);
        value["commandFields"]["set_smart_controls"] = serde_json::json!(["type", "target", "controls"]);
        value["commandFields"]["stretch_smart_group"] = serde_json::json!(["type", "target", "factor"]);
        // A double-click for computer_use_panel (open, apply), as a person's.
        if let Some(tools) = value["tools"].as_array_mut()
            && let Some(tool) = tools.iter_mut().find(|t| t["name"] == "computer_use_panel")
            && let Some(actions) = tool["inputSchema"]["properties"]["action"]["enum"].as_array_mut()
            && !actions.iter().any(|a| a == "doubleClick")
        {
            actions.insert(1, Value::String("doubleClick".into()));
        }
        // The window's native top bar: a click on panelId "toolbar".
        if let Some(tools) = value["tools"].as_array_mut()
            && let Some(tool) = tools.iter_mut().find(|t| t["name"] == "computer_use_panel")
            && let Some(text) = tool["description"].as_str()
            && !text.contains("\"toolbar\"")
        {
            tool["description"] = Value::String(format!(
                "{text}\n\npanelId \"toolbar\" clicks the window's native top-bar buttons (toolbar items, segmented toggles): action \"click\", one point in window points as capture_panel(\"toolbar\") shows them."
            ));
        }
        // The frozen catalog predates the removal of composition markers.
        let fields = value["commandFields"].as_object_mut().unwrap();
        fields.remove("add_marker");
        fields.remove("remove_marker");
        value["commandFields"]["edit_vector"] = serde_json::json!(["type", "target", "action", "pathId", "animatorId", "time", "patch"]);
        value["commandFields"]["add_svg"] = serde_json::json!(["type", "svg", "name", "from", "duration", "position", "scale"]);
        value["commandFields"]["edit_timing"] = serde_json::json!(["type", "target", "targets", "action", "edge", "time", "delta", "speed", "ripple", "keepPitch", "sourceIn", "newId", "start", "end", "close", "track", "lanes"]);
        value["commandFields"]["set_media_ext"] = serde_json::json!(["type", "asset", "ext"]);
        value["commandFields"]["reply_comment"] = serde_json::json!(["type", "comment", "text"]);
        value["commandFields"]["set_comment_status"] = serde_json::json!(["type", "comment", "status"]);
        value["commandFields"]["edit_mask"] = serde_json::json!(["type", "target", "action", "maskId", "shape", "index", "time", "patch"]);
        // A reparent keeps the layer's pose at `time` (w263: pm parents
        // at the layer's start, not wherever the playhead is).
        if let Some(fields) = value["commandFields"]["set_layer"].as_array_mut()
            && !fields.iter().any(|f| f == "time")
        {
            fields.push(Value::String("time".into()));
        }
        // Several videos in one project: a new or duplicated composition,
        // which compositionId then targets.
        value["commandFields"]["add_composition"] = serde_json::json!(["type", "id", "name", "width", "height", "fps", "duration", "background"]);
        value["commandFields"]["duplicate_composition"] = serde_json::json!(["type", "target", "id"]);
        value["commandFields"]["rename_composition"] = serde_json::json!(["type", "target", "name"]);
        value["commandFields"]["delete_composition"] = serde_json::json!(["type", "target", "fallback"]);
        value["commandFields"]["open_composition"] = serde_json::json!(["type", "target"]);
        // Native build tools extend the app subset beside the pinned contract.
        value["app"].as_array_mut().unwrap().extend([
            Value::String("panel_begin".into()),
            Value::String("panel_build".into()),
            Value::String("export_project".into()),
        ]);
        value["app"].as_array_mut().unwrap().extend(crate::sharing::TOOLS.map(Value::from));
        value["inspection"].as_array_mut().unwrap().extend(["project_history", "list_workspaces"].map(Value::from));
        value
    })
}
/// Keep the pinned v1 contract intact; the native cleaner accepts these
/// optional fields for reciprocal edge pairs and stored offset intent.
fn transition_fields(value: &mut Value) {
    let fields = value["commandFields"]["set_transition"]
        .as_array_mut()
        .unwrap();
    for key in ["pairedWith", "offset"] {
        if !fields.iter().any(|field| field == key) {
            fields.push(Value::String(key.into()));
        }
    }
}
pub fn legacy_catalog() -> &'static Value {
    static LEGACY: OnceLock<Value> = OnceLock::new();
    LEGACY.get_or_init(|| {
        serde_json::from_str(include_str!("../fixtures/catalog-v1.2.0.json"))
            .expect("legacy catalog")
    })
}
pub fn tools() -> &'static Vec<Value> {
    catalog()["tools"].as_array().unwrap()
}
pub fn spec(name: &str) -> Option<&'static Value> {
    tools()
        .iter()
        .chain(native_tools())
        .find(|t| t["name"] == name)
}
/// What a session lists: the pinned main catalog, then the native tools.
pub fn served_tools() -> Vec<Value> {
    tools().iter().chain(native_tools()).cloned().collect()
}
/// Tools the native app serves beside the pinned main catalog (which they
/// are not part of): the window's commands, by id.
pub fn native_tools() -> &'static Vec<Value> {
    static NATIVE: OnceLock<Vec<Value>> = OnceLock::new();
    NATIVE.get_or_init(|| {
        let mut tools: Vec<Value> = serde_json::from_str(&local(include_str!("../fixtures/native-tools.json")))
            .expect("native tools");
        let ask = tools.iter_mut().find(|tool| tool["name"] == "ask_person").expect("ask_person");
        ask["inputSchema"]["properties"]["video"] = asked_video();
        tools.extend(speed_catalog()["tools"].as_array().unwrap().iter().cloned());
        tools.push(serde_json::json!({
            "name": "update_svg_from_file",
            "description": "Refresh a linked SVG group from its original file. Matching SVG IDs keep their animation. Removed elements remain hidden.",
            "inputSchema": {"type": "object", "properties": {
                "layerId": {"type": "string", "minLength": 1, "description": "The linked SVG group's layer ID."}
            }, "required": ["layerId"], "additionalProperties": false}
        }));
        tools.push(serde_json::from_str(&local(include_str!("../fixtures/effect-lab-native-tool.json")))
            .expect("native effect lab tool"));
        tools
    })
}
/// What someone can be asked to render: the video `export_video` makes, but
/// for what is only this Mac's.
fn asked_video() -> Value {
    let export = tools().iter().find(|tool| tool["name"] == "export_video").expect("export_video");
    let mut properties = serde_json::Map::new();
    for key in [
        "format", "range", "audio", "motionBlur", "alpha", "profile", "codec", "quality", "scale", "width", "height",
        "fps", "dynamicRange", "colorTag", "captionsBurn",
    ] {
        properties.insert(key.into(), export["inputSchema"]["properties"][key].clone());
    }
    properties["format"] = serde_json::json!({"type": "string", "enum": ["mp4", "prores", "webm"]});
    serde_json::json!({
        "type": "object", "additionalProperties": false, "properties": properties,
        "description": "render: the video asked for, as export_video takes it. Default: an mp4 of the whole composition at its size."
    })
}
fn speed_catalog() -> &'static Value {
    static SPEED: OnceLock<Value> = OnceLock::new();
    SPEED.get_or_init(|| serde_json::from_str(&local(include_str!("../fixtures/mcp-speed-catalog.json")))
        .expect("MCP speed catalog"))
}
pub fn permits(subset: &str, name: &str) -> bool {
    if name == "render_effect_lab" {
        return matches!(subset, "app" | "inspection");
    }
    // An app run changes its window's interface and checks it there; the app
    // refuses a window with a project open.
    if subset == "app" && ["panel_begin", "panel_build", "capture_panel"].contains(&name) { return true; }
    catalog()[subset]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n == name)
}
/// Every public tool name, run_script included: in-app runs are allowed
/// these, so they reach scripts as every other agent does.
pub fn names() -> Vec<String> {
    let mut names: Vec<String> = tools()
        .iter()
        .chain(native_tools())
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect();
    names.push(crate::script::TOOL.to_owned());
    names
}
/// What an internal Editor run may call: inspection, plus edits that go through
/// its own session, so the provider's shell and files stay out of reach.
pub fn composition_names() -> Vec<String> {
    const EDITS: &[&str] = &[
        crate::script::TOOL,
        "start_session",
        "finish_session",
        "rollback_changes",
        "select_layers",
        "apply_commands",
        "edit_layer_strips",
        "edit_video",
        "edit_3d",
        "update_svg_from_file",
        "fork_builtin_extension",
        "stage_fork_rebase",
        "publish_extensions",
        "panel_begin",
        "panel_build",
    ];
    names()
        .into_iter()
        .filter(|name| permits("inspection", name) || EDITS.contains(&name.as_str()))
        .collect()
}
pub fn validate(name: &str, args: &Value) -> Result<()> {
    let schema =
        &spec(name).ok_or_else(|| Error::invalid(format!("Unknown tool: {name}")))?["inputSchema"];
    validate_value(schema, args, "arguments")
}
/// Arguments against a tool listing's own schema (one outside the catalog).
pub fn validate_schema(schema: &Value, args: &Value) -> Result<()> {
    validate_value(schema, args, "arguments")
}
fn validate_value(s: &Value, v: &Value, path: &str) -> Result<()> {
    // The error says what the schema takes, so the next call can be right.
    let bad = || Error::invalid(format!("Invalid {path}: expected {}", expected(s)));
    if let Some(variants) = s["oneOf"].as_array()
        && variants
            .iter()
            .filter(|s| validate_value(s, v, path).is_ok())
            .count()
            != 1
    {
        // An object naming one variant's `type` gets that variant's error.
        if let Some(kind) = v.get("type").filter(|t| t.is_string())
            && let Some(variant) = variants
                .iter()
                .find(|s| s["properties"]["type"]["enum"] == json!([kind]))
        {
            validate_value(variant, v, path)?;
        }
        return Err(bad());
    }
    let matches = |t: &str| match t {
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "null" => v.is_null(),
        "number" => v.is_number(),
        "integer" => v.as_f64().is_some_and(|n| n.fract() == 0.0),
        _ => false,
    };
    if let Some(t) = s["type"].as_str() {
        if !matches(t) {
            return Err(bad());
        }
    } else if let Some(ts) = s["type"].as_array()
        && !ts.iter().any(|t| t.as_str().is_some_and(matches))
    {
        return Err(bad());
    }
    if let Some(values) = s["enum"].as_array()
        && !values.contains(v)
    {
        return Err(bad());
    }
    if let Some(o) = v.as_object() {
        if let Some(required) = s["required"].as_array() {
            for k in required {
                let k = k.as_str().unwrap();
                if !o.contains_key(k) {
                    return Err(Error::invalid(format!(
                        "Missing {path}.{k}: expected {}",
                        expected(&s["properties"][k])
                    )));
                }
            }
        }
        for (k, value) in o {
            if let Some(child) = s["properties"].get(k) {
                validate_value(child, value, &format!("{path}.{k}"))?;
            } else if s["additionalProperties"] == false {
                return Err(Error::invalid(format!(
                    "Unknown {path}.{k}: expected {}",
                    expected(s)
                )));
            }
        }
    }
    if let Some(a) = v.as_array() {
        if s["minItems"].as_u64().is_some_and(|n| a.len() < n as usize)
            || s["maxItems"].as_u64().is_some_and(|n| a.len() > n as usize)
        {
            return Err(bad());
        }
        if s["uniqueItems"] == true && a.iter().enumerate().any(|(i, v)| a[..i].contains(v)) {
            return Err(bad());
        }
        for (i, value) in a.iter().enumerate() {
            if s.get("items").is_some() {
                validate_value(&s["items"], value, &format!("{path}[{i}]"))?;
            }
        }
    }
    if let Some(t) = v.as_str() {
        let len = t.encode_utf16().count(); // JSON Schema as consumed by the shipped JS host.
        if s["minLength"].as_u64().is_some_and(|n| len < n as usize)
            || s["maxLength"].as_u64().is_some_and(|n| len > n as usize)
        {
            return Err(bad());
        }
        if let Some(p) = s["pattern"].as_str()
            && !regex::Regex::new(p).map_err(|_| bad())?.is_match(t)
        {
            return Err(bad());
        }
    }
    if let Some(n) = v.as_f64()
        && (s["minimum"].as_f64().is_some_and(|b| n < b)
            || s["maximum"].as_f64().is_some_and(|b| n > b)
            || s["exclusiveMinimum"].as_f64().is_some_and(|b| n <= b))
    {
        return Err(bad());
    }
    Ok(())
}

/// A schema in a line: `{type: "solid", color}` for an object (optional
/// keys end in `?`), `one of …` for variants and enums, else the type and
/// its bounds.
fn expected(s: &Value) -> String {
    if let Some(variants) = s["oneOf"].as_array() {
        let each = variants.iter().map(expected).collect::<Vec<_>>();
        return format!("one of {}", each.join(" | "));
    }
    if let Some(values) = s["enum"].as_array() {
        let each = values.iter().map(Value::to_string).collect::<Vec<_>>();
        return format!("one of {}", each.join(", "));
    }
    if let Some(properties) = s["properties"].as_object() {
        let required = s["required"].as_array().cloned().unwrap_or_default();
        let fields = properties
            .iter()
            .map(|(k, p)| match p["enum"].as_array().map(Vec::as_slice) {
                Some([only]) => format!("{k}: {only}"),
                _ if required.contains(&json!(k)) => k.clone(),
                _ => format!("{k}?"),
            })
            .collect::<Vec<_>>();
        return format!("{{{}}}", fields.join(", "));
    }
    let kind = match &s["type"] {
        Value::String(t) => t.clone(),
        Value::Array(ts) => ts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" or "),
        _ => "a value".into(),
    };
    let mut out = kind;
    let bound = |a: &str, b: &str| match (s[a].as_f64(), s[b].as_f64()) {
        (Some(lo), Some(hi)) => Some(format!("{lo} to {hi}")),
        (Some(lo), None) => Some(format!("at least {lo}")),
        (None, Some(hi)) => Some(format!("at most {hi}")),
        (None, None) => None,
    };
    if let Some(range) = bound("minimum", "maximum") {
        out += &format!(" from {range}");
    }
    if let Some(range) = bound("minLength", "maxLength") {
        out += &format!(" of {range} characters");
    }
    if let Some(range) = bound("minItems", "maxItems") {
        out += &format!(" with {range} items");
    }
    if let Some(pattern) = s["pattern"].as_str() {
        out += &format!(" matching {pattern}");
    }
    out
}

/// Tools with concrete bodies/adapters. HOST_BACKED tools need an injected
/// native worker capabilities; without them they still fail explicitly.
pub const IMPLEMENTED: &[&str] = &[
    "list_projects",
    "create_project",
    "open_project",
    "start_session",
    "finish_session",
    "manage_project",
    "save_project",
    "export_project",
    "library_sync",
    "list_workspaces",
    "project_history",
    "change_branch",
    "name_version",
    "pull_project",
    "push_project",
    "restore_version",
    "ask_person",
    "get_project_state",
    "get_timeline",
    "select_layers",
    "apply_commands",
    "edit_layer_strips",
    "rollback_changes",
    "get_panel_layout",
    "inspect_creative_workspace",
    "inspect_creative_extension",
    "get_3d_scene",
    "edit_3d",
    "check_project",
    "list_media",
    "manage_media",
    "edit_video",
    "render_frames",
    "probe_media",
    "sample_media_frames",
    "media_contact_sheet",
    "media_waveform",
    "export_video",
    "export_status",
    "export_captions",
    "transcribe_media",
    "generate_captions",
    "import_media",
    "replace_media",
    "import_media_to_timeline",
    "update_svg_from_file",
    "thread_list",
    "thread_read",
    "validate_effect",
    "fork_builtin_extension",
    "stage_fork_rebase",
    "publish_extensions",
    "store_search",
    "store_extension",
    "store_source",
    "open_panel",
    "get_panel_state",
    "interact_panel",
    "capture_panel",
    "computer_use_panel",
    "panel_begin",
    "panel_build",
    "set_panel_layout",
    "get_workspace_state",
    "thread_launch",
    "thread_send",
    "thread_cancel",
];
pub fn backing(name: &str) -> &'static str {
    match name {
        "start_session" | "finish_session" | "rollback_changes" => {
            "kernel history marks, guarded restore and squash; isolated workspace"
        }
        "get_project_state" | "get_timeline" | "select_layers" | "apply_commands" => {
            "pm-kernel document/commands/selection"
        }
        "edit_layer_strips" => "pm-kernel timing/layers and atomic id-keyed operations",
        "list_projects" | "create_project" | "open_project" | "manage_project" | "save_project" => {
            "pm-kernel library/shell/PMV writer"
        }
        "render_frames"
        | "export_video"
        | "probe_media"
        | "sample_media_frames"
        | "media_contact_sheet"
        | "media_waveform"
        | "transcribe_media" => "engine-service/media jobs",
        "validate_effect" => "native effect registration checks and pm-glsl compilation",
        "get_panel_layout" => "pm-kernel saved workspace and winning panel registrations",
        "set_panel_layout" => {
            "workspace editing state and external workspace Undo/Redo continuation host"
        }
        "get_workspace_state" => {
            here!("macOS shell viewport, renderer diagnostics, projects-screen state and full extension-health records", "shell viewport, renderer diagnostics, projects-screen state and full extension-health records")
        }
        "capture_panel" => {
            here!("macOS registered panel renderer, encoded pixels and stable capture target validation", "registered panel renderer, encoded pixels and stable capture target validation")
        }
        "computer_use_panel" => {
            here!("macOS panel input/capture host, observed pixel bounds and stable target validation", "panel input/capture host, observed pixel bounds and stable target validation")
        }
        "open_panel" | "get_panel_state" | "interact_panel" => {
            here!("macOS shell/remote-DOM panel host, fresh semantic refs and stable element IDs", "shell/remote-DOM panel host, fresh semantic refs and stable element IDs")
        }
        n if crate::sharing::TOOLS.contains(&n) => {
            "the app's project history and the signed-in account's cloud"
        }
        "store_search" | "store_extension" | "store_source" => {
            "native Store same-origin bounded HTTP transport (search/detail/release/tree/file)"
        }
        n if n.starts_with("store_") => {
            "Store install/publish host: verified artifacts, durable StoreKernel, permission/trust, provenance, local-tree hashes and native publish confirmation"
        }
        "get_3d_scene" | "check_project" => {
            "pm-kernel evaluated composition/3D/source-timing queries and optional live media registry"
        }
        "edit_video" => "pm-kernel guarded id-keyed layer edits and source-aware timing adapter",
        "export_captions" => "native caption text exporter",
        "edit_3d" => "pm-scene3d and guarded kernel Studio document commands",
        "generate_captions" => "kernel caption commands and transcription runtime",
        "list_media" => {
            "pm-kernel asset/folder/reference snapshot and optional live media registry"
        }
        "manage_media" => "pm-kernel guarded asset/folder edits and native media Undo",
        "replace_media" | "import_media" | "import_media_to_timeline" | "update_svg_from_file" => {
            "durable media import/version service: verified bytes, fingerprints, retained versions and native Undo"
        }
        "fork_builtin_extension" | "stage_fork_rebase" | "publish_extensions" => {
            "the app's extension host: shipped built-in sources, native compiler, isolated activation and reload"
        }
        "inspect_creative_workspace" | "inspect_creative_extension" => {
            "creative-app inventory service"
        }
        _ => "agent runtime, user MCP servers and scripting sandbox",
    }
}

/// Tools whose model and timeline are relative to a composition.
pub const COMPOSITION_TOOLS: &[&str] = &[
    "get_project_state",
    "apply_commands",
    "render_frames",
    "check_project",
    "select_layers",
    "edit_layer_strips",
    "edit_video",
    "edit_3d",
    "get_timeline",
    "get_3d_scene",
    "export_captions",
    "export_video",
    "generate_captions",
    "import_media_to_timeline",
    "media_waveform",
    "transcribe_media",
    "sample_media_frames",
    "media_contact_sheet",
];
#[cfg(test)]
mod panel_build_tools_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn panel_build_is_discoverable_and_validates_progress() {
        assert!(names().iter().any(|n| n == "panel_begin"));
        assert!(permits("app", "panel_begin"));
        assert!(!permits("inspection", "panel_begin"));
        assert!(validate("panel_begin", &json!({"title":"Grade", "placement":{"beside":"inspector"}, "planned":[{"kind":"slider","label":"Exposure"}]})).is_ok());
        assert!(
            validate(
                "panel_build",
                &json!({"build_id":"build", "event":"commit", "row":1})
            )
            .is_ok()
        );
        assert!(
            validate(
                "panel_build",
                &json!({"build_id":"build", "event":"pretend"})
            )
            .is_err()
        );
        assert!(
            validate(
                "panel_build",
                &json!({"build_id":"build", "event":"commit", "row":-1})
            )
            .is_err()
        );
    }

    /// A missing argument says what it takes (w188: create_project without
    /// a name answered only "Missing arguments.name"; open_project's
    /// recovery sent as a bare string named no shape).
    #[test]
    fn a_missing_or_wrong_argument_says_what_it_takes() {
        let message = |tool: &str, args: Value| validate(tool, &args).unwrap_err().message;
        assert_eq!(
            message("create_project", json!({})),
            "Missing arguments.name: expected string of 1 to 120 characters"
        );
        let recovery = message(
            "open_project",
            json!({"projectId":"P1","recovery":"recover"}),
        );
        assert!(
            recovery.starts_with("Invalid arguments.recovery: expected {ticket, decision}"),
            "{recovery}"
        );
    }
}
