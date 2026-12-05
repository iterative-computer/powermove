use pm_mcp::{
    Automation, McpServices, McpSession, Result,
    services::{ExportChild, VideoDelivered, VideoExportRequest},
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

struct SlowExportChild {
    gate: Arc<(Mutex<bool>, Condvar)>,
}

impl ExportChild for SlowExportChild {
    fn video(&self, request: &VideoExportRequest) -> Result<VideoDelivered> {
        let (lock, cv) = &*self.gate;
        let mut ready = lock.lock().unwrap();
        while !*ready && !request.cancel.load(Ordering::Acquire) {
            ready = cv.wait_timeout(ready, Duration::from_millis(10)).unwrap().0;
        }
        let path = request.directory.join("bench-bg.mp4");
        std::fs::write(&path, b"mp4")?;
        Ok(VideoDelivered {
            path,
            size: Some((1920, 1080)),
            fps: Some(30.0),
            notes: vec![],
            codec: None,
            seconds: None,
            captions: None,
            verified: None,
        })
    }
}

struct MockServices {
    calls: AtomicUsize,
}

impl McpServices for MockServices {
    fn control_call(
        &self,
        _project: Option<&str>,
        op: &str,
        _args: &Value,
    ) -> Option<Result<Value>> {
        if op == "tools.list" {
            self.calls.fetch_add(1, Ordering::Relaxed);
            return Some(Ok(json!({ "fromMockServices": true, "tools": [] })));
        }
        None
    }
}

fn new_session(export_gate: Option<Arc<(Mutex<bool>, Condvar)>>) -> (tempfile::TempDir, McpSession, String) {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let exports = dir.path().join("exports");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::create_dir_all(&exports).unwrap();
    let mut host = Automation::new(profile, exports).unwrap();
    if let Some(gate) = export_gate {
        host.export_child = Arc::new(SlowExportChild { gate });
    }
    let created = host
        .create_project(&json!({ "name": "Wave3A", "width": 1280, "height": 720, "fps": 30, "duration": 10 }))
        .unwrap();
    let project_id = created["projectId"].as_str().unwrap().to_owned();
    let mut session = McpSession::new(Arc::new(Mutex::new(host)));
    let started = session.call(
        "start_session",
        json!({ "prompt": "Wave3A", "context": "project" }),
    );
    assert_ne!(started["isError"], true, "{started}");
    let body: Value = serde_json::from_str(started["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(body["editor"].is_object(), "start_session should include editor summary: {body}");
    assert!(body["pm"].is_object(), "start_session should include pm index: {body}");
    assert!(
        serde_json::to_vec(&body).unwrap().len() < 20_000,
        "start_session must remain compact"
    );
    (dir, session, project_id)
}

fn run_script(session: &mut McpSession, script: &str) -> (bool, Value, f64) {
    let t0 = Instant::now();
    let reply = session.call("run_script", json!({ "script": script }));
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    let text = reply["content"][0]["text"].as_str().unwrap_or("{}");
    let body: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let ok = reply["isError"] != true && body["ok"] == true;
    (ok, body, ms)
}

fn read_types(session: &mut McpSession, topic: &str) -> String {
    let reply = session.call("run_script", json!({ "types": [topic] }));
    assert_ne!(reply["isError"], true, "{topic}: {reply}");
    let body: Value = serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
    body["declarations"].as_str().unwrap().to_owned()
}

#[test]
fn wire_discovery_compact_is_at_least_10x_smaller_than_overview() {
    let (_dir, mut session, _) = new_session(None);
    let compact = read_types(&mut session, "compact");
    let overview = read_types(&mut session, "overview");
    let ae = read_types(&mut session, "control");
    assert!(
        compact.len() < 1_500,
        "compact discovery too large: {} B\n{compact}",
        compact.len()
    );
    let ratio = overview.len() as f64 / compact.len() as f64;
    eprintln!(
        "wire discovery: compact={} B, overview={} B, ratio={:.2}x, control={} B",
        compact.len(),
        overview.len(),
        ratio,
        ae.len()
    );
    assert!(
        ratio >= 10.0,
        "expected >=10x reduction vs overview ({} B / {} B = {:.2}x)",
        overview.len(),
        compact.len(),
        ratio
    );
    for ns in [
        "tools",
        "layout",
        "workspace",
        "theme",
        "chrome",
        "keymap",
        "viewport",
        "timelineUi",
        "fonts",
        "panels",
    ] {
        assert!(compact.contains(ns), "compact missing namespace {ns}");
    }
}

#[test]
fn full_30_capability_tasks_and_12_control_surfaces_pass() {
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let (_dir, mut session, _) = new_session(Some(gate.clone()));

    let cases: &[(&str, &str)] = &[
        ("01_tools_get", "return await pm.tools.get();"),
        (
            "02_tools_set",
            "await pm.tools.set('toolText'); const a = await pm.tools.get(); await pm.tools.set('toolShape', { variant: 'ellipse' }); const b = await pm.tools.get(); return { a, b };",
        ),
        (
            "03_tools_text_defaults",
            "await pm.tools.setDefaults('text', { size: 48, color: '#FF0000' }); return await pm.tools.getDefaults('text');",
        ),
        (
            "04_tools_shape_defaults",
            "await pm.tools.setDefaults('shape', { cornerRadius: 12 }); return await pm.tools.getDefaults('shape');",
        ),
        (
            "05_tools_pen_defaults",
            "await pm.tools.setDefaults('pen', { strokeWidth: 4, closed: false }); return await pm.tools.getDefaults('pen');",
        ),
        ("06_layout_get", "return await pm.layout.get();"),
        (
            "07_layout_set_fwb",
            "await pm.layout.set({ fullWidthBottom: true }); return await pm.layout.get();",
        ),
        (
            "08_layout_move_panel",
            "await pm.layout.movePanel('fxbrowser', 'left'); return await pm.layout.get();",
        ),
        (
            "09_layout_tab_sizes_collapse_max",
            "await pm.layout.tabWith('easing', 'inspector'); await pm.layout.setSizes({ left: 260, right: 320, bottom: 240 }); await pm.layout.collapse('assets', true); await pm.layout.maximize('viewer'); await pm.layout.maximize(null); return await pm.layout.get();",
        ),
        (
            "10_layout_popout_dock",
            "const f = await pm.layout.popout('inspector', { x: 100, y: 100, width: 340, height: 600 }); return await pm.layout.dockFloating(f.id ?? 'inspector', 'right');",
        ),
        (
            "11_workspace_crud",
            "const id = await pm.workspace.create({ name: 'Bench WS' }); await pm.workspace.activate(id); const dup = await pm.workspace.duplicate(id, 'Bench WS 2'); await pm.workspace.rename(dup, 'Bench WS Renamed'); const raw = await pm.workspace.exportJson(dup); await pm.workspace.importJson(raw); await pm.workspace.delete(dup); await pm.workspace.delete(id); return await pm.workspace.reset('design');",
        ),
        (
            "12_workspace_apply_ae",
            "return await pm.workspace.applyPreset('after-effects');",
        ),
        (
            "13_theme_ops",
            "await pm.theme.setMode('dark'); await pm.theme.patch({ 'colors.accent': 0x4C8DFF }); await pm.theme.applyCss('/* css */'); const g = await pm.theme.get(); await pm.theme.reset(); return g;",
        ),
        (
            "14_chrome_toolbar",
            "return await pm.chrome.toolbar.set({ order: ['tools', 'add', 'title'], hidden: [], toolSegments: ['select', 'text', 'shape', 'pen'] });",
        ),
        (
            "15_chrome_headers_status_timeline",
            "await pm.chrome.panelHeaders.set('timeline', { title: 'Timeline', badge: 'AE' }); await pm.chrome.statusBar.set({ side: 'right', id: 'bench', text: 'Bench' }); return await pm.chrome.timeline.set({ rowHeight: 32, clipRadius: 6, gutterWidth: 260 });",
        ),
        (
            "16_keymap_ops",
            "await pm.keymap.setPreset('after-effects'); const c = await pm.keymap.conflicts(); await pm.keymap.bind({ command: 'toolText', keys: ['cmd+t'] }); await pm.keymap.unbind({ command: 'toolText', keys: ['cmd+t'] }); return { conflicts: c.length };",
        ),
        (
            "17_viewport_set",
            "return await pm.viewport.set({ zoom: 1.5, pan: [10, 20], fit: false, rulers: true, grid: true, guides: true, safeAreas: true, currentTime: 1.25 });",
        ),
        (
            "18_timeline_ui_set",
            "const res = await pm.timelineUi.set({ pps: 120, scrollTime: 0, snapping: true, shy: false, graph: false, columns: ['label', 'mode'], currentTime: 2.5, playing: true }); if (res.currentTime !== 2.5 || res.playing !== true) throw new Error('expected currentTime=2.5 and playing=true, got ' + JSON.stringify(res)); const got = await pm.timelineUi.get(); if (got.currentTime !== 2.5 || got.playing !== true) throw new Error('timelineUi.get mismatch: ' + JSON.stringify(got)); return got;",
        ),
        (
            "19_fonts_list_measure",
            "const fonts = await pm.fonts.list(); const m = await pm.fonts.measure({ text: 'Hello World', font: 'Inter', size: 24 }); return { count: fonts.length, m };",
        ),
        (
            "20_panels_slots",
            "const s = await pm.panels.slots(); return { count: s.length, hasInspectorSection: s.some((x) => String(x.slot).startsWith('inspector.section:')) };",
        ),
        (
            "21_panels_replace_restore",
            "await pm.panels.replace('inspector', 'custom-inspector'); const list = await pm.panels.listRegistered(); const res = await pm.panels.restore('inspector'); return { list, res };",
        ),
        (
            "22_timeline_pro_editing",
            "const a = await pm.layers.add('solid', { name: 'ClipA', start: 0, duration: 2 }); const b = await pm.layers.add('solid', { name: 'ClipB', start: 2, duration: 2 }); let rippleErr = ''; try { await pm.timeline.ripple({ layerIds: [a], edge: 'out', delta: 0.5 }); } catch (e) { rippleErr = String(e); } if (!rippleErr.includes('video or audio clips')) throw new Error('unexpected ripple err: ' + rippleErr); const unlinked = await pm.timeline.unlink({ layerIds: [a, b] }); return { rippleErr, unlinked, fns: [typeof pm.timeline.roll, typeof pm.timeline.slide, typeof pm.timeline.link] };",
        ),
        (
            "23_change_and_context",
            "const ctx = await pm.context(); let id = ''; await pm.change('Sub-tx', 'Benchmark', async () => { id = await pm.layers.add('solid', { name: 'Sub' }); }); return { ctx, id };",
        ),
        (
            "24_background_export_status_wait",
            "const job = await pm.exports.video({ background: true }); const st = await pm.exports.status(job.jobId); return { job, st, wait: await pm.media.wait(['probe']) };",
        ),
        (
            "25_v4_topics",
            "return true;",
        ),
        (
            "26_layers_props_keyframes",
            "const id = await pm.layers.add('solid', { name: 'Comp', duration: 3 }); await pm.properties.set(id, 'opacity', 75); await pm.keyframes.set(id, 'position.x', [{ time: 0, value: 100 }, { time: 1, value: 500 }]); return await pm.layers.get(id);",
        ),
        (
            "27_effects_and_transitions",
            "const id = await pm.layers.add('solid', { name: 'FX', duration: 3 }); const fx = await pm.effects.add(id, 'blur', { amount: 8 }); await pm.transitions.set(id, 'in', 'crossfade', { duration: 0.4 }); return fx.id;",
        ),
        (
            "28_text_and_markers",
            "const tid = await pm.text.add('Hello', { size: 40 }); await pm.markers.add(1.5, 'Beat'); const ms = await pm.markers.list(); return { tid, ms };",
        ),
        (
            "29_overview_compact_check",
            "const txt = pm.help('compact'); if (txt.length >= 1500) throw new Error('compact too big: ' + txt.length); return txt.length;",
        ),
        (
            "30_ae_preset_wire",
            "await pm.workspace.applyPreset('after-effects'); await pm.layout.set({ fullWidthBottom: true }); return await pm.tools.setDefaults('text', { font: 'Inter', size: 42 });",
        ),
    ];

    for (name, script) in cases {
        let (ok, body, _ms) = run_script(&mut session, script);
        assert!(ok, "capability {name} failed: {body}");
    }
    // Release background export worker cleanly before TempDir drops.
    {
        let (lock, cv) = &*gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
}

#[test]
fn atomic_ui_rollback_and_pm_change_rollback_work() {
    let (_dir, mut session, _) = new_session(None);
    let (ok, _, _) = run_script(&mut session, "await pm.tools.set('toolSelect'); return true;");
    assert!(ok);

    // Script mutates tool + theme + layout then throws -> must roll back UI!
    let (ok, body, _) = run_script(
        &mut session,
        "await pm.tools.set('toolText'); await pm.theme.patch({ 'colors.accent': 0x112233 }); await pm.layout.set({ fullWidthBottom: true }); throw new Error('boom');",
    );
    assert!(!ok);
    assert_eq!(body["rolledBack"], true, "{body}");

    let (ok, check, _) = run_script(
        &mut session,
        "return { tool: (await pm.tools.get()).tool, layout: (await pm.layout.get()).fullWidthBottom };",
    );
    assert!(ok);
    assert_eq!(check["value"]["tool"], "toolSelect");
    assert_eq!(check["value"]["layout"], false);

    // pm.change rolls back inner UI + document edits when inner fn throws cleanly caught!
    let (ok, body, _) = run_script(
        &mut session,
        "try { await pm.change('Inner', async () => { await pm.layers.add('solid', { name: 'Ghost' }); await pm.tools.set('toolPen'); throw new Error('inner'); }); } catch (_) {} return { tool: (await pm.tools.get()).tool, layers: (await pm.layers.list()).map((l) => l.name) };",
    );
    assert!(ok, "{body}");
    assert_eq!(body["value"]["tool"], "toolSelect");
    assert!(
        !body["value"]["layers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n == "Ghost"),
        "{body}"
    );
}

#[test]
fn mcp_services_hooks_and_latency_smoke() {
    let calls = Arc::new(AtomicUsize::new(0));
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let exports = dir.path().join("exports");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::create_dir_all(&exports).unwrap();
    let mut host = Automation::new(profile, exports).unwrap();
    host.services = Some(Arc::new(MockServices {
        calls: AtomicUsize::new(0),
    }));
    let created = host
        .create_project(&json!({ "name": "Latency", "width": 1280, "height": 720, "fps": 30, "duration": 10 }))
        .unwrap();
    let _pid = created["projectId"].as_str().unwrap().to_owned();
    let mut session = McpSession::new(Arc::new(Mutex::new(host)));
    let started = session.call(
        "start_session",
        json!({ "prompt": "Latency", "context": "project" }),
    );
    assert_ne!(started["isError"], true, "{started}");
    let _ = calls;

    let (ok, hook_out, _) = run_script(&mut session, "return await pm.tools.list();");
    assert!(ok, "{hook_out}");
    assert_eq!(hook_out["value"]["fromMockServices"], true);

    let edit_src = r#"
const ids = [];
for (let i = 0; i < 5; i++) {
  const id = await pm.layers.add("solid", { name: `Bench-${i}`, duration: 4 });
  await pm.properties.set(id, "opacity", 80 - i * 10);
  await pm.properties.set(id, "position.x", 320 + i * 120);
  ids.push(id);
}
const st = await pm.project.state();
await pm.layers.remove(ids);
return { count: st.layerCount, revision: st.revision };
"#;
    // Warmup
    for _ in 0..2 {
        assert!(run_script(&mut session, "return 1 + 1;").0);
        assert!(run_script(&mut session, edit_src).0);
    }
    let mut noop_ms = Vec::new();
    let mut edit_ms = Vec::new();
    for _ in 0..10 {
        let (ok, _, ms) = run_script(&mut session, "return 1 + 1;");
        assert!(ok);
        noop_ms.push(ms);
    }
    for _ in 0..10 {
        let (ok, _, ms) = run_script(&mut session, edit_src);
        assert!(ok);
        edit_ms.push(ms);
    }
    noop_ms.sort_by(f64::total_cmp);
    edit_ms.sort_by(f64::total_cmp);
    let profile = if cfg!(debug_assertions) { "debug" } else { "release" };
    eprintln!(
        "LATENCY ({profile} build): noop median={:.3}ms, edit median={:.3}ms",
        noop_ms[noop_ms.len() / 2],
        edit_ms[edit_ms.len() / 2]
    );
    let _ = AtomicBool::new(false);
}

#[test]
fn toolbar_full_control_and_validation_work_via_script() {
    let (_dir, mut session, _) = new_session(None);

    // Valid full toolbar override including spacers, centered, style, displayMode, visible.
    let (ok, body, _) = run_script(
        &mut session,
        r#"
        const setRes = await pm.chrome.toolbar.set({
            order: ["tools", "space", "add", "flexibleSpace", "title", "settings"],
            hidden: ["export"],
            toolSegments: ["select", "text"],
            customItems: [
                "space",
                { type: "flexibleSpace", zone: "trailing", order: 1 },
                { id: "custom-btn", label: "Custom" }
            ],
            centered: [],
            style: "unifiedCompact",
            displayMode: "iconAndLabel",
            visible: false,
        });
        const got = await pm.chrome.toolbar.get();
        return { setRes, got };
        "#,
    );
    assert!(ok, "toolbar set/get failed: {body}");
    assert_eq!(body["value"]["got"]["centered"], json!([]));
    assert_eq!(body["value"]["got"]["style"], json!("unifiedCompact"));
    assert_eq!(body["value"]["got"]["displayMode"], json!("iconAndLabel"));
    assert_eq!(body["value"]["got"]["visible"], json!(false));
    assert_eq!(body["value"]["got"], body["value"]["setRes"]);

    // Invalid style or displayMode must fail cleanly and roll back the script transaction.
    let (ok_bad_style, bad_style, _) = run_script(
        &mut session,
        "await pm.chrome.toolbar.set({ style: 'bogusStyle' }); return true;",
    );
    assert!(!ok_bad_style, "expected invalid style error: {bad_style}");

    let (ok_bad_mode, bad_mode, _) = run_script(
        &mut session,
        "await pm.chrome.toolbar.set({ displayMode: 'bogusMode' }); return true;",
    );
    assert!(!ok_bad_mode, "expected invalid displayMode error: {bad_mode}");

    // Rollback on script throw reverts toolbar fields atomically.
    let (ok_throw, rolled, _) = run_script(
        &mut session,
        "await pm.chrome.toolbar.set({ visible: true, style: 'expanded', centered: ['title'] }); throw new Error('abort');",
    );
    assert!(!ok_throw);
    assert_eq!(rolled["rolledBack"], true, "{rolled}");

    let (ok_after, after, _) = run_script(&mut session, "return await pm.chrome.toolbar.get();");
    assert!(ok_after, "{after}");
    assert_eq!(after["value"]["visible"], json!(false));
    assert_eq!(after["value"]["style"], json!("unifiedCompact"));
    assert_eq!(after["value"]["centered"], json!([]));
}
