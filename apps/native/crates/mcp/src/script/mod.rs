//! `run_script`: the main way every agent edits. An agent writes TypeScript
//! against the typed `pm` API (api.d.ts, organised the way an editor works),
//! the script is type-checked in strict mode before anything runs, and each
//! `pm` function is one host tool call made through the session's own
//! dispatch (same access, revision and Undo rules as a direct call).
//!
//! The declarations are generated: effect, transition, layer-type, property
//! and preset names and every effect's parameters come from the running
//! app's registries ([`registry`]), and tool-backed arguments from the
//! catalog's schemas (`ToolArgs`), so they can't drift from what is
//! installed. Agents read a short overview with a catalog summary first and
//! drill into topics (`types: ["effects"]`, `["effect:colorCurves"]`).
mod registry;

use crate::catalog;
use pm_kernel::state::StateSnapshot;
use serde_json::{Value, json};
use std::fmt::Write;

pub use registry::{Registry, entries as visible};

pub const TOOL: &str = "run_script";
const API_DTS: &str = include_str!("api.d.ts");
const API_JS: &str = include_str!("api.js");

/// Everything a run lists besides `run_script`: the seeing tools a script
/// can't replace (`render_frames`, `capture_panel`, `render_effect_lab`),
/// session and project lifecycle, `export_status` for a background export
/// that outlives a turn, and threads. One table holds it with Aero's
/// counterpart of each ([`pm_agents::agent_surface`]), so Aero and MCP
/// agents see the same tools. Every other tool (contact sheets, source
/// samples, waveforms, exports, editing) is reached through `pm` and stays
/// callable by name for legacy external clients.
pub use pm_agents::agent_surface::AGENT_TOOLS;

/// Every host tool the `pm` library calls, in first-use order.
pub fn api_tools() -> Vec<String> {
    static TOOLS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    TOOLS
        .get_or_init(|| {
            let mut out: Vec<String> = vec![];
            for marker in [
                "call(\"",
                "run(\"",
                "parallel(\"",
                "settled(\"",
                "waitFor(\"",
            ] {
                for (at, _) in API_JS.match_indices(marker) {
                    let rest = &API_JS[at + marker.len()..];
                    if let Some(end) = rest.find('"') {
                        let name = &rest[..end];
                        if !out.iter().any(|n| n == name) {
                            out.push(name.to_owned());
                        }
                    }
                }
            }
            out
        })
        .clone()
}

/// The tools a script's `pm` may call for a harness that reaches `allowed`,
/// and `pm.show` / `pm.state` / `pm.result` / `pm.ui`'s pseudo-calls.
pub fn script_tools(allowed: impl Fn(&str) -> bool) -> Vec<String> {
    let mut tools: Vec<String> = api_tools().into_iter().filter(|t| allowed(t)).collect();
    tools.push(crate::session::SCRIPT_SHOW.to_owned());
    tools.push(crate::session::SCRIPT_STATE.to_owned());
    tools.push(crate::session::SCRIPT_RESULT.to_owned());
    tools.push(crate::session::SCRIPT_UI.to_owned());
    tools.push(crate::control_plane::CONTROL.to_owned());
    tools.push(crate::session::SCRIPT_SKILLS.to_owned());
    tools.push(crate::session::SCRIPT_CARD.to_owned());
    tools
}

/// The `types` topics: the static sections of api.d.ts, `registry`, and
/// `effect:<id>` / `transition:<id>` for each installed one.
fn sections() -> Vec<(&'static str, &'static str)> {
    let mut out = vec![];
    let mut rest = API_DTS;
    while let Some(at) = rest.find("// #topic ") {
        let after = &rest[at + "// #topic ".len()..];
        let name_end = after.find('\n').unwrap_or(after.len());
        let name = &after[..name_end];
        let body = &after[name_end..];
        let end = body.find("// #topic ").unwrap_or(body.len());
        out.push((name.trim(), body[..end].trim_matches('\n')));
        rest = &body[end..];
    }
    out
}

