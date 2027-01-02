use super::*;
use pm_kernel::state::{Registration, StateOp, StateTransaction};

fn builtin() -> Registry {
    registry(&StateSnapshot::seeded(), None)
}

/// The app's state with one extension effect registered for `project`.
fn with_extension(project: &str) -> StateSnapshot {
    let definition = json!({"id":"filmHalation","label":"Film Halation","group":"Stylize",
        "description":"Red glow bleeding around highlights.",
        "params":[{"k":"amount","label":"Amount","def":40,"min":0,"max":100,"unit":"%"},
                  {"k":"tint","label":"Tint","def":"#FF5A36","type":"color"},
                  {"k":"mode","label":"Mode","def":0,"options":[{"v":0,"label":"Soft"},{"v":1,"label":"Hard"}]}],
        "frag":"void main(){}"});
    StateSnapshot::seeded()
        .stage(StateTransaction {
            expected_revision: None,
            ops: vec![StateOp::Register {
                registry: "effects".into(),
                entry: Registration {
                    project: Some(project.into()),
                    token: format!("{}.{}.effects.{}", 7, 1, "filmHalation"),
                    owner: pm_kernel::tx::Caller::native().writer,
                    id: "filmHalation".into(),
                    definition: crate::model(&definition),
                },
            }],
        })
        .unwrap()
        .0
}

#[test]
fn the_declarations_type_check_in_strict_mode_with_no_any() {
    let declarations = declarations(&builtin());
    let errors = pm_runtime_v8::check_declarations(&declarations).unwrap();
    assert!(errors.is_empty(), "{errors:#?}");
    // The one exception: `pm.state.x` gives back whatever was put there.
    let declarations = declarations.replacen("[key: string]: any;", "", 1);
    for any in [
        ": any", "<any>", "any[]", " any;", "any |", "| any", "(any)",
    ] {
        assert!(!declarations.contains(any), "{any}");
    }
}

/// The registry types are the live registry: the built-in effects with
/// their parameters, and an extension effect installed for the project
/// (typed parameters, ranges, options), which a script can use only there.
#[test]
fn registry_types_match_the_live_registry_including_an_extension_effect() {
    let state = with_extension("p1");
    let here = registry(&state, Some("p1"));
    let elsewhere = registry(&state, Some("p2"));
    let built_in = pm_fx_defs::catalog::main_effects();
    for effect in &built_in.effects {
        assert!(
            here.declarations
                .contains(&format!("{}: {{", json!(effect.id))),
            "{}",
            effect.id
        );
    }
    for id in ["colorWheels", "colorCurves", "applyColorLut"] {
        assert!(here.declarations.contains(&json!(id).to_string()), "{id}");
    }
    assert!(here.declarations.contains("\"filmHalation\": {"));
    assert!(here.declarations.contains("amount?: number;"));
    assert!(here.declarations.contains("tint?: Color;"));
    assert!(here.declarations.contains("mode?: 0 | 1;"));
    assert!(
        here.declarations
            .contains("Amount · % · 0–100 · default 40")
    );
    assert!(!elsewhere.declarations.contains("filmHalation"));
    // Caption style overrides are typed from the caption engine's defaults.
    assert!(
        here.declarations
            .contains("placement?: \"bottom\" | \"middle\" | \"top\";")
    );
    assert!(here.declarations.contains("boxColor?: Color;"));
    assert!(here.declarations.contains("maxLines?: number;"));
    assert!(here.declarations.contains("\"c.audioGain\""));
    let rows = here.data["effects"].as_array().unwrap();
    let row = rows.iter().find(|r| r["id"] == "filmHalation").unwrap();
    assert_eq!(row["extension"], true);
    assert_eq!(row["description"], "Red glow bleeding around highlights.");
    assert!(
        overview(&here).contains("filmHalation — Red glow bleeding around highlights. (extension)")
    );
    let wrapped = |body: &str| format!("async function __main() {{{body}\n}}");
    let script = "const [l] = await pm.layers.list();\nawait pm.effects.add(l.id, 'filmHalation', { amount: 80, mode: 1 });";
    assert!(
        pm_runtime_v8::type_check(&declarations(&here), &wrapped(script))
            .unwrap()
            .is_empty()
    );
    let refused = pm_runtime_v8::type_check(&declarations(&elsewhere), &wrapped(script)).unwrap();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0].message.contains("\"filmHalation\""),
        "{refused:?}"
    );
}

