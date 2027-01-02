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
use pm_environment::words::local;
use pm_kernel::state::StateSnapshot;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write;

pub use registry::{Registry, entries as visible};

pub const TOOL: &str = "run_script";
/// In the words of this computer.
type Said = std::sync::LazyLock<std::borrow::Cow<'static, str>>;
pub(crate) static API_DTS: Said = Said::new(|| local(include_str!("api.d.ts")));
static API_JS: Said = Said::new(|| local(concat!(include_str!("geometry.js"), "\n", include_str!("api.js"))));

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
    tools.push(crate::session::SCRIPT_MODEL.to_owned());
    tools.push(crate::session::SCRIPT_CODE3D.to_owned());
    tools.push(crate::session::SCRIPT_PROGRESS.to_owned());
    tools.push(crate::session::SCRIPT_WATCH.to_owned());
    tools.push(crate::session::SCRIPT_CUTOUT.to_owned());
    tools
}

/// The `types` topics: the static sections of api.d.ts, `registry`, and
/// `effect:<id>` / `transition:<id>` for each installed one.
fn sections() -> Vec<(&'static str, &'static str)> {
    let mut out = vec![];
    let mut rest: &str = &API_DTS;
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
    let full = format!("{}\n{}\n{}", registry.declarations, tool_args(), *API_DTS);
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
    let call = if kind == "effect" && id.starts_with("audio.") {
        format!("await pm.audio.effects.add(clip | \"master\", {}, {{", json!(id))
    } else if kind == "effect" {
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
const title = await pm.text.title("Anne McClain", { kind: "lowerThird", subtitle: "NASA astronaut", at: 4 });
await pm.layers.agentGroup([title.text, title.subtitle!, title.bar!], "Anne McClain", [
  { layer: title.text, path: "c.text", label: "Name" },
  { layer: title.subtitle!, path: "c.text", label: "Role" },
  { layer: title.bar!, path: "c.color", label: "Bar color" }
]);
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
        "edit": ["project", "compositions", "layers", "properties", "keyframes", "shapes", "effects", "transitions", "timeline", "color", "audio", "captions", "text", "media", "review", "look", "comments", "model", "scene", "scene3d", "geometry", "exports", "commands", "extensions", "change", "context"],
        "control": ["tools", "layout", "layouts", "theme", "chrome", "keymap", "viewport", "timelineUi", "fonts", "panels", "controls", "ui"],
    })
}

