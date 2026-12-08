//! Suite 1: 30 real-world agent & MCP zero-wall capability tasks.
use crate::harness::{BenchSession, ScriptOutcome, repo_root};
use pm_kernel::state::UiState;
use pm_shell::layout::{Dock, Group, Layout, Rect};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskResult {
    pub id: usize,
    pub name: String,
    pub category: String,
    pub passed: bool,
    pub wall_reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CapabilityBatteryReport {
    pub passed: usize,
    pub total: usize,
    pub pass_rate_pct: f64,
    pub walls_hit: usize,
    pub tasks: Vec<TaskResult>,
}

fn from_script(id: usize, name: &str, category: &str, outcome: ScriptOutcome) -> TaskResult {
    TaskResult {
        id,
        name: name.to_owned(),
        category: category.to_owned(),
        passed: outcome.ok,
        wall_reason: if outcome.ok {
            None
        } else {
            outcome.error.or_else(|| Some("script failed".to_owned()))
        },
    }
}

fn check_uistate_and_publication(id: usize, name: &str, category: &str) -> TaskResult {
    let ui = UiState::default();
    let has_text_defaults = ui.tool.get("defaults").is_some_and(|d| d.get("text").is_some())
        || ui.tool.get("text").is_some();
    let has_shape_defaults = ui.tool.get("defaults").is_some_and(|d| d.get("shape").is_some())
        || ui.tool.get("shape").is_some();
    let has_pen_defaults = ui.tool.get("defaults").is_some_and(|d| d.get("pen").is_some())
        || ui.tool.get("pen").is_some();

    let pub_path = repo_root().join("apps/native/crates/builtins/src/publication.rs");
    let pub_src = std::fs::read_to_string(&pub_path).unwrap_or_default();
    let inspector_tracks_tool = pub_src
        .lines()
        .any(|line| line.contains("\"inspector\"") && line.contains("\"tool\""))
        || pub_src.contains("ui_state.tool");

    let mut gaps = Vec::new();
    if !(has_text_defaults && has_shape_defaults && has_pen_defaults) {
        gaps.push(format!(
            "UiState::default().tool lacks structured pre-placement defaults (got {})",
            pm_model::json::to_canonical_string(&ui.tool)
        ));
    }
    if !inspector_tracks_tool {
        gaps.push(
            "builtins/src/publication.rs inspector inputs do not track UiState::tool changes"
                .to_owned(),
        );
    }

    let passed = gaps.is_empty();
    TaskResult {
        id,
        name: name.to_owned(),
        category: category.to_owned(),
        passed,
        wall_reason: (!passed).then(|| gaps.join("; ")),
    }
}

fn check_full_width_bottom_dock(
    id: usize,
    name: &str,
    category: &str,
    session: &mut BenchSession,
) -> TaskResult {
    // Test pm_shell::Layout geometry with a full-width bottom flag in JSON,
    // AND probe pm.layout via run_script.
    let raw = serde_json::json!({
        "version": 1,
        "workspace": "after-effects-test",
        "full_width_bottom": true,
        "bottom_spans_right": true,
        "flex_bases": {},
        "docks": [
            { "id": "left", "size": 240.0, "groups": [{ "tabs": ["assets"], "active": 0, "size": null, "collapsed": false }], "collapsed": false },
            { "id": "center", "size": null, "groups": [{ "tabs": ["viewer"], "active": 0, "size": null, "collapsed": false }], "collapsed": false },
            { "id": "bottom", "size": 240.0, "groups": [{ "tabs": ["timeline"], "active": 0, "size": null, "collapsed": false }], "collapsed": false },
            { "id": "right", "size": 320.0, "groups": [{ "tabs": ["inspector"], "active": 0, "size": null, "collapsed": false }], "collapsed": false }
        ]
    });
    let layout: Layout = match serde_json::from_value(raw) {
        Ok(l) => l,
        Err(e) => {
            return TaskResult {
                id,
                name: name.to_owned(),
                category: category.to_owned(),
                passed: false,
                wall_reason: Some(format!("Layout deserialize failed: {e}")),
            };
        }
    };
    let bounds = Rect {
        x: 0.0,
        y: 0.0,
        w: 1440.0,
        h: 900.0,
    };
    let geom = layout.geometry(bounds, pm_shell::scale());
    let bottom_idx = layout.docks.iter().position(|d| d.id == "bottom");
    let bottom_rect = bottom_idx.and_then(|di| {
        geom.panels
            .iter()
            .find(|p| p.dock == di)
            .map(|p| p.rect)
    });

    // Also construct a typed Layout directly in case a future field is required.
    let _typed = Layout {
        flex_bases: BTreeMap::new(),
        version: 1,
        workspace: "test".into(),
        docks: vec![Dock {
            id: "bottom".into(),
            size: Some(240.0),
            groups: vec![Group {
                tabs: vec!["timeline".into()],
                active: 0,
                size: None,
                collapsed: false,
            }],
            collapsed: false,
        }],
        full_width_bottom: true,
        horizontal_docks: Default::default(),
        row_groups: Default::default(),
        closed: Default::default(),
    };

    let script = session.run_script(
        "await pm.layout.set({ fullWidthBottom: true }); const g = await pm.layout.get(); return g;",
    );

    let span_ok = bottom_rect.is_some_and(|r| r.w >= 1430.0);
    let passed = span_ok && script.ok;
    let mut reasons = Vec::new();
    if !span_ok {
        let actual_w = bottom_rect.map_or(0.0, |r| r.w);
        reasons.push(format!(
            "pm_shell::Layout bottom dock width is {actual_w:.1}px on 1440px viewport (does not span under right dock)"
        ));
    }
    if !script.ok {
        reasons.push(
            script
                .error
                .unwrap_or_else(|| "pm.layout.set({ fullWidthBottom: true }) failed".to_owned()),
        );
    }

    TaskResult {
        id,
        name: name.to_owned(),
        category: category.to_owned(),
        passed,
        wall_reason: (!passed).then(|| reasons.join("; ")),
    }
}

pub fn run(session: &mut BenchSession) -> CapabilityBatteryReport {
    let mut tasks = Vec::with_capacity(30);

    // --- Tools & Pre-Placement Creation Defaults (1..=6) ---
    tasks.push(from_script(
        1,
        "Read active tool & shape variant via pm.tools.get()",
        "tools_and_defaults",
        session.run_script(
            "const t = await pm.tools.get(); if (!t || typeof t.tool !== 'string') throw new Error('missing tool'); return t;",
        ),
    ));
    tasks.push(from_script(
        2,
        "Switch active tool (toolText, toolShape) via pm.tools.set(...)",
        "tools_and_defaults",
        session.run_script(
            "await pm.tools.set('toolText'); const a = await pm.tools.get(); await pm.tools.set('toolShape', { variant: 'ellipse' }); const b = await pm.tools.get(); return { a, b };",
        ),
    ));
    tasks.push(from_script(
        3,
        "Read/write Text tool pre-placement defaults via pm.tools.setDefaults('text', ...)",
        "tools_and_defaults",
        session.run_script(
            "await pm.tools.setDefaults('text', { font: 'Inter', size: 64, color: '#FFFFFF', weight: 700, italic: false, align: 'center', tracking: 10, leading: 72 }); return await pm.tools.get();",
        ),
    ));
    tasks.push(from_script(
        4,
        "Read/write Shape tool pre-placement defaults via pm.tools.setDefaults('shape', ...)",
        "tools_and_defaults",
        session.run_script(
            "await pm.tools.setDefaults('shape', { variant: 'rect', fill: '#FF6B1A', stroke: '#FFFFFF', strokeWidth: 2, cornerRadius: 12 }); return await pm.tools.get();",
        ),
    ));
    tasks.push(from_script(
        5,
        "Read/write Pen tool pre-placement defaults via pm.tools.setDefaults('pen', ...)",
        "tools_and_defaults",
        session.run_script(
            "await pm.tools.setDefaults('pen', { stroke: '#00D4FF', strokeWidth: 3, fill: '#00000000', closed: false }); return await pm.tools.get();",
        ),
    ));
    tasks.push(check_uistate_and_publication(
        6,
        "UiState::tool pre-placement defaults + builtins::publication tracks tool for inspector",
        "tools_and_defaults",
    ));

    // --- Full Editor & App Layout Control — "Make It Look Like After Effects" (7..=18) ---
    tasks.push(check_full_width_bottom_dock(
        7,
        "Full-width bottom timeline dock spanning under right dock",
        "layout_and_workspace",
        session,
    ));
    tasks.push(from_script(
        8,
        "Programmatic full layout tree get/set preserving tabbed groups, active, collapsed, flex_bases",
        "layout_and_workspace",
        session.run_script(
            "const cur = await pm.layout.get(); await pm.layout.set(cur); return await pm.layout.get();",
        ),
    ));
    tasks.push(from_script(
        9,
        "Move/tab/resize/collapse/maximize panels via pm.layout.*",
        "layout_and_workspace",
        session.run_script(
            "await pm.layout.movePanel('fxbrowser', 'left'); await pm.layout.tabWith('easing', 'inspector'); await pm.layout.setSizes({ left: 260, right: 320, bottom: 240 }); await pm.layout.collapse('left', true); await pm.layout.maximize('viewer'); return await pm.layout.get();",
        ),
    ));
    tasks.push(from_script(
        10,
        "Floating/popout panel control via pm.layout.popout / dockFloating",
        "layout_and_workspace",
        session.run_script(
            "const f = await pm.layout.popout('inspector', { x: 100, y: 100, width: 340, height: 600 }); await pm.layout.dockFloating(f.id ?? 'inspector', 'right'); return true;",
        ),
    ));
    tasks.push(from_script(
        11,
        "Workspace preset full CRUD (list/create/activate/duplicate/rename/delete/reset/exportJson/importJson)",
        "layout_and_workspace",
        session.run_script(
            "const list = await pm.workspace.list(); const id = await pm.workspace.create({ name: 'Bench WS' }); await pm.workspace.activate(id); const dup = await pm.workspace.duplicate(id, 'Bench WS 2'); await pm.workspace.rename(dup, 'Bench WS Renamed'); const raw = await pm.workspace.exportJson(dup); await pm.workspace.importJson(raw); await pm.workspace.delete(dup); await pm.workspace.delete(id); await pm.workspace.reset('design'); return list;",
        ),
    ));
    tasks.push(from_script(
        12,
        "One-shot workspace preset transform via pm.workspace.applyPreset('after-effects')",
        "layout_and_workspace",
        session.run_script("return await pm.workspace.applyPreset('after-effects');"),
    ));
    tasks.push(from_script(
        13,
        "Theme mode + live design token patch + custom CSS + reset via pm.theme.*",
        "layout_and_workspace",
        session.run_script(
            "const before = await pm.theme.get(); await pm.theme.setMode('dark'); await pm.theme.patch({ 'colors.accent': 0x4C8DFF }); await pm.theme.applyCss(':root { --pm-accent: #4c8dff; }'); await pm.theme.reset(); return before;",
        ),
    ));
    tasks.push(from_script(
        14,
        "Toolbar customization (order, hidden, toolSegments) via pm.chrome.toolbar.get/set",
        "layout_and_workspace",
        session.run_script(
            "const tb = await pm.chrome.toolbar.get(); await pm.chrome.toolbar.set({ order: ['tools', 'add', 'title'], hidden: [], toolSegments: ['select', 'text', 'shape', 'pen'] }); return tb;",
        ),
    ));
    tasks.push(from_script(
        15,
        "Panel headers & status bar customization via pm.chrome.panelHeaders.set / statusBar.set",
        "layout_and_workspace",
        session.run_script(
            "await pm.chrome.panelHeaders.set('timeline', { title: 'Timeline', badge: 'AE' }); await pm.chrome.statusBar.set({ side: 'right', id: 'bench', text: 'Bench' }); return true;",
        ),
    ));
    tasks.push(from_script(
        16,
        "Keymap preset switching + bind/unbind + conflict check via pm.keymap.*",
        "layout_and_workspace",
        session.run_script(
            "await pm.keymap.setPreset('after-effects'); const conflicts = await pm.keymap.conflicts(); await pm.keymap.bind({ command: 'toolText', keys: ['cmd+t'] }); await pm.keymap.unbind({ command: 'toolText', keys: ['cmd+t'] }); return conflicts;",
        ),
    ));
    tasks.push(from_script(
        17,
        "Viewport controls (zoom, pan, fit, rulers, grid, guides, safeAreas) via pm.viewport.get/set",
        "layout_and_workspace",
        session.run_script(
            "const v = await pm.viewport.get(); await pm.viewport.set({ zoom: 1.5, pan: [10, 20], fit: false, rulers: true, grid: true, guides: true, safeAreas: true }); return v;",
        ),
    ));
    tasks.push(from_script(
        18,
        "Timeline UI controls (pps, scrollTime, snapping, shy, graph, columns) via pm.timelineUi.get/set",
        "layout_and_workspace",
        session.run_script(
            "const t = await pm.timelineUi.get(); await pm.timelineUi.set({ pps: 120, scrollTime: 0, snapping: true, shy: false, graph: false, columns: ['label', 'mode'] }); return t;",
        ),
    ));

    // --- Non-Destructive Panels, Extensions, Fonts & Pro-Editing (19..=24) ---
    let slot_valid = pm_builtins::BUILTIN_SLOTS
        .iter()
        .any(|s| s.starts_with("inspector.section:"))
        || pm_builtins::is_valid_slot("inspector.section:bench");
    let slots_script = session.run_script("return await pm.panels.slots();");
    let task19_ok = slot_valid && slots_script.ok;
    let mut t19_reasons = Vec::new();
    if !slot_valid {
        t19_reasons.push(
            "pm_builtins::ui_surfaces does not allow inspector.section:* inline slots".to_owned(),
        );
    }
    if !slots_script.ok {
        t19_reasons.push(
            slots_script
                .error
                .unwrap_or_else(|| "pm.panels.slots() unavailable".to_owned()),
        );
    }
    tasks.push(TaskResult {
        id: 19,
        name: "Properties panel inline section slots (inspector.section:* + pm.panels.slots())"
            .to_owned(),
        category: "panels_extensions_pro".to_owned(),
        passed: task19_ok,
        wall_reason: (!task19_ok).then(|| t19_reasons.join("; ")),
    });

    tasks.push(from_script(
        20,
        "Programmatic panel replacement & restore via pm.panels.listRegistered/replace/restore",
        "panels_extensions_pro",
        session.run_script(
            "const reg = await pm.panels.listRegistered(); await pm.panels.replace('inspector', 'custom-inspector'); await pm.panels.restore('inspector'); return reg;",
        ),
    ));
    tasks.push(from_script(
        21,
        "System fonts listing via pm.fonts.list()",
        "panels_extensions_pro",
        session.run_script(
            "const fonts = await pm.fonts.list(); if (!Array.isArray(fonts)) throw new Error('expected array'); return fonts.length;",
        ),
    ));
    tasks.push(from_script(
        22,
        "Pro-editing ops available directly in pm.timeline (ripple/roll/slide/link/unlink)",
        "panels_extensions_pro",
        session.run_script(
            "return [typeof pm.timeline.ripple, typeof pm.timeline.roll, typeof pm.timeline.slide, typeof pm.timeline.link, typeof pm.timeline.unlink];",
        ),
    ));
    tasks.push(from_script(
        23,
        "Transactional pm.change(label, fn) sub-transactions & pm.context() (no longer NotYetBuilt)",
        "panels_extensions_pro",
        session.run_script(
            "const ctx = await pm.context(); await pm.change('Sub-tx', 'Benchmark', async () => { await pm.layers.add('solid', { name: 'Sub' }); }); return ctx;",
        ),
    ));
    tasks.push(from_script(
        24,
        "Non-blocking background export handle (pm.exports.video({ background: true }) + pm.exports.status) / pm.media.wait",
        "panels_extensions_pro",
        session.run_script(
            "const job = await pm.exports.video({ background: true }); const st = await pm.exports.status(job.jobId); return { job, st, waitType: typeof pm.media.wait };",
        ),
    ));

    // --- Baseline Core Editing Tasks (25..=30) ---
    tasks.push(from_script(
        25,
        "Create composition & add text layer via pm.text.add",
        "baseline_core_editing",
        session.run_script(
            "const comp = await pm.compositions.add({ name: 'Bench Comp', width: 1280, height: 720, fps: 30, duration: 5 }); const id = await pm.compositions.with(comp, async (p) => await p.text.add('Hello Powermove', { size: 64 })); return { comp, id };",
        ),
    ));
    tasks.push(from_script(
        26,
        "Add shape layer & set opacity keyframes via pm.layers / pm.keyframes",
        "baseline_core_editing",
        session.run_script(
            "const id = await pm.layers.add('shape', { name: 'Badge', content: { shape: 'rect', w: 200, h: 100 } }); await pm.keyframes.set(id, 'opacity', [{ time: 0, value: 0 }, { time: 1, value: 100 }]); const d = await pm.layers.get(id); return d.properties.find((p) => p.path === 'opacity');",
        ),
    ));
    tasks.push(from_script(
        27,
        "Apply effect & set parameters via pm.effects.add",
        "baseline_core_editing",
        session.run_script(
            "const id = await pm.layers.add('solid', { name: 'Blur Plate' }); const fx = await pm.effects.add(id, 'blur', { amount: 12 }); await fx.set({ amount: 24 }); return fx.id;",
        ),
    ));
    tasks.push(from_script(
        28,
        "Read project state via pm.project.state()",
        "baseline_core_editing",
        session.run_script(
            "const st = await pm.project.state(); if (!st.projectId || !st.composition.id) throw new Error('missing project state'); return st;",
        ),
    ));

    // Task 29: Type-check catches invalid effect ID before running.
    let t29_outcome = session.run_script(
        "const id = await pm.layers.add('solid', { name: 'ShouldNotRun' }); await pm.effects.add(id, 'blru');",
    );
    let t29_err = t29_outcome.error.clone().unwrap_or_default();
    let t29_passed = !t29_outcome.ok
        && t29_err.contains("did not type-check")
        && t29_err.contains("EffectId")
        && t29_outcome.body["changed"] == false;
    tasks.push(TaskResult {
        id: 29,
        name: "Type-check catches invalid effect ID before running via run_script".to_owned(),
        category: "baseline_core_editing".to_owned(),
        passed: t29_passed,
        wall_reason: (!t29_passed).then(|| format!("Unexpected outcome: {t29_err}")),
    });

    // Task 30: Atomic rollback on script runtime error.
    let before_count = session
        .run_script("return (await pm.project.state()).layerCount;")
        .body["value"]
        .as_u64()
        .unwrap_or(0);
    let t30_outcome = session.run_script(
        "await pm.layers.add('solid', { name: 'ShouldRollback' }); throw new Error('intentional rollback');",
    );
    let after_count = session
        .run_script("return (await pm.project.state()).layerCount;")
        .body["value"]
        .as_u64()
        .unwrap_or(u64::MAX);
    let t30_passed = !t30_outcome.ok
        && t30_outcome.body["rolledBack"] == true
        && t30_outcome.body["changed"] == false
        && before_count == after_count;
    tasks.push(TaskResult {
        id: 30,
        name: "Atomic rollback on script runtime error".to_owned(),
        category: "baseline_core_editing".to_owned(),
        passed: t30_passed,
        wall_reason: (!t30_passed).then(|| {
            format!(
                "Rollback mismatch: before={before_count}, after={after_count}, body={}",
                t30_outcome.body
            )
        }),
    });

    let total = tasks.len();
    let passed = tasks.iter().filter(|t| t.passed).count();
    let walls_hit = total - passed;
    let pass_rate_pct = if total == 0 {
        0.0
    } else {
        (passed as f64 / total as f64) * 100.0
    };

    CapabilityBatteryReport {
        passed,
        total,
        pass_rate_pct,
        walls_hit,
        tasks,
    }
}