/// Every function api.d.ts declares exists in the library, and the library
/// has nothing undeclared.
#[test]
fn the_runtime_pm_is_exactly_the_declared_pm() {
    let mut declared = vec![];
    let mut path: Vec<String> = vec![];
    let mut in_const_ns = false;
    for line in API_DTS.lines() {
        let depth = (line.len() - line.trim_start().len()) / 2;
        let trimmed = line.trim();
        if trimmed.starts_with("// #topic results") {
            break;
        }
        path.truncate(depth.saturating_sub(1));
        if let Some(name) = trimmed
            .strip_prefix("namespace ")
            .and_then(|r| r.strip_suffix(" {"))
        {
            in_const_ns = false;
            path.push(name.to_owned());
        } else if let Some(name) = trimmed
            .strip_prefix("const ")
            .and_then(|r| r.strip_suffix(": {"))
        {
            in_const_ns = true;
            path.push(name.to_owned());
        } else if in_const_ns && trimmed == "};" {
            in_const_ns = false;
        } else if let Some(sig) = trimmed.strip_prefix("function ") {
            let name: String = sig.chars().take_while(|c| c.is_alphanumeric()).collect();
            let mut full = path.clone();
            full.push(name);
            declared.push(full.join("."));
        } else if in_const_ns
            && !trimmed.is_empty()
            && !trimmed.starts_with("//")
            && !trimmed.starts_with("/*")
            && !trimmed.starts_with('*')
            && trimmed.contains('(')
        {
            let name: String = trimmed.chars().take_while(|c| c.is_alphanumeric()).collect();
            if !name.is_empty() {
                let mut full = path.clone();
                full.push(name);
                declared.push(full.join("."));
            }
        }
    }
    declared.sort();
    declared.dedup(); // overloads (timeline.cut) are one function
    let api = pm_runtime_v8::ScriptApi {
        library: library(&builtin()),
        tools: vec![],
    };
    let mut call = |_: &str, _: Value| Ok(Value::Null);
    let run = pm_runtime_v8::run_script(
        "const out: string[] = [];\nconst walk = (o: object, at: string) => { for (const [k, v] of Object.entries(o)) { if (typeof v === 'function') { out.push(at + k); walk(v, at + k + '.'); } else if (v && typeof v === 'object') walk(v, at + k + '.'); } };\nwalk(pm, '');\nreturn out.sort();",
        &api,
        &pm_runtime_v8::ScriptLimits::default(),
        &mut call,
        None,
        None,
    );
    assert!(run.failure.is_none(), "{:?}", run.failure);
    let runtime: Vec<String> = serde_json::from_str(run.value.as_deref().unwrap()).unwrap();
    // `pm` itself is a namespace: its own functions are `pm.<name>`.
    let declared: Vec<String> = declared
        .into_iter()
        .map(|d| d.trim_start_matches("pm.").to_owned())
        .collect();
    assert_eq!(runtime, declared);
}

/// Every catalog tool is either reached through `pm` or listed for agents
/// because a script can't do it; nothing the API calls is unknown.
#[test]
fn every_catalog_capability_is_reachable_from_pm_or_listed() {
    let reachable = api_tools();
    for name in catalog::names().into_iter().filter(|n| n != TOOL) {
        assert!(
            reachable.contains(&name) || AGENT_TOOLS.contains(&name.as_str()),
            "{name} is neither in pm nor listed for agents"
        );
    }
    for name in &reachable {
        assert!(catalog::spec(name).is_some(), "{name}");
    }
    // Seeing tools whose data a script can use are in both.
    assert!(reachable.contains(&"media_waveform".to_owned()));
    // Every typed edit command is a Command in the declarations.
    for command in catalog::catalog()["commandFields"]
        .as_object()
        .unwrap()
        .keys()
    {
        assert!(
            API_DTS.contains(&format!("type: \"{command}\"")),
            "{command}"
        );
    }
}

/// The example every agent reads first is a script that type-checks.
#[test]
fn the_overview_example_type_checks() {
    let wrapped = format!("async function __main() {{{LOOP_EXAMPLE}\n}}");
    let found = pm_runtime_v8::type_check(&declarations(&builtin()), &wrapped).unwrap();
    assert!(found.is_empty(), "{found:?}");
}

