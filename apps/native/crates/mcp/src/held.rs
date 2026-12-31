//! What a held run reaches ([`pm_agents::Access::Held`]): the run that sees
//! to a client's note. The note is a stranger's text, so the run is held here,
//! by its own token, whatever it was told and whatever it asks for: it looks
//! at the open project and changes it, and nothing else.
//!
//! Everything is closed until it is written down here as open, and an open
//! tool takes only the arguments written beside it. `every_tool_is_answered`
//! fails for a tool, a `pm` call, a control or an edit nobody has answered for.
use crate::{Error, Result};
use serde_json::Value;

/// The access a held run's token grants, as the host names it.
pub const ACCESS: &str = "held";

/// The open tools, `run_script`'s own calls included, with every argument
/// each may be given. Left out on purpose: `path` (a file), `output` (writes
/// one) and whatever starts with `_` (the host's own).
const OPEN: &[(&str, &[&str])] = &[
    ("start_session", &["prompt", "access", "context", "detail"]),
    ("finish_session", &["commit"]),
    ("rollback_changes", &[]),
    (crate::script::TOOL, &["script", "fix", "types", "timeoutSeconds", "label", "keepPartial", "frames"]),
    // Looking.
    ("render_frames", &["times", "width", "measure", "compositionId"]),
    (
        "get_project_state",
        &[
            "layerId", "layerIds", "layerSearch", "layerLimit", "layerOffset", "propertyLimit", "propertyOffset",
            "keyframeLimit", "keyframeOffset", "cueLimit", "cueOffset", "indexOnly", "comments", "compositionId",
        ],
    ),
    ("get_timeline", &["limit", "offset", "compositionId", "cuts"]),
    ("list_media", &["assetId", "limit", "offset", "missingOnly"]),
    ("check_project", &["compositionId"]),
    ("get_3d_scene", &["measure", "pick", "recipes", "target", "time", "written", "compositionId"]),
    ("probe_media", &["assetId", "layerId"]),
    (
        "sample_media_frames",
        &[
            "assetId", "layerId", "times", "count", "auto", "start", "end", "quality", "insets", "measure", "layout",
            "compare", "faces", "luma", "structure", "compositionId",
        ],
    ),
    (
        "media_contact_sheet",
        &["assetId", "layerId", "target", "times", "count", "start", "end", "columns", "compositionId"],
    ),
    (
        "media_waveform",
        &[
            "assetId", "layerId", "start", "end", "image", "width", "minSilence", "silenceThresholdDb", "align",
            "beats", "spans", "levels", "target", "compositionId",
        ],
    ),
    (
        "transcribe_media",
        &[
            "assetId", "layerId", "start", "end", "format", "language", "cursor", "perceive", "compositionId",
            "listen", "at", "word", "words", "context", "query", "exact", "ranges",
        ],
    ),
    ("export_captions", &["layerId", "format", "sentences", "rules", "returnCues", "compositionId"]),
    // Changing.
    ("apply_commands", &["commands", "label", "compositionId", "atomic", "verbose"]),
    (
        "edit_layer_strips",
        &[
            "operation", "layerIds", "at", "delta", "gap", "start", "end", "edge", "anchorId", "placement", "patch",
            "label", "compositionId",
        ],
    ),
    (
        "edit_video",
        &[
            "operation", "layerId", "assetId", "label", "at", "start", "end", "from", "sourceIn", "duration", "speed",
            "gain", "fadeIn", "fadeOut", "compositionId", "heldIds", "ranges", "words", "notes", "cutId", "cutIds",
            "items", "assign",
        ],
    ),
    (
        "edit_3d",
        &[
            "operation", "target", "id", "name", "keepRealWorldScale", "object", "light", "camera", "patch", "scene",
            "preset", "p", "at", "normal", "size", "intensity", "distance", "color", "shot", "start", "duration",
            "degrees", "amount", "from", "to", "on", "on_target", "world", "fog", "terrain", "scatter", "surface",
            "materialIndex", "slot", "map", "temperature", "side", "compositionId",
        ],
    ),
    ("select_layers", &["layerIds", "add", "compositionId"]),
    (
        "generate_captions",
        &["layerIds", "jobId", "style", "label", "fromEdit", "into", "maxWords", "replace", "compositionId"],
    ),
    ("run_command", &["command", "args"]),
    // `run_script`'s own.
    ("script.show", &["ids", "labels"]),
    ("script.state", &["op", "key", "value"]),
    ("script.result", &["op", "id", "page", "value", "budget", "from"]),
    ("script.progress", &["message", "done", "total"]),
    ("script.model", ANY),
    ("script.code3d", ANY),
    ("script.watch", ANY),
    (crate::control_plane::CONTROL, &["op", "args"]),
];
/// Any argument but one that names a place outside the project ([`PLACES`]).
const ANY: &[&str] = &["*"];
/// What no look takes, at any depth: somewhere outside the project.
const PLACES: &[&str] = &["path", "url", "file", "output"];