/// `interface ToolArgs` for every tool api.d.ts names as `ToolArgs["…"]`,
/// from the catalog's input schemas.
fn tool_args() -> &'static str {
    static ARGS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ARGS.get_or_init(|| {
        let mut names: Vec<&str> = API_DTS
            .match_indices("ToolArgs[\"")
            .filter_map(|(at, tag)| {
                let rest = &API_DTS[at + tag.len()..];
                rest.find('"').map(|end| &rest[..end])
            })
            .collect();
        names.sort();
        names.dedup();
        let mut out = String::from(
            "/** Arguments of the host tools some pm functions take whole (from the catalog's schemas). */\ninterface ToolArgs {\n",
        );
        for name in names {
            let schema = catalog::spec(name).map_or(Value::Null, |s| s["inputSchema"].clone());
            let _ = writeln!(out, "  {name}: {};", ts_type(&schema, 1, ""));
        }
        out.push_str("}\n");
        out
    })
}

fn cache_key(text: &str, data: &Value) -> u64 {
    let mut h: u64 = 0x517c_c1b7_2722_0a95 ^ (text.len() as u64);
    for b in text.as_bytes() {
        h = (h.rotate_left(5) ^ u64::from(*b)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    let ext_count = data["effects"].as_array().map_or(0, Vec::len) as u64;
    let tr_count = data["transitions"].as_array().map_or(0, Vec::len) as u64;
    h ^ ext_count.rotate_left(17) ^ tr_count.rotate_left(31)
}

/// The full declarations the checker uses.
pub fn declarations(registry: &Registry) -> String {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Vec<(u64, usize, String)>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let key = cache_key(&registry.declarations, &registry.data);
    let len = registry.declarations.len();
    if let Ok(guard) = cache.lock()
        && let Some((_, _, hit)) = guard.iter().find(|(k, l, _)| *k == key && *l == len)
    {
        return hit.clone();
    }
    let full = format!("{}\n{}\n{API_DTS}", registry.declarations, tool_args());
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 8 {
            guard.remove(0);
        }
        guard.push((key, len, full.clone()));
    }
    full
}

/// One effect's or transition's parameters as an add call.
fn entry_topic(kind: &str, row: &Value) -> String {
    let id = row["id"].as_str().unwrap_or("");
    let mut out = format!(
        "// {} — {}{}\n",
        row["label"].as_str().unwrap_or(id),
        row["description"].as_str().unwrap_or(""),
        if row["extension"] == true {
            " (extension)"
        } else {
            ""
        }
    );
    let call = if kind == "effect" {
        format!("await pm.effects.add(layer, {}, {{", json!(id))
    } else {
        format!(
            "await pm.transitions.set(clip, \"in\", {}, {{ duration: 0.5, params: {{",
            json!(id)
        )
    };
    out.push_str(&call);
    let params = row["params"].as_array().cloned().unwrap_or_default();
    if params.is_empty() {
        out.push_str(" }");
    }
    for p in &params {
        let mut notes = vec![p["label"].as_str().unwrap_or("").to_owned()];
        match p["type"].as_str() {
            Some("toggle") => notes.push("boolean".into()),
            Some("color") => notes.push("\"#RRGGBB\"".into()),
            Some("layer") => notes.push("LayerId".into()),
            Some("asset") => notes.push("MediaId".into()),
            Some("path") => notes.push("{ layer, path }".into()),
            _ => {}
        }
        if let Some(unit) = p["unit"].as_str().filter(|u| !u.is_empty()) {
            notes.push(unit.into());
        }
        if let (Some(min), Some(max)) = (p["min"].as_f64(), p["max"].as_f64()) {
            notes.push(format!("{min}–{max}"));
        }
        if let Some(options) = p["options"].as_array() {
            notes.push(
                options
                    .iter()
                    .map(|o| format!("{} {}", o["value"], o["label"].as_str().unwrap_or("")))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        let _ = write!(
            out,
            "\n  {}: {}, // {}",
            p["key"].as_str().unwrap_or(""),
            p["default"],
            notes.join(" · ")
        );
    }
    if !params.is_empty() {
        out.push_str("\n}");
    }
    out.push_str(if kind == "effect" { ");" } else { " } });" });
    out
}

const LOOP_EXAMPLE: &str = r#"// Example: understand, assemble, tighten, finish, review.
const files = await pm.media.understand();
const talk = files.find((f) => f.transcript && f.video)!;
const [clip] = await pm.timeline.assemble([{ media: talk.asset }]);
const t = await pm.timeline.tighten(clip);
await pm.captions.generate(t.clips, { style: "boxed" });
await pm.color.grade(t.clips, { look: "cinematic" });
await pm.text.title("Anne McClain", { kind: "lowerThird", subtitle: "NASA astronaut", at: 4 });
const music = files.find((f) => f.kind === "audio");
if (music) await pm.audio.duck(await pm.audio.bed(music.asset));
await pm.audio.mixLoudness({ target: -16 });
const review = await pm.review();
pm.show(...review.findings.flatMap((f) => f.frames));
const vertical = await pm.compositions.variant({ name: "Vertical", width: 1080, height: 1920 });
return { removed: t.summary, findings: review.findings.map((f) => f.message), loudness: review.loudness, vertical };"#;

/// Compact namespace index included in `start_session` (~450 B).
pub fn namespace_index() -> Value {
    json!({
        "drillIn": "run_script({ types: [\"compact\"|\"overview\"|\"control\"|\"<namespace>\"|\"effect:<id>\"] })",
        "edit": ["project", "compositions", "layers", "properties", "keyframes", "effects", "transitions", "timeline", "color", "audio", "captions", "text", "media", "review", "look", "markers", "scene3d", "exports", "commands", "extensions", "change", "context"],
        "control": ["tools", "layout", "workspace", "theme", "chrome", "keymap", "viewport", "timelineUi", "fonts", "panels", "controls", "ui"],
    })
}

/// Ultra-compact discovery digest (< 1,500 B; >=10x smaller than `overview`).
pub fn compact_overview(registry: &Registry) -> String {
    let fx_count = registry.data["effects"].as_array().map_or(0, Vec::len);
    let tr_count = registry.data["transitions"].as_array().map_or(0, Vec::len);
    let lt_count = registry.data["layerTypes"].as_array().map_or(0, Vec::len);
    format!(
        "Powermove `pm` compact index (strict TS; 1 Undo step/script; atomic rollback unless keepPartial:true).\n\
Edit: project, compositions, layers, properties, keyframes, effects ({fx_count}), transitions ({tr_count}), layerTypes ({lt_count}), timeline(+ripple/roll/slide/link/unlink), color, audio, captions, text, media(+wait), review, look, markers, scene3d, exports(video/status/project), commands, extensions, change, context.\n\
Control: tools(get/set/list/Defaults), layout(get/set/movePanel/tabWith/setSizes/collapse/maximize/open/close/popout/dockFloating), workspace(list/get/activate/create/update/rename/duplicate/delete/reset/exportJson/importJson/applyPreset), theme(get/setMode/patch/applyCss/reset), chrome(toolbar/panelHeaders/statusBar/timeline), keymap(get/presets/setPreset/bind/unbind/conflicts/set), viewport, timelineUi, fonts(list/measure), panels(+slots/listRegistered/replace/restore), controls(inventory/get/set/setMany/preset/mount/unmount/reset), ui.\n\
Drill in: run_script({{ types: [\"overview\"|\"control\"|\"effects\"|\"effect:<id>\"|\"<ns>\"] }}) or pm.help(topic)."
    )
}
/// Planned `NotYetBuilt` stubs extracted from `api.d.ts`, served through
/// `types: ["roadmap"]` / `pm.help("roadmap")` instead of cluttering `overview`.
pub fn roadmap() -> String {
    let mut out = String::from(
        "Planned `pm` capabilities (typed as NotYetBuilt stubs; not yet implemented):\n",
    );
    for line in API_DTS.lines() {
        let trimmed = line.trim();
        if let Some((_, rest)) = trimmed
            .strip_prefix("const ")
            .and_then(|r| r.split_once(": NotYetBuilt<\""))
        {
            let desc = rest.strip_suffix("\">;").unwrap_or(rest);
            let _ = writeln!(out, "  - {desc}");
        }
    }
    out
}

/// The short start: how to use scripts, every namespace's functions, the
/// installed catalog with one line each, and a loop.
pub fn overview(registry: &Registry) -> String {
    let mut out = String::from(
        "Powermove `pm` API (strict TypeScript; errors abort before running). One Undo step per script; failures roll back atomically (keepPartial: true opts out). Promise.all runs slow reads together.\n\
         Drill in: types [\"effects\"|\"effect:<id>\"|\"timeline\"|\"captions\"|\"commands-raw\"|\"roadmap\"|\"all\"] or pm.help(topic).\n\n",
    );
    // Namespaces, one signature per line (from api.d.ts). NotYetBuilt stubs
    // live under `pm.help("roadmap")` / `types: ["roadmap"]` instead of here.
    let mut namespace = String::new();
    let mut in_const_ns = false;
    let mut in_control = false;
    for line in API_DTS.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("// #topic results") {
            break;
        }
        if trimmed == "// #topic extensions" {
            out.push_str(
                "pm.extensions: validateEffect, updateSvg, publish, fork, rebase, store.*\n\
                 pm.panels: layout, setLayout, open, state, interact, pointer, begin, build, workspace, inspect*, slots, listRegistered, replace, restore\n\
                 pm.edit(commands, opts?)\n\
                 pm.ui: surfaces(), read(id), act(...), place(id, placement), bind(...), present(...), presented()\n\
                 Control (types [\"control\"|\"tools\"|\"layout\"|\"workspace\"|\"theme\"|\"chrome\"|\"keymap\"|\"viewport\"|\"timelineUi\"|\"fonts\"|\"controls\"]):\n\
                 pm.{tools,layout,workspace,theme,chrome,keymap,viewport,timelineUi,fonts,controls}\n",
            );
            in_control = true;
            continue;
        }
        if in_control {
            continue;
        }
        if trimmed.contains(": NotYetBuilt<") {
            continue;
        }
        if let Some(name) = trimmed
            .strip_prefix("namespace ")
            .and_then(|r| r.strip_suffix(" {"))
        {
            in_const_ns = false;
            namespace = if line.starts_with("    ") {
                format!("{}.{name}", namespace.split('.').next().unwrap_or(""))
            } else {
                name.to_owned()
            };
            let _ = writeln!(out, "pm.{namespace}:");
        } else if let Some(name) = trimmed
            .strip_prefix("const ")
            .and_then(|r| r.strip_suffix(": {"))
        {
            in_const_ns = true;
            namespace = name.to_owned();
            let _ = writeln!(out, "pm.{namespace}:");
        } else if in_const_ns && trimmed == "};" {
            in_const_ns = false;
        } else if let Some(sig) = trimmed.strip_prefix("function ") {
            if line.starts_with("  function") {
                let _ = writeln!(out, "pm.{sig}");
            } else {
                let _ = writeln!(out, "  {sig}");
            }
        } else if in_const_ns
            && !trimmed.is_empty()
            && !trimmed.starts_with("//")
            && !trimmed.starts_with("/*")
            && !trimmed.starts_with('*')
            && trimmed.contains('(')
        {
            let _ = writeln!(out, "  {trimmed}");
        }
    }
    out.push_str("\nInstalled effects by category (pm.effects.describe(id) or types [\"effect:<id>\"] for parameters):\n");
    let effects = registry.data["effects"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut categories: Vec<&str> = effects
        .iter()
        .filter_map(|e| e["category"].as_str())
        .collect();
    categories.sort();
    categories.dedup();
    for category in categories {
        let _ = writeln!(out, "  {category}:");
        for e in effects.iter().filter(|e| e["category"] == category) {
            let _ = writeln!(
                out,
                "    {} — {}{}",
                e["id"].as_str().unwrap_or(""),
                e["description"].as_str().unwrap_or(""),
                if e["extension"] == true {
                    " (extension)"
                } else {
                    ""
                }
            );
        }
    }
    out.push_str("Transitions:\n");
    for t in registry.data["transitions"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let _ = writeln!(
            out,
            "  {} — {}",
            t["id"].as_str().unwrap_or(""),
            t["description"].as_str().unwrap_or("")
        );
    }
    out.push_str("Caption presets:\n");
    for p in registry.data["presets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["kind"] == "caption")
    {
        let _ = writeln!(
            out,
            "  {} — {}",
            p["id"].as_str().unwrap_or(""),
            p["description"].as_str().unwrap_or("")
        );
    }
    let eases: Vec<&str> = registry.data["presets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["kind"] == "ease")
        .filter_map(|p| p["id"].as_str())
        .collect();
    let _ = writeln!(out, "Ease presets: {}", eases.join(", "));
    let _ = writeln!(
        out,
        "Layer types: {}",
        registry.data["layerTypes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    );
    out.push('\n');
    out.push_str(LOOP_EXAMPLE);
    out.push('\n');
    out
}

/// The text of one `types` topic, or why there is none.
pub fn topic(registry: &Registry, name: &str) -> Result<String, String> {
    match name {
        "compact" | "overview-compact" => return Ok(compact_overview(registry)),
        "overview" => return Ok(overview(registry)),
        "all" => return Ok(declarations(registry)),
        "roadmap" => return Ok(roadmap()),
        "control" => {
            let secs = sections();
            let joined: Vec<&str> = [
                "tools", "layout", "workspace", "theme", "chrome", "keymap", "viewport",
                "timelineUi", "fonts", "controls",
            ]
            .iter()
            .filter_map(|t| secs.iter().find(|(n, _)| n == t).map(|(_, b)| *b))
            .collect();
            return Ok(joined.join("\n\n"));
        }
        "registry" | "effects" => {
            return Ok(if name == "effects" {
                format!(
                    "{}\n\n{}",
                    sections()
                        .iter()
                        .find(|(n, _)| *n == "effects")
                        .map_or("", |(_, b)| b),
                    registry.declarations
                )
            } else {
                registry.declarations.clone()
            });
        }
        "toolargs" => return Ok(tool_args().to_owned()),
        _ => {}
    }
    for (kind, list) in [("effect", "effects"), ("transition", "transitions")] {
        if let Some(id) = name.strip_prefix(&format!("{kind}:")) {
            let rows = registry.data[list].as_array().cloned().unwrap_or_default();
            return rows
                .iter()
                .find(|r| r["id"] == id)
                .map(|r| entry_topic(kind, r))
                .ok_or_else(|| {
                    format!(
                        "No {kind} \"{id}\". Installed: {}.",
                        rows.iter()
                            .filter_map(|r| r["id"].as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                });
        }
    }
    sections()
        .into_iter()
        .find(|(n, _)| *n == name)
        .map(|(_, body)| body.to_owned())
        .or_else(|| member(name.strip_prefix("pm.").unwrap_or(name)))
        .ok_or_else(|| {
            format!(
                "No topic \"{name}\". Topics: overview, all, {}, effect:<id>, transition:<id>, or any pm namespace, function or type by name (skills, review, cuts, TightenOptions).",
                topics().join(", ")
            )
        })
}

/// A namespace, function or type declared in api.d.ts, by name ("skills",
/// "review", "timeline.tighten", "TightenOptions"): its declaration with the
/// doc comment above it.
fn member(name: &str) -> Option<String> {
    let last = name.rsplit('.').next().filter(|n| !n.is_empty())?;
    let lines: Vec<&str> = API_DTS.lines().collect();
    let starts = |t: &str| {
        t.strip_prefix("namespace ")
            .or_else(|| t.strip_prefix("function "))
            .or_else(|| t.strip_prefix("interface "))
            .or_else(|| t.strip_prefix("type "))
            .or_else(|| t.strip_prefix("const "))
            .is_some_and(|r| {
                r.starts_with(last) && r[last.len()..].starts_with([' ', '(', '<', ':', '{', '='])
            })
    };
    let mut out = vec![];
    for (i, line) in lines.iter().enumerate() {
        if !starts(line.trim()) {
            continue;
        }
        // The doc comment right above.
        let mut top = i;
        while top > 0 && {
            let t = lines[top - 1].trim();
            t.starts_with("/**")
                || t.starts_with('*')
                || t.starts_with("//") && !t.starts_with("// #topic")
        } {
            top -= 1;
        }
        // A namespace or an interface runs to its closing brace.
        let mut end = i;
        if line.trim_end().ends_with('{') {
            let indent = line.len() - line.trim_start().len();
            while end + 1 < lines.len() {
                end += 1;
                let l = lines[end];
                if l.trim_start().starts_with('}') && l.len() - l.trim_start().len() == indent {
                    break;
                }
            }
        }
        out.push(lines[top..=end].join("\n"));
    }
    (!out.is_empty()).then(|| out.join("\n\n"))
}

/// Every named topic.
pub fn topics() -> Vec<&'static str> {
    let mut out: Vec<&str> = sections().into_iter().map(|(n, _)| n).collect();
    out.push("compact");
    out.push("control");
    out.push("roadmap");
    out.push("toolargs");
    out
}

/// The JavaScript a script's `pm` is: the registry and help text, then the
/// library.
pub fn library(registry: &Registry) -> String {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Vec<(u64, usize, String)>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let key = cache_key(&registry.declarations, &registry.data);
    let len = registry.declarations.len();
    if let Ok(guard) = cache.lock()
        && let Some((_, _, hit)) = guard.iter().find(|(k, l, _)| *k == key && *l == len)
    {
        return hit.clone();
    }
    let out = format!(
        "{{\nconst __registry = {};\n{API_JS}\n}}",
        registry.data,
    );
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 8 {
            guard.remove(0);
        }
        guard.push((key, len, out.clone()));
    }
    out
}

type StateRegKey = (usize, usize, Option<String>);
type StateRegEntry = (
    StateRegKey,
    std::sync::Arc<std::collections::BTreeMap<String, Vec<pm_kernel::state::Registration>>>,
    std::sync::Arc<std::collections::BTreeMap<String, pm_kernel::state::ExtensionEntry>>,
    Registry,
);

/// The live registry for `project`.
pub fn registry(state: &StateSnapshot, project: Option<&str>) -> Registry {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Vec<StateRegEntry>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let key = (
        std::sync::Arc::as_ptr(&state.registries) as usize,
        std::sync::Arc::as_ptr(&state.extensions) as usize,
        project.map(str::to_owned),
    );
    if let Ok(guard) = cache.lock()
        && let Some((_, regs, exts, reg)) = guard.iter().find(|(k, r, e, _)| {
            k == &key
                && std::sync::Arc::ptr_eq(r, &state.registries)
                && std::sync::Arc::ptr_eq(e, &state.extensions)
        })
    {
        let _ = (regs, exts);
        return reg.clone();
    }
    let reg = registry::generate(state, project);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 16 {
            guard.remove(0);
        }
        guard.push((
            key,
            state.registries.clone(),
            state.extensions.clone(),
            reg.clone(),
        ));
    }
    reg
}

/// The tool's listing: short pointer to `types: ["overview"]` (the full
/// installed catalog lives in `overview` rather than in every `tools/list`).
pub fn spec_for(registry: &Registry) -> Value {
    let effect_count = registry.data["effects"]
        .as_array()
        .map_or(0, Vec::len);
    let transition_count = registry.data["transitions"]
        .as_array()
        .map_or(0, Vec::len);
    json!({
        "name": TOOL,
        "description": format!(
            "Edit and read the project by running one TypeScript script against the typed `pm` API: the main way to make any change (cuts, layers, effects, colour, keyframes, text, captions, audio, transitions, markers, media, exports, extensions, panels). \
             The script is type-checked in strict mode first: a wrong name, id kind or parameter is reported with the valid options and nothing runs. \
             Call with types: [\"overview\"] once to read every pm function and the full installed catalog ({effect_count} effects, {transition_count} transitions, caption/ease presets, layer types); drill in with types: [\"effect:<id>\"], a namespace, or [\"roadmap\"]. \
             Reads (pm.media.probe/waveform/transcribe) run in parallel with Promise.all; `pm.show(...)` hands frames back as images; `pm.state` keeps small notes across this run's scripts and sessions; `text(...)` logs; `return` a small value. No network, files, timers or modules. \
             Everything the script changes is one Undo step; on a runtime error, timeout or refusal its changes roll back atomically by default (pass keepPartial: true to keep earlier changes). \
             Limits: {DEFAULT_SECONDS}s by default (timeoutSeconds up to {MAX_SECONDS}), 64 KB of source, 128 MB of heap, 2000 calls, 16 KB of output."
        ),
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "script": {"type": "string", "minLength": 1, "maxLength": 65536, "description": "TypeScript: the body of an async function (top-level await and return work)."},
                "types": {"type": "array", "items": {"type": "string", "minLength": 1, "maxLength": 80}, "minItems": 1, "maxItems": 8, "description": "Instead of running: the declarations of these topics: overview, all, roadmap, a namespace (project, compositions, layers, timeline, properties, keyframes, effects, color, transitions, presets, text, captions, media, audio, markers, scene3d, exports, commands, extensions, panels, controls, ui, results, commands-raw, registry, toolargs), effect:<id> or transition:<id>."},
                "timeoutSeconds": {"type": "integer", "minimum": 1, "maximum": MAX_SECONDS, "description": format!("Wall time limit; default {DEFAULT_SECONDS}.")},
                "label": {"type": "string", "maxLength": 80, "description": "The Undo step's name."},
                "keepPartial": {"type": "boolean", "default": false, "description": "Keep changes applied before an error instead of rolling back atomically."}
            }
        }
    })
}
/// The listing without a project (built-in registry only).
pub fn spec() -> Value {
    spec_for(&registry(&StateSnapshot::seeded(), None))
}
pub const DEFAULT_SECONDS: u64 = 300;
pub const MAX_SECONDS: u64 = 1800;

/// A property name as a TypeScript key.
fn key(name: &str) -> String {
    if !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit())
    {
        name.to_owned()
    } else {
        Value::String(name.to_owned()).to_string()
    }
}

/// A JSON schema as a strict TypeScript type (no `any`): ids named by their
/// property are branded.
pub fn ts_type(schema: &Value, depth: usize, name: &str) -> String {
    match name {
        "layerId" | "anchorId" => return "LayerId".into(),
        "layerIds" => return "readonly LayerId[]".into(),
        "assetId" => return "MediaId".into(),
        "assetIds" => return "readonly MediaId[]".into(),
        "compositionId" => return "CompositionId".into(),
        _ => {}
    }
    if depth > 8 || schema.is_null() {
        return "Json".into();
    }
    if let Some(values) = schema["enum"].as_array() {
        return values
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join(" | ");
    }
    if let Some(constant) = schema.get("const") {
        return constant.to_string();
    }
    for k in ["oneOf", "anyOf"] {
        if let Some(variants) = schema[k].as_array() {
            return variants
                .iter()
                .map(|v| ts_type(v, depth + 1, ""))
                .collect::<Vec<_>>()
                .join(" | ");
        }
    }
    let one = |kind: &str| -> String {
        match kind {
            "string" => "string".into(),
            "number" | "integer" => "number".into(),
            "boolean" => "boolean".into(),
            "null" => "null".into(),
            "array" => {
                let item = schema
                    .get("items")
                    .map_or("Json".into(), |items| ts_type(items, depth + 1, ""));
                format!("readonly ({item})[]")
            }
            "object" => object(schema, depth),
            _ => "Json".into(),
        }
    };
    match &schema["type"] {
        Value::String(kind) => one(kind),
        Value::Array(kinds) => kinds
            .iter()
            .filter_map(Value::as_str)
            .map(one)
            .collect::<Vec<_>>()
            .join(" | "),
        _ if schema["properties"].is_object() => object(schema, depth),
        _ => "Json".into(),
    }
}
fn object(schema: &Value, depth: usize) -> String {
    let Some(properties) = schema["properties"].as_object().filter(|p| !p.is_empty()) else {
        return "{ [key: string]: Json }".into();
    };
    let required: Vec<&str> = schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let indent = "  ".repeat(depth + 1);
    let mut fields: Vec<String> = properties
        .iter()
        .map(|(name, value)| {
            let optional = if required.contains(&name.as_str()) {
                ""
            } else {
                "?"
            };
            format!(
                "{indent}{}{optional}: {};",
                key(name),
                ts_type(value, depth + 1, name)
            )
        })
        .collect();
    if schema["additionalProperties"] != false {
        fields.push(format!("{indent}[key: string]: Json | undefined;"));
    }
    format!("{{\n{}\n{}}}", fields.join("\n"), "  ".repeat(depth))
}

#[cfg(test)]
mod tests;