/// w247: review's loudness field names are said in the overview, and every
/// name it says is a field of `Review` in api.d.ts.
#[test]
fn the_overview_names_reviews_loudness_fields_as_typed() {
    let text = overview(&builtin());
    assert!(text.contains("loudness: { integratedLufs, deliveryLufs, truePeakDb"), "{text}");
    let dts = include_str!("api.d.ts");
    let typed = dts.lines().find(|l| l.trim_start().starts_with("loudness: { integratedLufs")).expect("Review.loudness in api.d.ts");
    let said = super::REVIEW_FIELDS.split("loudness: {").nth(1).unwrap().split('}').next().unwrap();
    for f in said.split(',').map(str::trim) {
        assert!(typed.contains(&format!("{f}:")), "{f} is not a Review.loudness field: {typed}");
    }
}

#[test]
fn the_overview_is_short_and_names_the_catalog() {
    let text = overview(&builtin());
    // Main was already at 16.1k before pm.ui (w216) added its ~0.5k, and
    // at 16.95k before pm.look.join and pm.captions.fit / corrections (w232),
    // and under 17.2k before pm.cuts.held / dismiss and
    // pm.media.assignSpeaker (w233), and under 17.5k before
    // pm.progress, pm.layers.isClip and the clip list (w238), and under
    // 17.7k before pm.isClip, pm.result.get and the fail-soft state/show
    // returns (w242), and under 18.3k before the editing calls' option
    // fields (w246), and under 20k before the measurement and delivery
    // calls of w262 (pm.color.measure, pm.audio.beats / align,
    // pm.captions.sentences / translate / segment), and under 21k before
    // pm.masks, the timeline's roll, slide, insert/overwrite, toLength,
    // ljCut, audio.crossfade and the graphics templates (w263), and under
    // 23k before contrast protection, title retiming and effect parameters
    // (w260), and under 23.5k before pm.audio.effects / enhance / presets
    // (w264), and under 24.5k before pm.scene3d.extrude, and under 25k
    // before pm.shapes, and under 25.5k before pm.media.cutout, and under
    // 25.7k before pm.make3d, whose page spares a 3D scene every other read,
    // and under 29k before pm.sharing (0.9k).
    assert!(text.len() < 30_000, "{}", text.len());
    for shape in ["TightenOptions: voice?, transcript?, cuts?", "CutChange: outEdge?, inEdge?, outAt?, inAt?, snap?, leave?, exact?", "WordsOptions: start?, end?, dialogue?"] {
        assert!(text.contains(shape), "{shape}\n{text}");
    }
    assert!(text.contains("isClip"), "{text}");
    for expected in [
        "Color:",
        "colorWheels — Lift",
        "pm.effects:",
        "add<E extends EffectId>(layer: LayerId",
        "Transitions:",
        "Caption presets:",
        "await pm.media.understand()",
        "pm.skills:",
        "pm.skills.read(\"dialogue-pass\")",
    ] {
        assert!(text.contains(expected), "{expected}\n{text}");
    }
    // NotYetBuilt stubs are hidden from overview and discoverable via roadmap.
    assert!(!text.contains("Not yet built"), "{text}");
    assert!(!text.contains("NotYetBuilt"), "{text}");
    let roadmap_text = topic(&builtin(), "roadmap").unwrap();
    for planned in ["pm.media.takes", "pm.layers.note"] {
        assert!(roadmap_text.contains(planned), "{planned}\n{roadmap_text}");
    }
    // Built since (w263): listed with the calls, gone from the roadmap.
    for built in ["ljCut(at: Seconds, offset: Seconds)", "crossfade(a: LayerId, b: LayerId"] {
        assert!(text.contains(built), "{built}\n{text}");
    }
    assert!(!roadmap_text.contains("pm.timeline.ljCut"), "{roadmap_text}");
    // The tool listing carries the usual calls and the installed ids, not the
    // full catalog. Claude Code cuts a description at 2 KB.
    let spec = spec();
    let listed = spec["description"].as_str().unwrap();
    assert!(listed.len() < 1500, "description too long: {}", listed.len());
    let script = spec["inputSchema"]["properties"]["script"]["description"].as_str().unwrap();
    assert!(script.len() < 10_200, "script description too long: {}", script.len());
    assert!(script.contains(pm_agents::AGENT_CALLS), "{script}");
    assert!(script.contains("colorCurves") && script.contains("crossfade"), "{script}");
    assert!(!script.contains("colorCurves (RGB"), "{script}");
    for name in topics() {
        assert!(topic(&builtin(), name).is_ok(), "{name}");
    }
    assert!(
        topic(&builtin(), "effect:colorCurves")
            .unwrap()
            .contains("pm.effects.add(layer, \"colorCurves\"")
    );
}

