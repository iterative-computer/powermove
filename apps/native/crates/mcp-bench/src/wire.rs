//! Suite 3: Wire efficiency (round-trip call counts & UTF-8 byte cost).
use crate::harness::BenchSession;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireEfficiencyReport {
    pub overview_bytes: usize,
    pub overview_text_bytes: usize,
    pub compact_overview_available: bool,
    pub compact_overview_bytes: Option<usize>,
    pub full_discovery_calls: usize,
    pub full_discovery_bytes: usize,
    pub full_discovery_surfaces_missing: Vec<String>,
    pub full_discovery_fallback_probe_bytes: usize,
    pub ae_transform_available: bool,
    pub ae_transform_calls: usize,
    pub ae_transform_bytes: usize,
    pub ae_transform_blocked_reason: Option<String>,
}

pub fn run(session: &mut BenchSession) -> WireEfficiencyReport {
    // 1. Overview bytes.
    let overview = session.run_types(&["overview"]);
    let overview_bytes = overview.response_bytes;
    let overview_text_bytes = overview.text_bytes;

    // Probe optional compact overview topic if available.
    let mut compact_overview_available = false;
    let mut compact_overview_bytes = None;
    for candidate in ["compact", "overview-compact"] {
        let probe = session.run_types(&[candidate]);
        if !probe.is_error && !probe.declarations.is_empty() {
            compact_overview_available = true;
            compact_overview_bytes = Some(probe.response_bytes);
            break;
        }
    }

    // 2. Full discovery calls & bytes: start_session + overview + full state inspection.
    let mut full_discovery_calls = 1; // start_session already measured on session
    let mut full_discovery_bytes = session.start_response_bytes;

    full_discovery_calls += 1;
    full_discovery_bytes += overview_bytes;

    let combined = session.run_script(
        "const project = await pm.project.state(); const layout = await pm.layout.get(); const tool = await pm.tools.get(); const theme = await pm.theme.get(); const keymap = await pm.keymap.get(); return { project, layout, tool, theme, keymap };",
    );
    full_discovery_calls += 1;
    full_discovery_bytes += combined.response_bytes;

    let mut full_discovery_surfaces_missing = Vec::new();
    let mut full_discovery_fallback_probe_bytes = 0usize;

    if !combined.ok {
        let probes = [
            ("project", "return await pm.project.state();"),
            ("layout", "return await pm.layout.get();"),
            ("tool", "return await pm.tools.get();"),
            ("theme", "return await pm.theme.get();"),
            ("keymap", "return await pm.keymap.get();"),
        ];
        for (name, script) in probes {
            let out = session.run_script(script);
            full_discovery_fallback_probe_bytes += out.response_bytes;
            if !out.ok {
                full_discovery_surfaces_missing.push(name.to_owned());
            }
        }
        for (tool_name, args) in [
            ("get_panel_layout", json!({})),
            ("get_workspace_state", json!({})),
            ("list_commands", json!({})),
        ] {
            let (_, bytes, _) = session.call_tool(tool_name, args);
            full_discovery_fallback_probe_bytes += bytes;
        }
    }

    // 3. Full After Effects transformation via run_script.
    let ae_script = r#"
await pm.workspace.applyPreset("after-effects");
await pm.layout.set({ fullWidthBottom: true });
await pm.theme.setMode("dark");
await pm.keymap.setPreset("after-effects");
await pm.chrome.toolbar.set({ order: ["tools", "add", "title"], toolSegments: ["select", "text", "shape", "pen"] });
await pm.chrome.panelHeaders.set("timeline", { title: "Timeline", badge: "AE" });
return { applied: true };
"#;
    let ae = session.run_script(ae_script);

    WireEfficiencyReport {
        overview_bytes,
        overview_text_bytes,
        compact_overview_available,
        compact_overview_bytes,
        full_discovery_calls,
        full_discovery_bytes,
        full_discovery_surfaces_missing,
        full_discovery_fallback_probe_bytes,
        ae_transform_available: ae.ok,
        ae_transform_calls: 1,
        ae_transform_bytes: ae.response_bytes,
        ae_transform_blocked_reason: (!ae.ok).then(|| ae.error.unwrap_or_default()),
    }
}