/// The open controls (`script.control`'s `op`).
const CONTROLS: &[&str] = &[
    "change.begin",
    "change.commit",
    "change.rollback",
    "timeline.ripple",
    "timeline.roll",
    "timeline.slide",
    "timeline.link",
    "timeline.unlink",
    "layers.bounds",
    "context.get",
    "media.wait",
    "script.help",
    "fonts.list",
    "fonts.measure",
];

/// The open edits (`apply_commands`' `type`). Closed: answering or settling a
/// comment, which speaks in the person's name; the person's library of
/// sections; and what an extension keeps on a media item.
const EDITS: &[&str] = &[
    "set_property",
    "replace_keyframes",
    "simplify_keyframes",
    "set_easing",
    "set_expression",
    "set_content",
    "edit_vector",
    "edit_mask",
    "edit_timing",
    "set_layer",
    "set_composition",
    "add_composition",
    "duplicate_composition",
    "rename_composition",
    "delete_composition",
    "open_composition",
    "add_layer",
    "delete_layers",
    "reorder_layer",
    "group_layers",
    "set_smart_controls",
    "stretch_smart_group",
    "ungroup_layers",
    "move_to_group",
    "add_effect",
    "remove_effect",
    "set_effect",
    "set_transition",
    "set_scene_parameter",
    "transform_layers",
    "add_captions",
    "edit_captions",
    "add_svg",
];

/// Whether a held run has `name` at all.
pub(crate) fn open(name: &str) -> bool {
    OPEN.iter().any(|(tool, _)| *tool == name)
}

/// Whether a held run may make this call; the refusal is what it hears.
pub(crate) fn check(name: &str, args: &Value) -> Result<()> {
    let closed = |what: &str| Err(Error::invalid(format!("{what}: {}", pm_agents::launch::CLOSED)));
    let Some((_, keys)) = OPEN.iter().find(|(tool, _)| *tool == name) else {
        return closed(name);
    };
    if let Some(key) = args.as_object().into_iter().flatten().map(|(key, _)| key.as_str())
        .find(|key| *keys != ANY && !keys.contains(key))
    {
        return closed(&format!("{name} with {key}"));
    }
    match name {
        // An edit's `path` is a property of a layer; anywhere else it is a file.
        "apply_commands" => {
            for command in args["commands"].as_array().into_iter().flatten() {
                let read: Value;
                let command = match command.as_str() {
                    Some(text) => {
                        read = serde_json::from_str(text).unwrap_or_default();
                        &read
                    }
                    None => command,
                };
                let kind = command["type"].as_str().unwrap_or_default();
                if !EDITS.contains(&kind) {
                    return closed(&format!("The edit \"{kind}\""));
                }
            }
        }
        crate::control_plane::CONTROL => {
            let op = args["op"].as_str().unwrap_or_default();
            if !CONTROLS.contains(&op) {
                return closed(op);
            }
        }
        // The run's own playhead. Every other command is the person's window.
        "run_command" if args["command"] != "transport.seek" => {
            return closed(&format!("The command {}", args["command"]));
        }
        "edit_layer_strips" | "edit_video" | "edit_3d" | "script.state" | "script.result" => {}
        _ => {
            if let Some(place) = place(args) {
                return closed(&format!("{name} with {place}"));
            }
        }
    }
    Ok(())
}
/// The first of [`PLACES`] named anywhere in `value`.
fn place(value: &Value) -> Option<&str> {
    match value {
        Value::Object(fields) => fields
            .iter()
            .find_map(|(key, value)| if PLACES.contains(&key.as_str()) { Some(key.as_str()) } else { place(value) }),
        Value::Array(items) => items.iter().find_map(place),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