/// Every `pm` call an editing skill names is one the API declares: a skill
/// that sends an agent to a missing function costs a failed script. A call
/// still marked not built is named only in a skill that says so.
#[test]
fn every_pm_call_a_skill_names_is_declared() {
    let dts: &str = &API_DTS;
    let declared = |namespace: Option<&str>, name: &str| -> Option<bool> {
        if let Some(ns) = namespace
            && !dts.contains(&format!("namespace {ns} {{"))
            && !dts.contains(&format!("const {ns}: {{"))
        {
            return None;
        }
        if dts.contains(&format!("const {name}: NotYetBuilt")) {
            return Some(false);
        }
        [
            format!("function {name}("),
            format!("function {name}<"),
            format!("    {name}("),
            format!("    {name}<"),
            format!("namespace {name} {{"),
            format!("const {name}: {{"),
        ]
        .iter()
        .any(|form| dts.contains(form.as_str()))
        .then_some(true)
    };
    let mut checked = 0;
    for skill in pm_agents::skills::library_in(None) {
        let text = &skill.text;
        for (at, _) in text.match_indices("pm.") {
            if at > 0 && text.as_bytes()[at - 1].is_ascii_alphanumeric() {
                continue;
            }
            let path: String = text[at + 3..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '.')
                .collect();
            let parts: Vec<&str> = path.trim_end_matches('.').split('.').collect();
            let (namespace, name) = match parts.as_slice() {
                [name] => (None, *name),
                [ns, name, ..] => (Some(*ns), *name),
                [] => continue,
            };
            match declared(namespace, name) {
                Some(true) => {}
                Some(false) => assert!(
                    text.contains("Not built yet"),
                    "{}: pm.{path} is not built yet",
                    skill.name
                ),
                None => panic!("{}: pm.{path} is not declared", skill.name),
            }
            checked += 1;
        }
    }
    assert!(checked > 40, "{checked} calls checked");
}

/// The code in a skill's backticks and code blocks.
fn skill_code(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut rest = text;
    while let Some(open) = rest.find("```") {
        let (before, after) = rest.split_at(open);
        out.extend(before.split('`').skip(1).step_by(2).map(str::to_owned));
        let body = &after[3..];
        let close = body.find("```").unwrap_or(body.len());
        out.push(body[..close].to_owned());
        rest = body.get(close + 3..).unwrap_or("");
    }
    out.extend(rest.split('`').skip(1).step_by(2).map(str::to_owned));
    out
}