/// Ultra-compact discovery digest (< 1,500 B; >=10x smaller than `overview`).
pub fn compact_overview(registry: &Registry) -> String {
    let fx_count = registry.data["effects"].as_array().map_or(0, Vec::len);
    let tr_count = registry.data["transitions"].as_array().map_or(0, Vec::len);
    let lt_count = registry.data["layerTypes"].as_array().map_or(0, Vec::len);
    format!(
        "Powermove `pm` compact index (strict TS; 1 Undo step/script; atomic rollback unless keepPartial:true).\n\
Edit: project, compositions, layers, properties, keyframes, shapes(svg/draw/morph/animate), effects ({fx_count}), transitions ({tr_count}), layerTypes ({lt_count}), timeline(+ripple/roll/slide/link/unlink), color, audio, captions, text, media(+wait), review, watch, look, comments, model, scene, scene3d, geometry, exports(video/status/project), commands, extensions(+staging), change, context.\n\
Control: tools(get/set/list/Defaults), layout(get/set/movePanel/tabWith/setSizes/collapse/maximize/open/close/popout/dockFloating), layouts(list/get/activate/create/update/rename/duplicate/delete/reset/export/import/exportJson/importJson), theme(get/setMode/patch/applyCss/reset), chrome(toolbar/home/projectTitle/projectMenu/settingsButton/panelHeaders/statusBar/timeline), keymap(get/bind/unbind/conflicts/set), viewport, timelineUi, fonts(list/measure), panels(+slots/listRegistered/replace/restore), controls(inventory/get/set/setMany/mount/unmount/reset; chrome.* rails/timeline:mode), ui.\n\
Drill in: run_script({{ types: [\"overview\"|\"control\"|\"effects\"|\"effect:<id>\"|\"<ns>\"] }}) or pm.help(topic). Verify UI: capture_panel(\"window\"|\"toolbar\")."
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

/// pm.review's result as the overview names it (every field is in api.d.ts's
/// `Review`; a test keeps the two together).
pub const REVIEW_FIELDS: &str = "→ { ok, verdict, findings, joins, loudness: { integratedLufs, deliveryLufs, truePeakDb, loudnessRangeLu, peakDb, target } }";

/// How `pm.make3d` is called; the language's own page follows it, so a 3D
/// request needs no other read.
const MAKE3D: &str = r##"pm.make3d(name, code | [["old", "new"]], { cam?: [around°, up°, zoom] | { from, to, fov } | a list of { t, angle, from, to }, light?: "studio"|"dark"|"night"|"noon"|"sunset"|"overcast"|"dusk", bg?, at?, start?, duration? }): any 3D model, effect or simulation, with its camera and lights; no reading first. pm.read3d(name) reads its code.
  await pm.make3d("Fox", `b = solid(p => smin(length(p) - 1, length(p - [0, .9, .5]) - .55, .3))
  fur(b, { len: .3, color: #a5521f, tip: #f0c090 })`, { cam: [30, 12] })
"##;

/// The option interfaces of the editing calls, whose fields the overview
/// lists.
const OPTION_SHAPES: [&str; 7] = ["TightenOptions", "CutChange", "CutOptions", "ReviewOptions", "WatchOptions", "WordsOptions", "WaveformOptions"];

/// The field names of `interface <name> { ... }` in api.d.ts (`?` marks an
/// optional one), comments left out.
fn interface_fields(name: &str) -> Vec<String> {
    let head = format!("interface {name} {{");
    let Some(start) = API_DTS.find(&head) else {
        return vec![];
    };
    let body = &API_DTS[start + head.len()..];
    let mut fields = vec![];
    let mut depth = 0i32;
    let mut token = String::new();
    let (mut prev, mut chars) = (' ', body.char_indices().peekable());
    while let Some((i, c)) = chars.next() {
        if body[i..].starts_with("/*") {
            let end = body[i..].find("*/").map_or(body.len(), |e| i + e + 2);
            while chars.peek().is_some_and(|(j, _)| *j < end) {
                chars.next();
            }
            continue;
        }
        match c {
            '}' if depth == 0 => break,
            '{' | '(' | '[' | '<' => depth += 1,
            '>' if prev == '=' => {}
            '}' | ')' | ']' | '>' => depth -= 1,
            ':' if depth == 0 => {
                let name = token.trim();
                if !name.is_empty() && name.trim_end_matches('?').chars().all(|c| c.is_alphanumeric() || c == '_') {
                    fields.push(name.to_owned());
                }
                token.clear();
            }
            ';' | '\n' if depth == 0 => token.clear(),
            _ if depth == 0 => token.push(c),
            _ => {}
        }
        prev = c;
    }
    fields
}

/// The functions `namespace <name>` declares in api.d.ts, by name.
fn function_names(name: &str) -> Vec<&'static str> {
    API_DTS
        .lines()
        .skip_while(|l| l.trim() != format!("namespace {name} {{"))
        .take_while(|l| *l != "  }")
        .filter_map(|l| l.trim().strip_prefix("function ")?.split(['(', '<']).next())
        .collect()
}

/// Namespaces the overview lists by function name only; `types: ["<name>"]`
/// has their signatures and rules.
const NAMED_ONLY: [&str; 3] = ["comments", "geometry", "sharing"];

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
    let mut in_modeling = false;
    for line in API_DTS.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("// #topic results") {
            break;
        }
        if trimmed.starts_with("// #topic ") {
            in_modeling = matches!(trimmed, "// #topic model" | "// #topic scene" | "// #topic make3d");
            if trimmed == "// #topic make3d" {
                out.push_str(MAKE3D);
                pm_code3d::GUIDE.lines().for_each(|line| out.extend(["  ", line, "\n"]));
            }
            if trimmed == "// #topic model" {
                out.push_str("Exact solid parts: pm.model, pm.scene (types [\"model\",\"scene\"])\n");
            }
        }
        if in_modeling { continue; }
        if trimmed == "// #topic extensions" {
            out.push_str(
                "pm.extensions: staging, validateEffect, updateSvg, publish, fork, rebase, store.*\n\
                 pm.panels: layout, setLayout, open, state, interact, pointer, begin, build, workspace, inspect*, slots, listRegistered, replace, restore\n\
                 pm.edit(commands, opts?)\n\
                 pm.ui: tree(opts?), surfaces(), read(id), act(...), place(id, placement), bind(...), present(...), presented()\n\
                 Control (types [\"control\"|\"tools\"|\"layout\"|\"layouts\"|\"theme\"|\"chrome\"|\"keymap\"|\"viewport\"|\"timelineUi\"|\"fonts\"|\"controls\"]):\n\
                 pm.{tools,layout,layouts,theme,chrome,keymap,viewport,timelineUi,fonts,controls} (mount chrome.topBar/bottomBar/leftRail/rightRail; capture_panel(\"window\"|\"toolbar\"))\n",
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
            if NAMED_ONLY.contains(&name) {
                let _ = writeln!(out, "pm.{name} (types [\"{name}\"]): {}", function_names(name).join(", "));
            } else {
                let _ = writeln!(out, "pm.{namespace}:");
            }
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
            if NAMED_ONLY.contains(&namespace.as_str()) && line.starts_with("    ") {
                continue;
            }
            if line.starts_with("  function") {
                let _ = writeln!(out, "pm.{sig}");
                // The fields agents misname (w247: `review.loudness.integrated`
                // and `.lufs` read undefined), said where review is listed.
                if sig.starts_with("review(") {
                    let _ = writeln!(out, "  {REVIEW_FIELDS}");
                }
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
    // The editing calls' option fields (w246: agents cast `as any` for
    // fields the signatures above don't show).
    out.push_str("\nOption fields (types [\"<Name>\"] documents each):\n");
    for name in OPTION_SHAPES {
        let fields = interface_fields(name);
        if !fields.is_empty() {
            let _ = writeln!(out, "  {name}: {}", fields.join(", "));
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
    // Audio effects by id only; types ["effect:<id>"] describes one.
    let audio: Vec<&str> = registry.data["audioEffects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e["id"].as_str())
        .collect();
    let _ = writeln!(
        out,
        "Audio effects (pm.audio.effects on a clip or \"master\"; types [\"effect:<id>\"]): {}",
        audio.join(", ")
    );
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

fn dts_block(start_marker: &str, end_marker: &str) -> &'static str {
    let Some(start) = API_DTS.find(start_marker) else {
        return "";
    };
    let rest = &API_DTS[start + start_marker.len()..];
    let end = rest.find(end_marker).unwrap_or(rest.len());
    rest[..end].trim_matches('\n')
}

/// What it takes to write a panel, on one page.
pub const PANEL_API: &str = include_str!("panel-api.md");

/// The text of one `types` topic, or why there is none.
pub fn topic(registry: &Registry, name: &str) -> Result<String, String> {
    match name {
        "compact" | "overview-compact" => return Ok(compact_overview(registry)),
        "overview" => return Ok(overview(registry)),
        "all" => return Ok(declarations(registry)),
        "roadmap" => return Ok(roadmap()),
        "panel-api" | "panels-api" | "powermove/live" | "panel" => return Ok(PANEL_API.into()),
        "control" => {
            let secs = sections();
            let layout_types = dts_block("// #layout-types", "// #end-layout-types");
            let control_types = dts_block("// #controls-types", "// #end-controls-types");
            let joined: Vec<String> = [
                "tools", "layout", "layouts", "theme", "chrome", "keymap", "viewport",
                "timelineUi", "fonts", "controls",
            ]
            .iter()
            .filter_map(|t| {
                let body = secs.iter().find(|(n, _)| n == t).map(|(_, b)| *b)?;
                match *t {
                    "layout" if !layout_types.is_empty() => {
                        Some(format!("{layout_types}\n\n{body}"))
                    }
                    "controls" if !control_types.is_empty() => {
                        Some(format!("{control_types}\n\n{body}"))
                    }
                    _ => Some(body.to_owned()),
                }
            })
            .collect();
            return Ok(joined.join("\n\n"));
        }
        "registry" | "effects" => {
            return Ok(if name == "effects" {
                // One line an effect: every parameter's own text is long, and
                // one effect is what a script goes on to use.
                let rows: Vec<String> = registry.data["effects"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|row| effect_line(row, false))
                    .collect();
                format!(
                    "{}\n\n// Installed, with the keys of their parameters. One in full, with ranges and options: types [\"effect:<id>\"].\n{}",
                    sections()
                        .iter()
                        .find(|(n, _)| *n == "effects")
                        .map_or("", |(_, b)| b),
                    rows.join("\n")
                )
            } else {
                registry.declarations.clone()
            });
        }
        "toolargs" => return Ok(tool_args().to_owned()),
        "EffectParams" => {
            return Ok("Each effect's parameters are their own topic: \"effect:<id>\" (effect:blur, effect:colorWheels). The ids are in run_script's script parameter.".into());
        }
        _ => {}
    }
    for (kind, list) in [("effect", "effects"), ("transition", "transitions")] {
        if let Some(id) = name.strip_prefix(&format!("{kind}:")) {
            let mut rows = registry.data[list].as_array().cloned().unwrap_or_default();
            if kind == "effect" {
                rows.extend(registry.data["audioEffects"].as_array().cloned().unwrap_or_default());
            }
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
    let stripped = name.strip_prefix("pm.").unwrap_or(name);
    // The earlier name of pm.layouts.
    let renamed = stripped
        .strip_prefix("workspace")
        .filter(|rest| rest.is_empty() || rest.starts_with('.'))
        .map(|rest| format!("layouts{rest}"));
    let stripped = renamed.as_deref().unwrap_or(stripped);
    let root = stripped.split('.').next().unwrap_or(stripped);
    let secs = sections();
    if stripped == "controls"
        && let Some((_, body)) = secs.iter().find(|(n, _)| *n == "controls")
    {
        let types = dts_block("// #controls-types", "// #end-controls-types");
        return Ok(if types.is_empty() {
            (*body).to_owned()
        } else {
            format!("{types}\n\n{body}")
        });
    }
    if stripped == "layout"
        && let Some((_, body)) = secs.iter().find(|(n, _)| *n == "layout")
    {
        let types = dts_block("// #layout-types", "// #end-layout-types");
        return Ok(if types.is_empty() {
            (*body).to_owned()
        } else {
            format!("{types}\n\n{body}")
        });
    }
    secs.iter()
        .find(|(n, _)| *n == name || *n == stripped)
        .map(|(_, body)| (*body).to_owned())
        .or_else(|| {
            // A function comes with the shapes it takes, which is the next
            // thing a script needs of it.
            let text = member(stripped)?;
            if !signatures().contains_key(stripped) {
                return Some(text);
            }
            let help = declarations_of(registry, &[stripped.to_owned()]);
            let shapes: Vec<&str> = help.lines().filter(|l| !l.starts_with("pm.")).collect();
            Some(format!("{text}\n{}", shapes.join("\n")).trim_end().to_owned())
        })
        // A type the registry declares (CaptionStyle, PropertyPath, an
        // effect's params), by its name (w261: "No topic" for those).
        .or_else(|| member_in(&registry.declarations, name).or_else(|| member_in(&tool_args(), name)))
        .or_else(|| secs.iter().find(|(n, _)| *n == root).map(|(_, b)| (*b).to_owned()))
        .or_else(|| search_topic(name, stripped, &secs))
        .ok_or_else(|| {
            format!(
                "No topic \"{name}\". Topics: overview, all, {}, effect:<id>, transition:<id>, or any pm namespace, function or type by name (skills, review, cuts, TightenOptions).",
                topics().join(", ")
            )
        })
}

/// Fallback word search across section declarations when a topic name is not
/// an exact section or `pm` member (w252: `pm.help("reframe")`).
fn search_topic(raw: &str, stripped: &str, secs: &[(&str, &str)]) -> Option<String> {
    let needle = stripped.trim().to_ascii_lowercase();
    if needle.len() < 3 {
        return None;
    }
    let mut hits = Vec::new();
    for (sec, body) in secs {
        let lines: Vec<&str> = body.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty()
                || trimmed.starts_with("/**")
                || trimmed.starts_with('*')
                || trimmed.starts_with("//")
            {
                continue;
            }
            let doc = i
                .checked_sub(1)
                .map(|p| lines[p].trim())
                .filter(|p| p.starts_with("/**"))
                .unwrap_or("");
            if !(trimmed.to_ascii_lowercase().contains(&needle)
                || doc.to_ascii_lowercase().contains(&needle))
            {
                continue;
            }
            if doc.is_empty() {
                hits.push(format!("// {sec}\n{trimmed}"));
            } else {
                hits.push(format!("// {sec}\n{doc}\n{trimmed}"));
            }
            if hits.len() >= 14 {
                break;
            }
        }
        if hits.len() >= 14 {
            break;
        }
    }
    (!hits.is_empty()).then(|| format!("No topic \"{raw}\"; these mention it:\n\n{}", hits.join("\n\n")))
}

/// A namespace, function or type declared in api.d.ts, by name ("skills",
/// "review", "timeline.tighten", "TightenOptions"): its declaration with the
/// doc comment above it.
fn member(name: &str) -> Option<String> {
    member_in(&API_DTS, name)
}
/// `member` in any declarations text.
fn member_in(dts: &str, name: &str) -> Option<String> {
    let last = name.rsplit('.').next().filter(|n| !n.is_empty())?;
    let lines: Vec<&str> = dts.lines().collect();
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
        out.push((within(&lines, i), lines[top..=declared_to(&lines, i)].join("\n")));
    }
    // "text.set" is text's: every namespace with a `set` is not what was asked.
    if let Some(space) = name.rsplit('.').nth(1)
        && out.iter().any(|(at, _)| *at == Some(space))
    {
        out.retain(|(at, _)| *at == Some(space));
    }
    let out: Vec<String> = out.into_iter().map(|(_, text)| text).collect();
    (!out.is_empty()).then(|| out.join("\n\n"))
}

/// The namespace (or object) the declaration on line `i` is written in.
fn within<'a>(lines: &[&'a str], i: usize) -> Option<&'a str> {
    let indent = |l: &str| l.len() - l.trim_start().len();
    lines[..i].iter().rev().find_map(|l| {
        if l.trim().is_empty() || indent(l) >= indent(lines[i]) {
            return None;
        }
        let text = l.trim();
        text.strip_prefix("namespace ")
            .and_then(|r| r.strip_suffix(" {"))
            .or_else(|| text.strip_prefix("const ").and_then(|r| r.strip_suffix(": {")))
    })
}

/// The last line of the declaration that starts on line `i`: where its
/// brackets close, and past the members of a union written a line each.
fn declared_to(lines: &[&str], i: usize) -> usize {
    let (mut depth, mut comment) = (0i32, false);
    for (at, line) in lines.iter().enumerate().skip(i) {
        let mut rest = *line;
        while !rest.is_empty() {
            if comment {
                let Some(end) = rest.find("*/") else { break };
                comment = false;
                rest = &rest[end + 2..];
            } else if rest.starts_with("/*") {
                comment = true;
                rest = &rest[2..];
            } else if rest.starts_with("//") {
                break;
            } else {
                let c = rest.chars().next().unwrap_or(' ');
                depth += match c {
                    '{' | '(' | '[' => 1,
                    '}' | ')' | ']' => -1,
                    _ => 0,
                };
                rest = &rest[c.len_utf8()..];
            }
        }
        let more = lines[at + 1..]
            .iter()
            .map(|l| l.trim())
            .find(|l| !l.starts_with("/*") && !l.starts_with('*'))
            .is_some_and(|l| l.starts_with('|') || l.starts_with('&'));
        if depth <= 0 && !comment && !more {
            return at;
        }
    }
    i
}

/// The `pm` calls an error at `line`:`column` (as the author counts them)
/// belongs to: those written on that line, else the last one before it (an
/// argument on its own line).
pub fn calls_at(source: &str, line: usize, column: usize) -> Vec<String> {
    let start: usize = source
        .split_inclusive('\n')
        .take(line.saturating_sub(1))
        .map(str::len)
        .sum();
    let on = source[start.min(source.len())..].lines().next().unwrap_or("");
    let paths = |text: &str| -> Vec<(usize, String)> {
        text.match_indices("pm.")
            .filter(|(i, _)| {
                !text[..*i].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.')
            })
            .map(|(i, _)| {
                let path: String = text[i + 3..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '.' || *c == '_')
                    .collect();
                (i, path.trim_end_matches('.').to_owned())
            })
            .filter(|(_, path)| !path.is_empty())
            .collect()
    };
    let here = paths(on);
    // The call the error sits in, else (an error before any) the line's first.
    if let Some((_, path)) = here.iter().rev().find(|(i, _)| *i <= column).or(here.first()) {
        return vec![path.clone()];
    }
    let before = &source[..start.min(source.len())];
    paths(before).pop().map(|(_, path)| path).into_iter().collect()
}

/// `text` without its comments, on fewer lines.
fn bare(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("/*") {
        out.push_str(&rest[..at]);
        rest = rest[at..].find("*/").map_or("", |end| &rest[at + end + 2..]);
    }
    out.push_str(rest);
    out.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("//"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Every function api.d.ts declares, by its path under `pm` ("layers.get",
/// "chrome.statusBar.set"), overloads together.
fn signatures() -> &'static BTreeMap<String, Vec<String>> {
    static ALL: std::sync::OnceLock<BTreeMap<String, Vec<String>>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        let mut all: BTreeMap<String, Vec<String>> = BTreeMap::new();
        // Each open namespace, with how far it is indented and whether it is
        // an object (`const timeline: {`) whose methods have no `function`.
        let mut open: Vec<(usize, &str, bool)> = vec![];
        let mut inside = false;
        for line in API_DTS.lines() {
            let text = line.trim();
            let indent = line.len() - line.trim_start().len();
            if !inside {
                inside = text == "declare namespace pm {";
                continue;
            }
            if text.starts_with('}') {
                if indent == 0 {
                    inside = false;
                    open.clear();
                } else if open.last().is_some_and(|(at, ..)| *at == indent) {
                    open.pop();
                }
                continue;
            }
            if let Some(name) = text.strip_prefix("namespace ").and_then(|r| r.strip_suffix(" {")) {
                open.push((indent, name, false));
                continue;
            }
            if let Some(name) = text.strip_prefix("const ").and_then(|r| r.strip_suffix(": {")) {
                open.push((indent, name, true));
                continue;
            }
            let sig = match text.strip_prefix("function ") {
                Some(sig) => sig,
                None if open.last().is_some_and(|(.., object)| *object) => text,
                None => continue,
            };
            let name: String = sig.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if name.is_empty() || !sig[name.len()..].starts_with(['(', '<']) {
                continue;
            }
            let mut path: Vec<&str> = open.iter().map(|(_, n, _)| *n).collect();
            path.push(&name);
            let sig = sig.split(" // ").next().unwrap_or(sig);
            all.entry(path.join(".")).or_default().push(sig.to_owned());
        }
        all
    })
}

/// The declarations an error's calls need (each function's signatures with
/// the shapes they name, or, for a name that isn't there, what its namespace
/// has), short enough to come with the error: a wrong guess is put right from
/// the error, without another read.
pub fn declarations_of(registry: &Registry, calls: &[String]) -> String {
    const EACH: usize = 900;
    const ALL: usize = 3_000;
    let mut out: Vec<String> = vec![];
    let mut shapes: Vec<String> = vec![];
    for call in calls.iter().take(4) {
        let Some(sigs) = signatures().get(call) else {
            let space = call.rsplit_once('.').map_or(call.as_str(), |(space, _)| space);
            let names: Vec<&str> = signatures()
                .keys()
                .filter_map(|path| path.strip_prefix(space)?.strip_prefix('.'))
                .collect();
            if !names.is_empty() {
                out.push(format!("pm.{space} has: {}", names.join(", ")));
            }
            continue;
        };
        for sig in sigs {
            out.push(format!("pm.{}{}", call.rsplit_once('.').map_or(String::new(), |(space, _)| format!("{space}.")), sig));
            // What it takes, not what it returns.
            let takes = sig.split("): ").next().unwrap_or(sig);
            for word in takes.split(|c: char| !c.is_alphanumeric()) {
                if word.starts_with(|c: char| c.is_ascii_uppercase())
                    && !word.ends_with("Id")
                    // Every effect's: the ones the script names come alone.
                    && !["EffectParams", "TransitionParams"].contains(&word)
                    && !shapes.iter().any(|s| s == word)
                {
                    shapes.push(word.to_owned());
                }
            }
        }
    }
    let mut size: usize = out.iter().map(String::len).sum();
    for shape in shapes {
        let Some(text) = member(&shape)
            .or_else(|| member_in(&registry.declarations, &shape))
            .map(|text| bare(&text))
            .filter(|text| text.starts_with("interface ") || text.starts_with("type "))
        else {
            continue;
        };
        let text = if text.len() > EACH {
            format!("{shape}: read it with types [\"{shape}\"]")
        } else {
            text
        };
        if size + text.len() > ALL {
            break;
        }
        size += text.len();
        out.push(text);
    }
    out.join("\n")
}

/// An effect on one line: its id and parameter keys, with their ranges and
/// defaults when `ranges`.
fn effect_line(row: &Value, ranges: bool) -> String {
    let params: Vec<String> = row["params"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let key = p["key"].as_str()?;
            if !ranges {
                return Some(key.to_owned());
            }
            let range = match (p["min"].as_f64(), p["max"].as_f64()) {
                (Some(min), Some(max)) => format!(" {min}\u{2013}{max}"),
                _ => String::new(),
            };
            Some(match &p["default"] {
                Value::Null | Value::Array(_) | Value::Object(_) => format!("{key}{range}"),
                default => format!("{key}{range} = {default}"),
            })
        })
        .collect();
    let id = row["id"].as_str().unwrap_or("");
    if ranges {
        format!("{id} ({})", params.join(", "))
    } else {
        format!(
            "{id} ({}): {}",
            row["label"].as_str().unwrap_or(""),
            params.join(", ")
        )
    }
}

/// Every named topic.
pub fn topics() -> Vec<&'static str> {
    let mut out: Vec<&str> = sections().into_iter().map(|(n, _)| n).collect();
    out.push("compact");
    out.push("control");
    out.push("panel-api");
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
        "{{\nconst __registry = {};\n{}\n}}",
        registry.data, *API_JS,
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

/// The tool's listing: what it does, the calls most requests need (in the
/// `script` parameter, where every client shows them whole) and the installed
/// effects and transitions by id. The full catalog stays behind `types`.
pub fn spec_for(registry: &Registry) -> Value {
    // The effects an edit usually asks for come with their parameters, which
    // saves a request to look one up.
    const USUAL: [&str; 6] = ["blur", "vignette", "glow", "grain", "sharpen", "shadow"];
    let ids = |kind: &str| -> String {
        registry.data[kind]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let id = row["id"].as_str()?;
                Some(if kind == "effects" && USUAL.contains(&id) {
                    effect_line(row, true)
                } else {
                    id.to_owned()
                })
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let output_kb = pm_runtime_v8::OUTPUT_BYTES / 1024;
    let source_kb = SOURCE_BYTES / 1024;
    json!({
        "name": TOOL,
        "description": format!(
            "Read and edit the project with one TypeScript script against the typed `pm` API: cuts, layers, effects, colour, keyframes, text, captions, audio, transitions, media, exports, the interface, extensions. The usual calls are in the `script` parameter. \
             Pass frames: [seconds] to get the changed composition back as pictures in the same reply. \
             The script is type-checked first: a wrong name or parameter runs nothing and comes back with the right declarations. Each script is one Undo step; one that fails rolls back whole, and `fix` repairs it without sending it again. \
             Reads run together with Promise.all; `pm.show(...)` returns images; `pm.state` keeps values between scripts; `text(...)` logs; `return` a small value. No network, files, timers or modules. \
             Limits: {DEFAULT_SECONDS}s by default (timeoutSeconds up to {MAX_SECONDS}), {source_kb} KB of source, 2000 calls, {output_kb} KB of output."
        ),
        // Claude Code defers tools it finds by search; this one is in every
        // run, so it is there from the first request.
        "_meta": {"anthropic/alwaysLoad": true},
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "script": {"type": "string", "maxLength": SOURCE_BYTES, "description": format!(
                    "The body of an async TypeScript function: await and return work at the top level. The usual calls:\n{}Installed effects: {}. Transitions: {}.",
                    pm_agents::AGENT_CALLS, ids("effects"), ids("transitions")
                )},
                "fix": {"type": "array", "minItems": 1, "maxItems": 40, "description": "Instead of sending a script that failed again: what to change in it. Every find is replaced, then it runs.", "items": {"type": "object", "additionalProperties": false, "required": ["find", "replace"], "properties": {"find": {"type": "string", "minLength": 1}, "replace": {"type": "string"}}}},
                "frames": {"type": "array", "items": {"type": "number", "minimum": 0}, "minItems": 1, "maxItems": 8, "description": "Composition seconds to render after the script succeeds."},
                "types": {"type": "array", "items": {"type": "string", "minLength": 1, "maxLength": 80}, "minItems": 1, "maxItems": 32, "description": "The declarations of these, with a script or alone. A namespace (project, compositions, layers, timeline, properties, keyframes, effects, color, transitions, presets, text, captions, media, audio, model, scene, scene3d, geometry, exports, commands, extensions, panels, controls, ui, results), effect:<id>, transition:<id>, any pm function or type by name (layers.set, CaptionStyle), or compact, overview and roadmap for everything (long)."},
                "timeoutSeconds": {"type": "integer", "minimum": 1, "maximum": MAX_SECONDS},
                "label": {"type": "string", "maxLength": 80, "description": "The Undo step's name."},
                "keepPartial": {"type": "boolean", "default": false, "description": "Keep what ran before an error."}
            }
        }
    })
}
/// The listing without a project (built-in registry only).
pub fn spec() -> Value {
    spec_for(&registry(&StateSnapshot::seeded(), None))
}
/// What `tools/list` shows an agent: `run_script`, typed against `registry`,
/// and the few tools a script can't replace. Every other tool stays callable
/// by name for clients that already use it.
pub fn listing_for(registry: &Registry) -> Value {
    let mut tools = vec![spec_for(registry)];
    tools.extend(
        catalog::served_tools()
            .into_iter()
            .filter(|t| AGENT_TOOLS.contains(&t["name"].as_str().unwrap_or(""))),
    );
    json!(tools)
}
/// The listing before a host is attached (built-in registry only). Clients
/// keep the first list they get, so it has the tools a session lists.
pub fn listing() -> Value {
    listing_for(&registry(&StateSnapshot::seeded(), None))
}
pub const DEFAULT_SECONDS: u64 = 300;
/// How much one script may hold.
pub use pm_runtime_v8::SOURCE_BYTES;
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
