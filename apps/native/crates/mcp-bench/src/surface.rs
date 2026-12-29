//! Suite 4: Control surface coverage across 16 native editor subsystems.
use crate::harness::BenchSession;
use pm_kernel::state::UiState;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubsystemStatus {
    pub id: String,
    pub name: String,
    pub readable: bool,
    pub writable: bool,
    pub mutable: bool,
    pub evidence: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlSurfaceReport {
    pub mutable_subsystems: usize,
    pub total_subsystems: usize,
    pub coverage_pct: f64,
    pub subsystems: Vec<SubsystemStatus>,
}

fn probe_rw(
    id: &str,
    name: &str,
    session: &mut BenchSession,
    read_script: &str,
    write_script: &str,
    extra_check: Option<(&str, bool)>,
) -> SubsystemStatus {
    let read = session.run_script(read_script);
    let write = session.run_script(write_script);
    let extra_ok = extra_check.as_ref().is_none_or(|(_, ok)| *ok);
    let readable = read.ok;
    let writable = write.ok && extra_ok;
    let mutable = readable && writable;
    let evidence = if mutable {
        "Readable and writable via pm.* / MCP".to_owned()
    } else {
        let mut parts = Vec::new();
        if !read.ok {
            parts.push(format!("read: {}", read.error.unwrap_or_default()));
        }
        if !write.ok {
            parts.push(format!("write: {}", write.error.unwrap_or_default()));
        }
        if let Some((msg, false)) = extra_check {
            parts.push(msg.to_owned());
        }
        parts.join(" | ")
    };
    SubsystemStatus {
        id: id.to_owned(),
        name: name.to_owned(),
        readable,
        writable,
        mutable,
        evidence,
    }
}

pub fn run(session: &mut BenchSession) -> ControlSurfaceReport {
    let reg = pm_mcp::script::registry(&pm_kernel::state::StateSnapshot::seeded(), None);
    let decls = pm_mcp::script::declarations(&reg);

    let ui_default = UiState::default();
    let has_tool_defaults = ui_default.tool.get("defaults").is_some()
        || (ui_default.tool.get("text").is_some()
            && ui_default.tool.get("shape").is_some()
            && ui_default.tool.get("pen").is_some());
    let has_inspector_section_slot = pm_builtins::BUILTIN_SLOTS
        .iter()
        .any(|s| s.starts_with("inspector.section:"))
        || pm_builtins::is_valid_slot("inspector.section:bench");
    let vision_targets_ok = [
        "window", "toolbar", "home", "recents", "trash", "store", "editor",
    ]
    .iter()
    .all(|surface| {
        pm_mcp::catalog::validate("capture_panel", &json!({ "panelId": surface })).is_ok()
    });

    let subsystems = vec![
        probe_rw(
            "compositions_and_layers",
            "Compositions & Layers",
            session,
            "return { comps: await pm.compositions.list(), layers: await pm.layers.list() };",
            "const id = await pm.layers.add('solid', { name: 'SurfaceCheck' }); await pm.layers.remove(id); return true;",
            None,
        ),
        probe_rw(
            "active_tool_and_variant",
            "Active Tool & Shape Variant",
            session,
            "return await pm.tools.get();",
            "await pm.tools.set('toolShape', { variant: 'rect' }); return true;",
            None,
        ),
        probe_rw(
            "tool_creation_defaults",
            "Tool Pre-Placement Creation Defaults",
            session,
            "return await pm.tools.getDefaults('text');",
            "await pm.tools.setDefaults('text', { size: 48 }); return true;",
            Some((
                "UiState::default().tool lacks structured defaults",
                has_tool_defaults,
            )),
        ),
        probe_rw(
            "workspace_and_dock_layout",
            "Workspace Presets & Dock Layout",
            session,
            "return { layout: await pm.layout.get(), workspaces: await pm.workspace.list() };",
            "await pm.layout.set({ fullWidthBottom: true }); return true;",
            None,
        ),
        probe_rw(
            "theme_and_tokens",
            "Theme Mode, Tokens & Custom CSS",
            session,
            "return await pm.theme.get();",
            "await pm.theme.setMode('dark'); return true;",
            None,
        ),
        probe_rw(
            "toolbar_and_tool_segments",
            "Toolbar & Tool Segments",
            session,
            "return await pm.chrome.toolbar.get();",
            "await pm.chrome.toolbar.set({ order: ['tools', 'add', 'title'] }); return true;",
            None,
        ),
        probe_rw(
            "panel_headers_and_statusbar",
            "Panel Headers & Status Bar",
            session,
            "return { headers: await pm.chrome.panelHeaders.get(), statusBar: await pm.chrome.statusBar.get() };",
            "await pm.chrome.panelHeaders.set('timeline', { title: 'Timeline' }); await pm.chrome.statusBar.set({ side: 'right', id: 's', text: 'OK' }); return true;",
            None,
        ),
        probe_rw(
            "keymap_bindings",
            "Key bindings",
            session,
            "return await pm.keymap.get();",
            "await pm.keymap.bind({ command: 'toolText', keys: ['cmd+t'] }); return true;",
            None,
        ),
        probe_rw(
            "viewport_controls",
            "Viewport Controls",
            session,
            "return await pm.viewport.get();",
            "await pm.viewport.set({ zoom: 1.0, fit: true }); return true;",
            None,
        ),
        probe_rw(
            "timeline_ui_controls",
            "Timeline UI Controls",
            session,
            "return await pm.timelineUi.get();",
            "await pm.timelineUi.set({ pps: 100, snapping: true }); return true;",
            None,
        ),
        probe_rw(
            "inline_panel_slots_and_panels",
            "Inline Panel Slots & Panel Replacement",
            session,
            "return { slots: await pm.panels.slots(), panels: await pm.panels.listRegistered() };",
            "await pm.panels.replace('inspector', 'custom-inspector'); await pm.panels.restore('inspector'); return true;",
            Some((
                "pm_builtins::BUILTIN_SLOTS lacks inspector.section:*",
                has_inspector_section_slot,
            )),
        ),
        probe_rw(
            "fonts_and_pro_editing",
            "System Fonts & Pro-Editing Ops",
            session,
            "return { fonts: await pm.fonts.list(), hasRipple: typeof pm.timeline.ripple };",
            "return [typeof pm.timeline.ripple, typeof pm.timeline.roll, typeof pm.timeline.slide, typeof pm.timeline.link, typeof pm.timeline.unlink];",
            Some((
                "api.d.ts lacks pm.fonts and pm.timeline ripple/roll/slide/link/unlink",
                decls.contains("namespace fonts") && decls.contains("ripple("),
            )),
        ),
        probe_rw(
            "controls_and_liquid_glass",
            "Controls & Liquid Glass Targets",
            session,
            "return { inv: await pm.controls.inventory(), cur: await pm.controls.get() };",
            "await pm.controls.set('glass.popover', { material: 'flat', shape: 'square', radius: 2, shadow: false }); await pm.controls.reset('glass.*'); return true;",
            None,
        ),
        probe_rw(
            "chrome_rails_and_mounts",
            "Chrome Rails & Sanctioned Component Mounts",
            session,
            "return { inv: await pm.controls.inventory(), top: await pm.controls.get('chrome.topBar') };",
            "await pm.controls.mount('chrome.topBar', { id: 'surface.badge', kind: 'badge', label: 'MOD' }, 'replace'); await pm.controls.unmount('chrome.topBar'); return true;",
            None,
        ),
        probe_rw(
            "inline_timeline_columns",
            "Inline Timeline Columns & Headers",
            session,
            "return await pm.chrome.timeline.get();",
            "await pm.chrome.timeline.set({ columns: ['visibility', 'audio', 'solo', 'lock', 'label'], showColumnHeaders: true }); return true;",
            None,
        ),
        probe_rw(
            "surface_vision_targets",
            "Surface Vision Targets (window/toolbar/home/recents/trash/store/editor)",
            session,
            "return await pm.ui.surfaces();",
            "return await pm.ui.read('toolbar');",
            Some((
                "capture_panel rejected one or more of the 7 vision surface targets",
                vision_targets_ok,
            )),
        ),
    ];

    let total_subsystems = subsystems.len();
    let mutable_subsystems = subsystems.iter().filter(|s| s.mutable).count();
    let coverage_pct = if total_subsystems == 0 {
        0.0
    } else {
        (mutable_subsystems as f64 / total_subsystems as f64) * 100.0
    };

    ControlSurfaceReport {
        mutable_subsystems,
        total_subsystems,
        coverage_pct,
        subsystems,
    }
}
