//! Suite 5: Streaming answer concatenation integrity (100 adversarial cases)
//! + static audit of live agent prompt/guide files for stale direct MCP tools.
use crate::harness::repo_root;
use pm_agents::agent_surface::AGENT_TOOLS;
use pm_panel_agentpanel::activity::Trace;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GuidanceFinding {
    pub file: String,
    pub line: usize,
    pub stale_tool: String,
    pub context: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StreamingAndGuidanceReport {
    pub streaming_cases_total: usize,
    pub glue_defects: usize,
    pub oversplit_defects: usize,
    pub streaming_defect_examples: Vec<String>,
    pub stale_guidance_refs: usize,
    pub guidance_findings: Vec<GuidanceFinding>,
}

struct StreamingCase {
    label: String,
    events: Vec<Value>,
    forbidden_glue: String,
}

fn build_100_streaming_cases() -> Vec<StreamingCase> {
    let mut cases = Vec::with_capacity(100);

    // Group 1 (20 cases): Consecutive sentence-ending `answer` events without trailing space.
    let pairs_1 = [
        ("Applied the change.", "I'll check the layout now.", "change.I'll"),
        ("Updated the title.", "Next I will verify.", "title.Next"),
        ("Added the blur effect.", "Checking frames.", "effect.Checking"),
        ("Removed unused layers.", "Here is the summary:", "layers.Here"),
        ("Saved the workspace.", "Everything looks aligned.", "workspace.Everything"),
        ("Switched to After Effects keymap.", "You can test cmd+t now.", "keymap.You"),
        ("Created 3 keyframes.", "Let me render a preview.", "keyframes.Let"),
        ("Done!", "All checks passed.", "Done!All"),
        ("Ready?", "Let's inspect the timeline.", "Ready?Let's"),
        ("Note:", "Only one Undo step was created.", "Note:Only"),
        ("Set opacity to 80%.", "Now adjusting scale.", "80%.Now"),
        ("Grouped the lower third.", "Moving it to safe margin.", "third.Moving"),
        ("Imported audio.wav.", "Measuring loudness now.", "audio.wav.Measuring"),
        ("Trimmed the tail clip.", "Closing the gap.", "clip.Closing"),
        ("Reset theme tokens.", "Dark mode is active.", "tokens.Dark"),
        ("Added marker at 2.5s.", "Rendering comparison.", "2.5s.Rendering"),
        ("Fixed the typo.", "Re-running type-check.", "typo.Re-running"),
        ("Selected the text layer.", "Updating font weight.", "layer.Updating"),
        ("Export queued.", "Polling status now.", "queued.Polling"),
        ("Completed step 1.", "Moving to step 2.", "1.Moving"),
    ];
    for (idx, (a, b, glue)) in pairs_1.iter().enumerate() {
        cases.push(StreamingCase {
            label: format!("consecutive-sentence-{idx}"),
            events: vec![
                json!({"kind": "answer", "text": a}),
                json!({"kind": "answer", "text": b}),
            ],
            forbidden_glue: (*glue).to_owned(),
        });
    }

    // Group 2 (20 cases): Hidden placement thought (`POWERMOVE_UI_TARGET ...`) between two `answer` events.
    for idx in 0..20 {
        let first = format!("Step {idx} complete.");
        let second = format!("Inspecting panel {idx}.");
        let glue = "complete.Inspecting".to_owned();
        cases.push(StreamingCase {
            label: format!("hidden-placement-thought-{idx}"),
            events: vec![
                json!({"kind": "answer", "text": first}),
                json!({
                    "kind": "thought",
                    "text": format!("POWERMOVE_UI_TARGET {{\"kind\":\"panel\",\"id\":\"timeline\",\"label\":\"Timeline {idx}\"}}")
                }),
                json!({"kind": "answer", "text": second}),
            ],
            forbidden_glue: glue,
        });
    }

    // Group 3 (20 cases): Distinct `itemId` / `messageId` answer blocks (multi-message turns).
    for idx in 0..20 {
        let first = format!("First block {idx} finished.");
        let second = format!("Second block {idx} starts here.");
        let glue = "finished.Second".to_owned();
        cases.push(StreamingCase {
            label: format!("distinct-item-id-{idx}"),
            events: vec![
                json!({"kind": "answer", "itemId": format!("msg-a-{idx}"), "text": first}),
                json!({"kind": "answer", "itemId": format!("msg-b-{idx}"), "text": second}),
            ],
            forbidden_glue: glue,
        });
    }

    // Group 4 (20 cases): Markdown block transitions (headings, lists, code fences, blockquotes).
    let md_pairs = [
        ("Summary:", "- Added layer", "Summary:- Added"),
        ("Changes:", "1. Moved dock", "Changes:1. Moved"),
        ("Done.", "## Verification", "Done.##"),
        ("Result:", "### Details", "Result:###"),
        ("Code:", "```ts\nreturn 1;\n```", "Code:```ts"),
        ("```ts\nreturn 1;\n```", "All good.", "```All"),
        ("Checked.", "> Note: preserved edits.", "Checked.>"),
        ("First paragraph.", "Second paragraph.", "paragraph.Second"),
        ("List complete.", "* Item A", "complete.* Item"),
        ("Heading.", "---", "Heading.---"),
        ("Updated **bold**.", "Next **item**.", "**bold**.Next"),
        ("See `pm.layers`.", "Also `pm.effects`.", "`.Also"),
        ("Step A done.", "Step B next.", "done.Step"),
        ("Pass 1.", "Pass 2.", "1.Pass"),
        ("Checked [timeline].", "Checked [viewer].", "].Checked"),
        ("Phase 1:", "- Layout", "1:- Layout"),
        ("Phase 2:", "- Theme", "2:- Theme"),
        ("Output:", "{\"ok\":true}", "Output:{\"ok\""),
        ("{\"ok\":true}", "Verified.", "}Verified."),
        ("End of log.", "**Outcome:** Ready.", "log.**Outcome:**"),
    ];
    for (idx, (a, b, glue)) in md_pairs.iter().enumerate() {
        cases.push(StreamingCase {
            label: format!("markdown-boundary-{idx}"),
            events: vec![
                json!({"kind": "answer", "text": a}),
                json!({"kind": "answer", "text": b}),
            ],
            forbidden_glue: (*glue).to_owned(),
        });
    }

    // Group 5 (20 cases): Punctuation/bracket/quote boundaries across multi-chunk streams.
    let real_punct_pairs = [
        ("(done)", "Checking next.", ")Checking"),
        ("[ok]", "Proceeding.", "]Proceeding"),
        ("\"Title\"", "Added at 0s.", "\"Added"),
        ("'Layer 1'", "Locked.", "'Locked"),
        ("Wait...", "Found it.", "...Found"),
        ("Done!", "Next step.", "!Next"),
        ("Ready?", "Yes.", "?Yes"),
        ("Count: 5.", "Total: 10.", "5.Total"),
        ("Width 1920px.", "Height 1080px.", "1920px.Height"),
        ("Updated.", "I'll inspect.", "Updated.I'll"),
        ("Changed.", "We're set.", "Changed.We're"),
        ("Saved.", "It's live.", "Saved.It's"),
        ("Built.", "No errors.", "Built.No"),
        ("Checked.", "Zero warnings.", "Checked.Zero"),
        ("Applied.", "Rendering.", "Applied.Rendering"),
        ("Finished!", "Closing.", "Finished!Closing"),
        ("Verified?", "Confirmed.", "Verified?Confirmed"),
        ("Aligned.", "Centered.", "Aligned.Centered"),
        ("Muted.", "Ducked.", "Muted.Ducked"),
        ("Exported.", "Done.", "Exported.Done"),
    ];
    for (idx, (a, b, glue)) in real_punct_pairs.iter().enumerate() {
        cases.push(StreamingCase {
            label: format!("punct-join-{idx}"),
            events: vec![
                json!({"kind": "answer", "itemId": format!("p1-{idx}"), "text": a}),
                json!({"kind": "answer", "itemId": format!("p2-{idx}"), "text": b}),
            ],
            forbidden_glue: (*glue).to_owned(),
        });
    }

    assert_eq!(cases.len(), 100);
    cases
}

fn check_oversplits() -> usize {
    let delta_cases: &[(&[&str], &str)] = &[
        (&["Hel", "lo ", "world."], "Hello world."),
        (&["pm.", "layers.", "list()"], "pm.layers.list()"),
        (&["v1.", "2.0"], "v1.2.0"),
        (&["api.", "d.ts"], "api.d.ts"),
        (&["col", "or", "Wheels"], "colorWheels"),
        (&["3.", "14159"], "3.14159"),
        (&["https://", "example.", "com/path"], "https://example.com/path"),
        (&["foo_", "bar_", "baz"], "foo_bar_baz"),
        (&["100", "%"], "100%"),
        (&["#FF", "6B", "1A"], "#FF6B1A"),
    ];
    let mut defects = 0usize;
    for (chunks, expected) in delta_cases {
        let mut trace = Trace::default();
        for (i, chunk) in chunks.iter().enumerate() {
            let _ = trace.receive(&json!({"kind": "answer", "text": chunk}), i as u64 + 1);
        }
        let _ = trace.seal(100);
        let combined: String = trace
            .rows
            .values()
            .filter_map(|v| v["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if combined != *expected {
            defects += 1;
        }
    }
    defects
}

pub(crate) const STALE_DIRECT_TOOLS: &[&str] = &[
    "get_panel_state",
    "set_panel_layout",
    "get_panel_layout",
    "get_workspace_state",
    "interact_panel",
    "computer_use_panel",
    "open_panel",
    "panel_begin",
    "panel_build",
    "publish_extensions",
    "publish_extension",
    "validate_effect_extension",
    "validate_effect",
    "fork_builtin_extension",
    "stage_fork_rebase",
    "apply_commands",
    "edit_video",
    "edit_3d",
    "edit_layer_strips",
    "get_project_state",
    "select_layers",
    "run_command",
    "add_effect",
    "set_property",
    "set_layer",
    "group_layers",
    "add_marker",
    "list_media",
    "list_commands",
];

pub(crate) fn contains_word_token(line: &str, token: &str) -> bool {
    let bytes = line.as_bytes();
    let tbytes = token.as_bytes();
    let mut pos = 0usize;
    while let Some(found) = line[pos..].find(token) {
        let start = pos + found;
        let end = start + tbytes.len();
        let left_ok = start == 0 || {
            let b = bytes[start - 1];
            !b.is_ascii_alphanumeric() && b != b'_' && b != b'.'
        };
        let right_ok = end == bytes.len() || {
            let b = bytes[end];
            !b.is_ascii_alphanumeric() && b != b'_'
        };
        if left_ok && right_ok {
            return true;
        }
        pos = start + 1;
    }
    false
}

fn is_rust_dispatch_or_table_line(line: &str, tool: &str) -> bool {
    let trimmed = line.trim();
    // Comments or exact array/match keys for legacy dispatch compatibility.
    if trimmed.starts_with("//") {
        return true;
    }
    if trimmed == format!("\"{tool}\",") || trimmed == format!("\"{tool}\"") {
        return true;
    }
    if trimmed.contains(&format!("name == \"{tool}\""))
        || trimmed.contains(&format!("name != \"{tool}\""))
        || trimmed.contains(&format!("dispatch(\"{tool}\""))
        || trimmed.contains(&format!("place(\n"))
        || trimmed.contains(&format!("place(self, \"{tool}\""))
        || trimmed.contains(&format!("attach_hold_note(\"{tool}\""))
        || trimmed.contains(&format!("\"{tool}\" =>"))
        || trimmed.contains(&format!("matches!(name,"))
        || trimmed.contains(&format!(".{tool}("))
        || trimmed.contains(&format!("host.{tool}"))
    {
        return true;
    }
    // Non-string code usage.
    !trimmed.contains('"') && !trimmed.contains("r#\"") && !trimmed.contains('\'')
}

pub fn audit_guidance_files() -> Vec<GuidanceFinding> {
    let root = repo_root();
    let mut files: Vec<String> = [
        "apps/native/crates/agents/src/context.rs",
        "apps/native/crates/agents/src/agent/instructions.md",
        "apps/native/crates/agents/src/aero/addendum.md",
        "apps/native/crates/mcp/src/session.rs",
        "apps/native/js/v4/api-pack/EXTENSIONS.md",
        "apps/native/js/compat/api-pack/HANDOFF.md",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();

    let skills_dir = root.join("apps/native/crates/agents/skills");
    if let Ok(entries) = fs::read_dir(&skills_dir) {
        let mut skill_files: Vec<String> = entries
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let p = e.path().join("SKILL.md");
                p.is_file().then(|| {
                    format!(
                        "apps/native/crates/agents/skills/{}/SKILL.md",
                        e.file_name().to_string_lossy()
                    )
                })
            })
            .collect();
        skill_files.sort();
        files.extend(skill_files);
    }

    let mut findings = Vec::new();
    for rel in files {
        let path = root.join(&rel);
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        let is_rust = rel.ends_with(".rs");
        let mut in_test_mod = false;
        let mut in_raw_prose = false;

        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            if is_rust && trimmed == "#[cfg(test)]" {
                in_test_mod = true;
            }
            if in_test_mod {
                continue;
            }
            if is_rust {
                if let Some(at) = line.find("r#\"") {
                    let rest = &line[at + 3..];
                    if !rest.contains("\"#") {
                        in_raw_prose = true;
                    }
                } else if in_raw_prose {
                    // Scan raw string prose lines.
                } else if is_rust_dispatch_or_table_line(line, "")
                    || (!line.contains('"') && !trimmed.is_empty())
                {
                    continue;
                }
            }

            for &tool in STALE_DIRECT_TOOLS {
                // Skip if the tool is actually exposed in AGENT_TOOLS.
                if AGENT_TOOLS.contains(&tool) {
                    continue;
                }
                if is_rust && !in_raw_prose && is_rust_dispatch_or_table_line(line, tool) {
                    continue;
                }
                // Skip if the line has no string quote at all in Rust outside raw blocks.
                if is_rust && !in_raw_prose && !line.contains('"') {
                    continue;
                }
                if contains_word_token(line, tool) {
                    // Ignore JSON `type: "add_effect"` / `ToolArgs["..."]` schema lines.
                    if line.contains(&format!("\"type\":\"{tool}\""))
                        || line.contains(&format!("type: \"{tool}\""))
                        || line.contains(&format!("ToolArgs[\"{tool}\"]"))
                    {
                        continue;
                    }
                    findings.push(GuidanceFinding {
                        file: rel.to_owned(),
                        line: idx + 1,
                        stale_tool: tool.to_owned(),
                        context: trimmed.chars().take(140).collect(),
                    });
                }
            }

            if is_rust && in_raw_prose && line.contains("\"#") && !line.contains("r#\"") {
                in_raw_prose = false;
            }
        }
    }
    findings
}

pub fn run() -> StreamingAndGuidanceReport {
    let cases = build_100_streaming_cases();
    let mut glue_defects = 0usize;
    let mut examples = Vec::new();

    for (idx, case) in cases.iter().enumerate() {
        let mut trace = Trace::default();
        for (step, ev) in case.events.iter().enumerate() {
            let _ = trace.receive(ev, (step + 1) as u64);
        }
        let _ = trace.seal(1000);
        let rendered: String = trace
            .rows
            .values()
            .filter(|v| v["kind"] == "text")
            .filter_map(|v| v["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if rendered.contains(&case.forbidden_glue) {
            glue_defects += 1;
            if examples.len() < 10 {
                examples.push(format!(
                    "case #{} ({}): found {:?} in {:?}",
                    idx + 1,
                    case.label,
                    case.forbidden_glue,
                    rendered
                ));
            }
        }
    }

    let oversplit_defects = check_oversplits();
    let guidance_findings = audit_guidance_files();

    StreamingAndGuidanceReport {
        streaming_cases_total: cases.len(),
        glue_defects,
        oversplit_defects,
        streaming_defect_examples: examples,
        stale_guidance_refs: guidance_findings.len(),
        guidance_findings,
    }
}