/// Every option, field and value a skill names in code is one the API
/// declares (w254: skills named options and defaults the API had changed):
/// `key: value` keys are declared fields, a quoted value after a key is a
/// declared literal, and a bare `name` is a declared field or literal. A
/// renamed option or result field fails here, not in an agent's script.
#[test]
fn every_option_and_field_a_skill_names_is_declared() {
    let surface = declarations(&builtin());
    let field = |name: &str| {
        [format!(" {name}?:"), format!(" {name}:"), format!("{{{name}?:"), format!("{{{name}:"), format!("({name}?:"), format!("({name}:"), format!("\"{name}\"")]
            .iter()
            .any(|form| surface.contains(form.as_str()))
    };
    let ident = |s: &str| {
        let mut chars = s.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let mut checked = 0;
    let mut missing = vec![];
    for skill in pm_agents::skills::library_in(None) {
        for code in skill_code(&skill.text) {
            let code = code.trim();
            if ident(code) {
                checked += 1;
                if !field(code) {
                    missing.push(format!("{}: `{code}`", skill.name));
                }
                continue;
            }
            if !code.contains("pm.") && !code.starts_with('{') && !code.contains(": ") {
                continue;
            }
            // Strings are values, not keys: blank them first, keeping the
            // ones that follow a key.
            let bytes = code.as_bytes();
            let mut i = 0;
            let mut plain = String::new();
            while i < bytes.len() {
                let c = bytes[i] as char;
                if c == '"' {
                    let end = code[i + 1..].find('"').map_or(code.len(), |e| i + 1 + e);
                    let literal = &code[i + 1..end.min(code.len())];
                    // Free text (a reason, a name) is anything.
                    let key = plain.trim_end().strip_suffix(':').map(|h| h.rsplit(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or(""));
                    let after_key = key.is_some_and(|k| !k.is_empty() && !["reason", "name", "label", "summary", "subtitle", "ask", "id", "font", "color", "accent", "text"].contains(&k));
                    if after_key && ident(literal) {
                        checked += 1;
                        if !surface.contains(&format!("\"{literal}\"")) {
                            missing.push(format!("{}: value \"{literal}\" in `{code}`", skill.name));
                        }
                    }
                    plain.push_str("\"\"");
                    i = end + 1;
                    continue;
                }
                plain.push(c);
                i += 1;
            }
            let plain = plain.as_bytes();
            for (at, _) in std::str::from_utf8(plain).unwrap().match_indices(':') {
                let head = &plain[..at];
                let start = head.iter().rposition(|c| !(c.is_ascii_alphanumeric() || *c == b'_')).map_or(0, |p| p + 1);
                let key = std::str::from_utf8(&head[start..]).unwrap();
                let opens = start > 0 && matches!(plain[..start].iter().rev().find(|c| **c != b' '), Some(b'{' | b',')) || plain[..start].iter().rev().find(|c| !c.is_ascii_whitespace()).is_some_and(|c| matches!(c, b'{' | b','));
                if !ident(key) || !(opens || start == 0) {
                    continue;
                }
                checked += 1;
                if !field(key) {
                    missing.push(format!("{}: option `{key}` in `{}`", skill.name, String::from_utf8_lossy(plain)));
                }
            }
        }
    }
    assert!(missing.is_empty(), "not declared:\n{}", missing.join("\n"));
    assert!(checked > 100, "{checked} names checked");
}

/// Every documented name is a topic: a namespace, a function or a type.
#[test]
fn types_take_any_declared_name() {
    for (name, expected) in [
        ("skills", "function read(name: string | string[], options?: SkillPage): string;"),
        ("review", "function review("),
        ("pm.cuts", "function restore(id: CutId)"),
        ("TightenOptions", "interface TightenOptions"),
        ("timeline.tighten", "function tighten(clip: LayerId"),
    ] {
        let text = topic(&builtin(), name).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(text.contains(expected), "{name}\n{text}");
    }
    assert!(topic(&builtin(), "nosuchthing").is_err());
}

/// The library sizes its compact reads and pages inside what a script
/// returns: its RETURN_BYTES is the runtime's output limit, and the tool's
/// description states that limit (w255: 64 KB).
#[test]
fn the_library_and_the_tool_state_the_runtime_output_limit() {
    let kb = pm_runtime_v8::OUTPUT_BYTES / 1024;
    assert_eq!(kb, 64);
    assert!(API_JS.contains(&format!("const RETURN_BYTES = {kb} * 1024")), "api.js RETURN_BYTES differs from OUTPUT_BYTES");
    let spec = spec_for(&builtin());
    let description = spec["description"].as_str().unwrap();
    assert!(description.contains(&format!("{kb} KB of output")), "{description}");
    assert!(!API_JS.contains("16 KB a script returns holds"));
}

/// A function asked for by its path is that one, with the shapes it takes,
/// and a type written over several lines comes whole.
#[test]
fn a_named_topic_is_what_was_asked_and_whole() {
    let registry = registry(&StateSnapshot::seeded(), None);
    let set = topic(&registry, "text.set").unwrap();
    assert!(set.contains("tracking"), "{set}");
    assert_eq!(set.matches("function set(").count(), 1, "{set}");
    assert_eq!(set, topic(&registry, "pm.text.set").unwrap());
    let patch = topic(&registry, "TextPatch").unwrap();
    assert!(patch.trim_end().ends_with('}') && patch.contains("boxWidth"), "{patch}");
    let command = topic(&registry, "Command").unwrap();
    assert!(command.contains("edit_timing") && command.contains("set_property"), "{command}");
    let bar = topic(&registry, "chrome.statusBar.set").unwrap();
    assert_eq!(bar.matches("function set(").count(), 1, "{bar}");
    let effects = topic(&registry, "effects").unwrap();
    assert!(effects.len() < 9_000 && effects.contains("vignette"), "{}", effects.len());
}

/// A whole-window interface goes in one script: at 64 KB a full editor's was
/// refused after it had been written, and the agent wrote it a second time.
#[test]
fn one_script_holds_a_whole_interface() {
    let page = json!({ "script": format!("return {:?}.length", "x".repeat(200 * 1024)) });
    assert!(crate::session::script::validate_script_args(&page).is_ok());
    let over = json!({ "script": "x".repeat(SOURCE_BYTES + 1) });
    assert!(crate::session::script::validate_script_args(&over).is_err());
    assert!(spec_for(&builtin())["description"].as_str().unwrap().contains("256 KB of source"));
}
