//! Suite 6: 14-scenario Editor Malleability Benchmark (`M01`–`M14`).
use crate::harness::{BenchSession, repo_root};
use pm_design::{
    ResolvedControlStyle, UiComponentKind, UiComponentSpec,
};
use pm_mcp::{
    Automation, McpSession, SurfaceHook,
    script::{declarations, registry},
    session::aero_tools::Tools,
};
use pm_shell::{PersistedInterfaceMod, layout::Layout};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    sync::{Arc, Mutex},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MalleabilityScenario {
    pub id: String,
    pub name: String,
    pub category: String,
    pub passed: bool,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MalleabilityReport {
    pub passed: usize,
    pub total: usize,
    pub pass_rate_pct: f64,
    pub scenarios: Vec<MalleabilityScenario>,
}

fn scenario(
    id: &str,
    name: &str,
    category: &str,
    result: Result<(), String>,
) -> MalleabilityScenario {
    match result {
        Ok(()) => MalleabilityScenario {
            id: id.to_owned(),
            name: name.to_owned(),
            category: category.to_owned(),
            passed: true,
            detail: None,
        },
        Err(err) => MalleabilityScenario {
            id: id.to_owned(),
            name: name.to_owned(),
            category: category.to_owned(),
            passed: false,
            detail: Some(err),
        },
    }
}

fn run_ok(session: &mut BenchSession, script: &str) -> Result<Value, String> {
    let out = session.run_script(script);
    if !out.ok {
        return Err(out.error.unwrap_or_else(|| format!("script failed: {}", out.body)));
    }
    Ok(out.body["value"].clone())
}

fn check_ts(decls: &str, body: &str) -> Result<(), String> {
    let wrapped = format!("async function __main() {{\n{body}\n}}");
    let diags = pm_runtime_v8::type_check(decls, &wrapped)?;
    if !diags.is_empty() {
        let msgs: Vec<String> = diags.iter().map(|d| d.message.clone()).collect();
        return Err(format!("TS diagnostics ({}): {}", diags.len(), msgs.join("; ")));
    }
    Ok(())
}

fn m01_resolve_to_ae_preset_switch() -> Result<(), String> {
    let mut s = BenchSession::new("bench-m01")?;
    let val = run_ok(
        &mut s,
        r##"
        await pm.workspace.applyPreset("davinci-resolve");
        await pm.controls.mount("chrome.bottomBar", { id: "resolve.pages", kind: "badge", label: "Pages" }, "replace");
        await pm.controls.mount("toolbar.ext", { id: "resolve.ext", kind: "button", label: "Cut", accessibilityLabel: "Cut" }, "replace");
        await pm.controls.set("toolbar.tools", { material: "flat", fill: "#1F1F23" });
        await pm.chrome.statusBar.set({ visible: false, hideDefaults: true, items: [{ id: "dr", text: "Resolve" }] });
        await pm.chrome.timeline.set({ columns: ["visibility", "label"], showColumnHeaders: true });

        // Switch directly to AE WITHOUT manual pm.controls.reset().
        const applied = await pm.workspace.applyPreset("after-effects");
        const controls = await pm.controls.get();
        const statusBar = await pm.chrome.statusBar.get();
        const timeline = await pm.chrome.timeline.get();
        const toolbar = await pm.chrome.toolbar.get();
        const keymap = await pm.keymap.get();
        const layout = await pm.layout.get();
        return { applied, controls, statusBar, timeline, toolbar, keymap, layout };
        "##,
    )?;

    let mut errs = Vec::new();
    let comps = val["controls"]["components"].as_object();
    if comps.is_some_and(|c| c.contains_key("chrome.bottomBar")) {
        errs.push("stale chrome.bottomBar component remained after preset switch".to_owned());
    }
    if comps.is_some_and(|c| c.keys().any(|k| k.starts_with("toolbar."))) {
        errs.push("stale toolbar.* component remained after preset switch".to_owned());
    }
    if !val["statusBar"]["visible"].is_null()
        || val["statusBar"]["hideDefaults"] != json!(false)
        || val["statusBar"]["items"].as_array().is_some_and(|a| !a.is_empty())
    {
        errs.push(format!("status_bar was not reset: {}", val["statusBar"]));
    }
    if !val["timeline"]["columns"].is_null()
        || val["timeline"]["showColumnHeaders"] != json!(false)
    {
        errs.push(format!("timeline chrome was not reset: {}", val["timeline"]));
    }
    if val["toolbar"]["hideExtensionItems"] != json!(true) {
        errs.push(format!(
            "toolbar.hide_extension_items != Some(true) (hideExtensionItems={})",
            val["toolbar"]["hideExtensionItems"]
        ));
    }
    if val["applied"]["activeWorkspaceId"] != json!("after-effects") {
        errs.push(format!(
            "active_workspace_id != after-effects ({})",
            val["applied"]["activeWorkspaceId"]
        ));
    }
    if val["keymap"]["preset"] != json!("after-effects") {
        errs.push(format!("keymap != after-effects ({})", val["keymap"]["preset"]));
    }
    if val["layout"]["fullWidthBottom"] != json!(true) {
        errs.push(format!("fullWidthBottom != true ({})", val["layout"]["fullWidthBottom"]));
    }

    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

fn m02_tool_segments_reorder_subset_and_reject() -> Result<(), String> {
    let mut s = BenchSession::new("bench-m02")?;
    let all_eight = [
        "toolSelect",
        "toolHand",
        "toolZoom",
        "toolRotate",
        "toolAnchor",
        "toolShape",
        "toolPen",
        "toolText",
    ];
    let v = run_ok(
        &mut s,
        r#"
        const full = await pm.chrome.toolbar.set({
            toolSegments: ["toolSelect", "toolHand", "toolZoom", "toolRotate", "toolAnchor", "toolShape", "toolPen", "toolText"]
        });
        const subset = await pm.chrome.toolbar.set({
            toolSegments: ["toolSelect", "toolText", "toolPen"]
        });
        return { full: full.toolSegments, subset: subset.toolSegments };
        "#,
    )?;
    let expected_eight: Vec<Value> = all_eight.iter().map(|s| json!(s)).collect();
    if v["full"].as_array() != Some(&expected_eight) {
        return Err(format!("8-tool reorder mismatch: {}", v["full"]));
    }
    if v["subset"] != json!(["toolSelect", "toolText", "toolPen"]) {
        return Err(format!("subset mismatch: {}", v["subset"]));
    }

    let bad = s.run_script(
        r#"return await pm.chrome.toolbar.set({ toolSegments: ["toolSelect", "nonExistentTool"] });"#,
    );
    if bad.ok {
        return Err("unknown tool name in toolSegments was accepted instead of rejected".to_owned());
    }

    let after = run_ok(&mut s, "return (await pm.chrome.toolbar.get()).toolSegments;")?;
    if after != json!(["toolSelect", "toolText", "toolPen"]) {
        return Err(format!("failed toolSegments call mutated state: {after}"));
    }
    Ok(())
}

fn m03_liquid_glass_hiding_and_glob_reset() -> Result<(), String> {
    let mut s = BenchSession::new("bench-m03")?;
    let glass_targets = [
        "glass.backdrop",
        "glass.sidebar",
        "glass.popover",
        "glass.palette",
        "glass.menu",
        "glass.floating",
        "glass.toolbar",
        "glass.timelineStrip",
    ];

    let v = run_ok(
        &mut s,
        r##"
        const flatPatch = {
            material: "flat",
            shape: "square",
            radius: 2,
            fill: "#232323",
            borderColor: "#383838",
            borderWidth: 1,
            shadow: false,
        };
        await pm.controls.setMany({
            "toolbar.*": flatPatch,
            "glass.*": flatPatch,
        });
        const targets = [
            "toolbar.tools",
            "glass.backdrop",
            "glass.sidebar",
            "glass.popover",
            "glass.palette",
            "glass.menu",
            "glass.floating",
            "glass.toolbar",
            "glass.timelineStrip",
        ];
        const resolved: Record<string, unknown> = {};
        for (const t of targets) {
            resolved[t] = (await pm.controls.get(t)).resolved;
        }
        await pm.controls.reset("glass.*");
        const afterReset: Record<string, unknown> = {};
        for (const t of targets) {
            afterReset[t] = (await pm.controls.get(t)).resolved;
        }
        return { resolved, afterReset };
        "##,
    )?;

    for target in std::iter::once("toolbar.tools").chain(glass_targets.iter().copied()) {
        let r: ResolvedControlStyle = serde_json::from_value(v["resolved"][target].clone())
            .map_err(|e| format!("deserialize {target}: {e}"))?;
        if !r.wants_flat_native_replacement() {
            return Err(format!("{target} wants_flat_native_replacement() == false"));
        }
        if r.shadow != Some(false) {
            return Err(format!("{target} shadow != Some(false): {:?}", r.shadow));
        }
    }

    for target in glass_targets {
        if v["afterReset"][target]["hasOverride"] != json!(false) {
            return Err(format!(
                "controls.reset('glass.*') left {target} overridden: {}",
                v["afterReset"][target]
            ));
        }
    }
    if v["afterReset"]["toolbar.tools"]["hasOverride"] != json!(true) {
        return Err("controls.reset('glass.*') unexpectedly cleared toolbar.tools".to_owned());
    }
    Ok(())
}

fn m04_nested_dock_splits_and_floating_roundtrip() -> Result<(), String> {
    let mut s = BenchSession::new("bench-m04")?;
    let val = run_ok(
        &mut s,
        r#"
        const setRes = await pm.layout.set({
            fullWidthBottom: true,
            horizontalDocks: ["left"],
            docks: [
                {
                    id: "left",
                    direction: "horizontal",
                    size: 320,
                    groups: [
                        { tabs: ["assets"], active: 0, rowGroup: "topRow" },
                        { tabs: ["fxbrowser"], active: 0, rowGroup: "topRow" }
                    ]
                },
                { id: "center", groups: [{ tabs: ["viewer"], active: 0 }] },
                { id: "right", size: 320, groups: [{ tabs: ["inspector", "easing"], active: 0 }] },
                { id: "bottom", size: 220, groups: [{ tabs: ["timeline"], active: 0 }] }
            ]
        });
        const popped = await pm.layout.popout("inspector", { x: 120, y: 90, width: 340, height: 520 });
        const afterPop = await pm.layout.get();
        const docked = await pm.layout.dockFloating(popped.id ?? "inspector", "right");
        return { setRes, popped, afterPop, docked };
        "#,
    )?;

    if !val["afterPop"]["floatingPanels"]["inspector"].is_object() {
        return Err(format!("popout did not record inspector in floatingPanels: {}", val["afterPop"]));
    }
    if val["docked"]["floatingPanels"]["inspector"].is_object() {
        return Err(format!("dockFloating did not clear floating inspector: {}", val["docked"]));
    }
    let hd = val["setRes"]["horizontalDocks"].as_array().cloned().unwrap_or_default();
    if !hd.iter().any(|x| x == "left") {
        return Err(format!("horizontalDocks missing left: {}", val["setRes"]));
    }
    if !val["setRes"]["rowGroups"].is_object() {
        return Err(format!("rowGroups missing: {}", val["setRes"]));
    }

    let mut layout = Layout::preset("default");
    layout.apply_full_spec(&val["docked"])?;
    layout.validate().map_err(|e| format!("Layout::validate failed: {e}"))?;
    if !layout.horizontal_docks.iter().any(|d| d == "left") || layout.row_groups.is_empty() {
        return Err("Layout did not preserve horizontal_docks/row_groups".to_owned());
    }
    Ok(())
}

fn m05_inline_timeline_columns_ts_and_roundtrip(decls: &str) -> Result<(), String> {
    let script = r#"
const cols = [
    "visibility",
    "audio",
    "solo",
    "lock",
    "shy",
    "threeD",
    "blendMode",
    "parent",
    "inOut",
    "duration",
    "label",
];
const setRes = await pm.chrome.timeline.set({ columns: cols, showColumnHeaders: true });
const got = await pm.chrome.timeline.get();
return { setRes, got };
"#;
    check_ts(decls, script)?;

    let mut s = BenchSession::new("bench-m05")?;
    let val = run_ok(&mut s, script)?;
    let expected = json!([
        "visibility",
        "audio",
        "solo",
        "lock",
        "shy",
        "threeD",
        "blendMode",
        "parent",
        "inOut",
        "duration",
        "label"
    ]);
    if val["setRes"]["columns"] != expected || val["got"]["columns"] != expected {
        return Err(format!("timeline columns mismatch: {val}"));
    }
    if val["setRes"]["showColumnHeaders"] != json!(true)
        || val["got"]["showColumnHeaders"] != json!(true)
    {
        return Err(format!("showColumnHeaders != true: {val}"));
    }
    Ok(())
}

fn m06_workspace_persistence_and_preset_lookup() -> Result<(), String> {
    let mut s = BenchSession::new("bench-m06")?;
    let val = run_ok(
        &mut s,
        r#"
        const applied = await pm.workspace.applyPreset("davinci-resolve");
        const got = await pm.workspace.get();
        const exported = await pm.workspace.exportJson();
        const created = await pm.workspace.create({ name: "M06 Custom" });
        const list1 = await pm.workspace.list();
        await pm.workspace.activate(created);
        const dup = await pm.workspace.duplicate(created, "M06 Custom Copy");
        const list2 = await pm.workspace.list();
        await pm.workspace.delete(dup);
        await pm.workspace.delete(created);
        const list3 = await pm.workspace.list();
        return {
            appliedId: applied.activeWorkspaceId,
            gotId: got.id,
            exportedLen: exported.length,
            created,
            dup,
            hasCreated: list1.some((w) => w.id === created),
            hasDup: list2.some((w) => w.id === dup),
            deletedBoth: !list3.some((w) => w.id === created || w.id === dup),
        };
        "#,
    )?;
    if val["appliedId"] != json!("davinci-resolve")
        || val["gotId"] != json!("davinci-resolve")
        || val["exportedLen"].as_u64().unwrap_or(0) == 0
        || val["hasCreated"] != json!(true)
        || val["hasDup"] != json!(true)
        || val["deletedBoth"] != json!(true)
    {
        return Err(format!("workspace CRUD/preset check failed: {val}"));
    }
    Ok(())
}

fn m07_ts_and_ui_component_validation(decls: &str) -> Result<(), String> {
    let valid_scripts = [
        // Top-level UiComponentSpec + docks union literals with optional size
        r##"
        const tree: UiComponentSpec = {
            id: "mod.root",
            kind: "row",
            children: [
                {
                    id: "mod.tabs",
                    kind: "tabBar",
                    options: [
                        { id: "edit", label: "Edit", active: true },
                        { id: "color", label: "Color" },
                    ],
                },
                {
                    id: "mod.btn",
                    kind: "button",
                    label: "Apply",
                    accessibilityLabel: "Apply",
                    command: "tool.select",
                },
            ],
        };
        await pm.controls.mount("chrome.topBar", tree, "replace");
        await pm.layout.set({
            fullWidthBottom: true,
            docks: [
                { id: "left", size: 240, panels: [{ id: "assets", flex: true }] },
                { id: "center", panels: [{ id: "viewer", flex: true }] },
                { id: "bottom", size: 220, panels: [{ id: "timeline", flex: true }] },
            ],
        });
        "##,
        // After Effects 1-shot
        r##"
        await pm.workspace.applyPreset("after-effects");
        await pm.controls.preset("after-effects");
        await pm.theme.setMode("dark");
        await pm.theme.patch({ "colors.accent": "#2D8CEB", "colors.window": "#161616" }, { scheme: "dark" });
        await pm.keymap.setPreset("after-effects");
        await pm.chrome.toolbar.set({ order: ["tools", "add", "title"], toolSegments: ["toolSelect", "toolHand", "toolZoom", "toolRotate", "toolAnchor", "toolShape", "toolPen", "toolText"] });
        await pm.chrome.timeline.set({ columns: ["visibility", "audio", "solo", "lock", "label"], showColumnHeaders: true });
        "##,
        // DaVinci Resolve 1-shot
        r##"
        await pm.workspace.applyPreset("davinci-resolve");
        await pm.controls.preset("davinci-resolve");
        await pm.theme.patch({ "colors.accent": "#E64B3D" }, { scheme: "dark" });
        await pm.controls.mount("chrome.bottomBar", { id: "dr.pages", kind: "tabBar", options: [{ id: "cut", label: "Cut" }, { id: "edit", label: "Edit", active: true }] }, "replace");
        "##,
        // Blender 1-shot
        r##"
        await pm.controls.preset("blender");
        await pm.theme.patch({ "colors.accent": "#4772B3" }, { scheme: "dark" });
        await pm.controls.mount("chrome.leftRail", { id: "bl.tools", kind: "column", children: [{ id: "bl.sel", kind: "iconButton", icon: "cursorarrow", accessibilityLabel: "Select" }] }, "replace");
        "##,
        // CapCut 1-shot
        r##"
        await pm.controls.preset("capcut");
        await pm.theme.patch({ "colors.accent": "#00D4C8" }, { scheme: "dark" });
        await pm.chrome.timeline.set({ rowHeight: 36, clipRadius: 8 });
        "##,
    ];
    for (idx, script) in valid_scripts.iter().enumerate() {
        check_ts(decls, script).map_err(|e| format!("valid script #{idx}: {e}"))?;
    }

    // Reject "tabs" (must be "tabBar") in TS type-check
    let bad_tabs = r#"const bad: UiComponentSpec = { id: "t", kind: "tabs" }; return bad;"#;
    let wrapped_tabs = format!("async function __main() {{\n{bad_tabs}\n}}");
    let tabs_diags = pm_runtime_v8::type_check(decls, &wrapped_tabs)?;
    if tabs_diags.is_empty() {
        return Err("TS failed to reject invalid UiComponentKind \"tabs\"".to_owned());
    }

    // Reject depth > 8
    let mut deep = UiComponentSpec {
        id: "leaf".into(),
        kind: UiComponentKind::Label,
        label: Some("Leaf".into()),
        icon: None,
        tooltip: None,
        accessibility_label: None,
        command: None,
        command_args: None,
        state_key: None,
        value: None,
        options: vec![],
        variant: None,
        style: None,
        children: vec![],
    };
    for i in 0..8 {
        deep = UiComponentSpec {
            id: format!("d.{i}"),
            kind: UiComponentKind::Column,
            label: None,
            icon: None,
            tooltip: None,
            accessibility_label: None,
            command: None,
            command_args: None,
            state_key: None,
            value: None,
            options: vec![],
            variant: None,
            style: None,
            children: vec![deep],
        };
    }
    if deep.validate().is_ok() {
        return Err("UiComponentSpec::validate accepted depth > 8".to_owned());
    }

    // Reject nodes > 128
    let wide = UiComponentSpec {
        id: "wide.root".into(),
        kind: UiComponentKind::Column,
        label: None,
        icon: None,
        tooltip: None,
        accessibility_label: None,
        command: None,
        command_args: None,
        state_key: None,
        value: None,
        options: vec![],
        variant: None,
        style: None,
        children: (0..128)
            .map(|i| UiComponentSpec {
                id: format!("n.{i}"),
                kind: UiComponentKind::Label,
                label: Some("x".into()),
                icon: None,
                tooltip: None,
                accessibility_label: None,
                command: None,
                command_args: None,
                state_key: None,
                value: None,
                options: vec![],
                variant: None,
                style: None,
                children: vec![],
            })
            .collect(),
    };
    if wide.validate().is_ok() {
        return Err("UiComponentSpec::validate accepted > 128 nodes".to_owned());
    }

    // Reject empty/missing accessibilityLabel on interactive node
    let mut s = BenchSession::new("bench-m07")?;
    let empty_a11y = s.run_script(
        r#"return await pm.controls.mount("chrome.topBar", { id: "bad.btn", kind: "button", accessibilityLabel: "" }, "replace");"#,
    );
    if empty_a11y.ok {
        return Err("controls.mount accepted interactive button with empty accessibilityLabel".to_owned());
    }
    Ok(())
}

struct MockVisionHook {
    seen: Mutex<Vec<String>>,
}

impl SurfaceHook for MockVisionHook {
    fn call(&self, tool: &str, _project: Option<&str>, args: &Value) -> pm_mcp::Result<Value> {
        if tool == "capture_panel"
            && let Some(id) = args.get("panelId").and_then(Value::as_str)
        {
            self.seen.lock().unwrap().push(id.to_owned());
        }
        Ok(json!({ "ok": true, "panelId": args["panelId"], "width": 1280, "height": 720 }))
    }
}

fn m08_surface_vision_targets() -> Result<(), String> {
    let surfaces = ["window", "toolbar", "home", "recents", "trash", "store", "editor"];
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let root = temp.path().canonicalize().map_err(|e| e.to_string())?;
    let profile = root.join("profile");
    let exports = root.join("exports");
    let scope = root.join("aero");
    fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
    fs::create_dir_all(&exports).map_err(|e| e.to_string())?;
    fs::create_dir_all(&scope).map_err(|e| e.to_string())?;

    let hook = Arc::new(MockVisionHook {
        seen: Mutex::new(Vec::new()),
    });
    let mut host = Automation::new(profile, exports).map_err(|e| e.to_string())?;
    host.surfaces = Some(hook.clone());
    let created = host
        .create_project(&json!({ "name": "Vision", "width": 1280, "height": 720, "fps": 30, "duration": 5 }))
        .map_err(|e| e.to_string())?;
    let pid = created["projectId"].as_str().unwrap_or_default().to_owned();
    let host = Arc::new(Mutex::new(host));

    // Verify MCP capture_panel for all 7 targets.
    let mut session = McpSession::new(host.clone());
    let started = session.call(
        "start_session",
        json!({ "prompt": "Vision check", "access": "project", "context": "project" }),
    );
    if started["isError"] == true {
        return Err(format!("start_session failed: {started}"));
    }
    for surf in surfaces {
        let resp = session.call("capture_panel", json!({ "panelId": surf }));
        if resp["isError"] == true {
            return Err(format!("capture_panel({surf}) failed: {resp}"));
        }
    }

    // Verify Aero look tool for all 7 targets.
    let mut aero = Tools::open(
        host,
        &pid,
        None,
        &scope,
        pm_agents::Access::Project,
        None,
    )
    .map_err(|e| e.to_string())?;
    for surf in surfaces {
        aero.call("look", &json!({ "op": surf }).to_string(), &mut |_| true)
            .map_err(|e| format!("Aero look.{surf} failed: {e}"))?;
    }

    let seen = hook.seen.lock().unwrap();
    if seen.len() != surfaces.len() * 2 {
        return Err(format!("expected {} surface captures, got {}", surfaces.len() * 2, seen.len()));
    }
    Ok(())
}

fn m09_settings_and_system_protection() -> Result<(), String> {
    let mut s = BenchSession::new("bench-m09")?;
    let baseline = run_ok(
        &mut s,
        r##"
        await pm.controls.set("toolbar.tools", { material: "flat", shape: "square", radius: 2, fill: "#232323" });
        return await pm.controls.get();
        "##,
    )?;

    let protected_targets = [
        "toolbar.settings",
        "settings.*",
        "system.menuBar",
        "system.trafficLights",
        "auth.signIn",
        "security.consent",
    ];
    for target in protected_targets {
        for script in [
            format!(r##"return await pm.controls.set({target:?}, {{ hidden: true }});"##),
            format!(r##"return await pm.controls.mount({target:?}, {{ id: "hijack", kind: "button", label: "X", accessibilityLabel: "X" }});"##),
            format!(r##"return await pm.controls.reset({target:?});"##),
        ] {
            let out = s.run_script(&script);
            if out.ok {
                return Err(format!("protected target {target} was NOT rejected by `{script}`"));
            }
        }
    }

    for toolbar_script in [
        r#"return await pm.chrome.toolbar.set({ hidden: ["settings"] });"#,
        r#"return await pm.chrome.toolbar.set({ customItems: [{ id: "system.menuBar", label: "Fake" }] });"#,
    ] {
        let out = s.run_script(toolbar_script);
        if out.ok {
            return Err(format!("toolbar.set failed to reject protected item: {toolbar_script}"));
        }
    }

    for import_target in protected_targets {
        let bad_import = format!(
            r#"
            return await pm.workspace.import({{
                name: "Bad",
                layout: {{
                    docks: [
                        {{ id: "center", flex: true, panels: [{{ id: "viewer", flex: true }}] }},
                        {{ id: "bottom", size: 220, panels: [{{ id: "timeline", flex: true }}] }}
                    ]
                }},
                interfaceMod: {{
                    version: 1,
                    controls: {{ controls: {{ {import_target:?}: {{ hidden: true }} }} }}
                }}
            }}, true);
            "#
        );
        let out = s.run_script(&bad_import);
        if out.ok {
            return Err(format!("workspace.import failed to reject {import_target}"));
        }
    }

    let after = run_ok(&mut s, "return await pm.controls.get();")?;
    if after != baseline {
        return Err("protected rejection mutated control state".to_owned());
    }
    Ok(())
}

fn m10_workspace_interface_mod_roundtrip() -> Result<(), String> {
    let mut s = BenchSession::new("bench-m10")?;
    let val = run_ok(
        &mut s,
        r##"
        await pm.workspace.applyPreset("after-effects");
        await pm.theme.setMode("dark");
        await pm.theme.patch({ "colors.accent": "#2D8CEB", "colors.window": "#161616" }, { scheme: "dark" });
        await pm.chrome.panelHeaders.set("inspector", { title: "M10 Inspector", badge: "AE" });
        await pm.chrome.toolbar.set({ style: "expanded", displayMode: "iconAndLabel" });
        await pm.controls.set("toolbar.tools", { material: "flat", shape: "square", radius: 2, fill: "#232323" });
        await pm.controls.mount("chrome.topBar", { id: "m10.badge", kind: "badge", label: "AE" }, "replace");
        const exported = await pm.workspace.export();

        await pm.workspace.applyPreset("powermove");
        await pm.controls.reset();
        await pm.theme.reset();
        await pm.chrome.toolbar.set({ order: null, style: null, displayMode: null, centered: null, toolSegments: null, hidden: null });
        await pm.chrome.panelHeaders.clear();
        const resetControls = await pm.controls.get();

        await pm.workspace.import(exported, true);
        const restoredControls = await pm.controls.get("toolbar.tools");
        const restoredTop = await pm.controls.get("chrome.topBar");
        const restoredHeaders = await pm.chrome.panelHeaders.get();
        return { exported, resetControls, restoredControls, restoredTop, restoredHeaders };
        "##,
    )?;

    if val["resetControls"]["isEmpty"] != json!(true) {
        return Err(format!("reset to powermove did not clear controls: {}", val["resetControls"]));
    }
    if val["restoredControls"]["resolved"]["material"] != json!("flat")
        || val["restoredTop"]["component"]["component"]["id"] != json!("m10.badge")
        || val["restoredHeaders"]["inspector"]["title"] != json!("M10 Inspector")
    {
        return Err(format!("workspace.import did not restore interfaceMod: {val}"));
    }

    let exported_str = val["exported"].as_str().ok_or("exported was not a string")?;
    let parsed: Value = serde_json::from_str(exported_str).map_err(|e| e.to_string())?;
    let bundle: PersistedInterfaceMod = serde_json::from_value(parsed["interfaceMod"].clone())
        .map_err(|e| format!("parse PersistedInterfaceMod: {e}"))?;
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mod_path = tmp.path().join("interface-mod.json");
    bundle
        .save_atomic(&mod_path)
        .map_err(|e| format!("save_atomic failed: {e}"))?;
    let loaded = PersistedInterfaceMod::load(&mod_path)
        .ok_or_else(|| "PersistedInterfaceMod::load returned None".to_owned())?;
    if loaded != bundle {
        return Err("PersistedInterfaceMod::load did not equal saved bundle".to_owned());
    }
    Ok(())
}

fn m11_one_shot_ae_transformation(decls: &str) -> Result<(), String> {
    let ae_1shot = r##"
await pm.workspace.applyPreset("after-effects");
await pm.layout.set({ fullWidthBottom: true });
await pm.theme.setMode("dark");
await pm.theme.patch({ "colors.accent": "#2D8CEB", "colors.window": "#161616", "colors.panel": "#232323" }, { scheme: "dark" });
await pm.keymap.setPreset("after-effects");
await pm.controls.preset("after-effects");
await pm.chrome.toolbar.set({
    order: ["tools", "add", "title", "flexibleSpace", "export", "settings"],
    hideExtensionItems: true,
    toolSegments: ["toolSelect", "toolHand", "toolZoom", "toolRotate", "toolAnchor", "toolShape", "toolPen", "toolText"],
});
await pm.chrome.timeline.set({
    columns: ["visibility", "audio", "solo", "lock", "shy", "threeD", "blendMode", "parent", "inOut", "duration", "label"],
    showColumnHeaders: true,
});
await pm.chrome.panelHeaders.set("timeline", { title: "Timeline", badge: "AE" });
await pm.controls.mount("chrome.topBar", { id: "ae.bar.badge", kind: "badge", label: "AE" }, "replace");
return { ok: true };
"##;
    check_ts(decls, ae_1shot)?;

    let mut s = BenchSession::new("bench-m11")?;
    let out = s.run_script(ae_1shot);
    if !out.ok {
        return Err(out.error.unwrap_or_else(|| "1-shot AE script failed".to_owned()));
    }
    if out.body["rolledBack"] == json!(true) {
        return Err("1-shot AE script unexpectedly reported rolledBack=true".to_owned());
    }
    Ok(())
}

fn m12_atomic_rollback_and_pm_change() -> Result<(), String> {
    let mut s = BenchSession::new("bench-m12")?;
    run_ok(&mut s, "await pm.tools.set('toolSelect'); return true;")?;

    let throw_out = s.run_script(
        "await pm.tools.set('toolText'); await pm.theme.patch({ 'colors.accent': 0x112233 }); await pm.layout.set({ fullWidthBottom: true }); await pm.controls.set('toolbar.tools', { material: 'flat' }); throw new Error('boom');",
    );
    if throw_out.ok || throw_out.body["rolledBack"] != json!(true) {
        return Err(format!("expected rolledBack=true on throw, got {}", throw_out.body));
    }

    let val = run_ok(
        &mut s,
        r#"
        const afterThrow = {
            tool: (await pm.tools.get()).tool,
            fwb: (await pm.layout.get()).fullWidthBottom,
            controlsEmpty: (await pm.controls.get()).isEmpty,
        };
        await pm.tools.set("toolHand");
        try {
            await pm.change("Inner", async () => {
                await pm.tools.set("toolPen");
                await pm.controls.set("toolbar.tools", { material: "flat" });
                throw new Error("inner");
            });
        } catch (_) {}
        return {
            afterThrow,
            afterChange: {
                tool: (await pm.tools.get()).tool,
                controlsEmpty: (await pm.controls.get()).isEmpty,
            },
        };
        "#,
    )?;
    if val["afterThrow"]["tool"] != json!("toolSelect")
        || val["afterThrow"]["fwb"] != json!(false)
        || val["afterThrow"]["controlsEmpty"] != json!(true)
    {
        return Err(format!("script throw rollback incomplete: {}", val["afterThrow"]));
    }
    if val["afterChange"]["tool"] != json!("toolHand")
        || val["afterChange"]["controlsEmpty"] != json!(true)
    {
        return Err(format!("pm.change inner rollback failed to preserve outer edit: {}", val["afterChange"]));
    }
    Ok(())
}

fn m13_editor_only_access_gating() -> Result<(), String> {
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let root = temp.path().canonicalize().map_err(|e| e.to_string())?;
    let profile = root.join("profile");
    let exports = root.join("exports");
    fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
    fs::create_dir_all(&exports).map_err(|e| e.to_string())?;

    let mut host = Automation::new(profile, exports).map_err(|e| e.to_string())?;
    host.create_project(&json!({ "name": "EditorOnly", "width": 1280, "height": 720, "fps": 30, "duration": 10 }))
        .map_err(|e| e.to_string())?;
    host.agent_grants = Some(Arc::new(|token| {
        (token == "editor-token").then(|| ("run-editor".to_owned(), "editor".to_owned()))
    }));
    let mut session = McpSession::new(Arc::new(Mutex::new(host)));
    session.set_agent_run("editor-token");
    let started = session.call(
        "start_session",
        json!({ "prompt": "EditorOnly", "context": "project" }),
    );
    if started["isError"] == true {
        return Err(format!("start_session failed: {started}"));
    }

    let ro = session.call(
        "run_script",
        json!({ "script": "const inv = await pm.controls.inventory(); const st = await pm.controls.get('toolbar.tools'); return { n: inv.controls.length, p: st.protected };" }),
    );
    if ro["isError"] == true {
        return Err(format!("read-only controls.get/inventory failed: {ro}"));
    }

    for op in [
        r#"return await pm.controls.set("toolbar.tools", { material: "flat" });"#,
        r#"return await pm.controls.setMany({ "toolbar.tools": { material: "flat" } });"#,
        r#"return await pm.controls.preset("after-effects");"#,
        r#"return await pm.controls.mount("toolbar.ext", { id: "x", kind: "button", label: "X", accessibilityLabel: "X" });"#,
        r#"return await pm.controls.unmount("toolbar.ext");"#,
        r#"return await pm.controls.reset();"#,
    ] {
        let resp = session.call("run_script", json!({ "script": op }));
        let body: Value = serde_json::from_str(resp["content"][0]["text"].as_str().unwrap_or("{}"))
            .unwrap_or(Value::Null);
        let ok = resp["isError"] != true && body["ok"] == true;
        if ok {
            return Err(format!("editor-only session allowed mutating op `{op}`"));
        }
    }
    Ok(())
}

fn is_pm_call_declared(dts: &str, parts: &[&str]) -> Option<bool> {
    if parts.is_empty() {
        return None;
    }
    for ns in &parts[..parts.len() - 1] {
        if !dts.contains(&format!("namespace {ns} {{")) && !dts.contains(&format!("const {ns}: {{")) {
            return None;
        }
    }
    let name = parts[parts.len() - 1];
    if dts.contains(&format!("const {name}: NotYetBuilt")) {
        return Some(false);
    }
    [
        format!("function {name}("),
        format!("function {name}<"),
        format!("    {name}("),
        format!("    {name}<"),
        format!("    readonly {name}: "),
        format!("    {name}: "),
        format!("namespace {name} {{"),
        format!("const {name}: {{"),
        format!("const {name}: "),
    ]
    .iter()
    .any(|form| dts.contains(form.as_str()))
    .then_some(true)
}

fn m14_pm_help_and_customize_editor_skill(decls: &str) -> Result<(), String> {
    let mut s = BenchSession::new("bench-m14")?;
    let val = run_ok(
        &mut s,
        r#"
        const topics = ["overview", "controls", "chrome", "layout", "timeline"];
        const out: Record<string, string> = {};
        for (const t of topics) {
            out[t] = pm.help(t);
        }
        return out;
        "#,
    )?;
    for t in ["overview", "controls", "chrome", "layout", "timeline"] {
        let txt = val[t].as_str().unwrap_or("");
        if txt.is_empty() || txt.contains("ReferenceError") {
            return Err(format!("pm.help({t:?}) invalid output: {txt}"));
        }
    }

    let skill_path = repo_root().join("apps/native/crates/agents/skills/customize-editor/SKILL.md");
    let raw = fs::read_to_string(&skill_path)
        .map_err(|e| format!("read customize-editor/SKILL.md: {e}"))?;
    if raw.len() > 2_560 {
        return Err(format!("customize-editor/SKILL.md is {} bytes (> 2560)", raw.len()));
    }
    if raw.contains("\"tabs\"") || raw.contains("kind: 'tabs'") || raw.contains("kind: \"tabs\"") {
        return Err("customize-editor/SKILL.md contains stale \"tabs\" kind".to_owned());
    }
    for (at, _) in raw.match_indices("pm.") {
        if at > 0 && raw.as_bytes()[at - 1].is_ascii_alphanumeric() {
            continue;
        }
        let path: String = raw[at + 3..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '.')
            .collect();
        let trimmed = path.trim_end_matches('.');
        if trimmed.is_empty() || trimmed == "*" {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('.').collect();
        if is_pm_call_declared(decls, &parts).is_none() {
            return Err(format!("customize-editor/SKILL.md names undeclared pm.{trimmed}"));
        }
    }
    Ok(())
}

pub fn run() -> MalleabilityReport {
    let reg = registry(&pm_kernel::state::StateSnapshot::seeded(), None);
    let decls = declarations(&reg);

    let scenarios = vec![
        scenario(
            "M01",
            "Resolve -> AE preset switch without manual controls.reset()",
            "presets_and_isolation",
            m01_resolve_to_ae_preset_switch(),
        ),
        scenario(
            "M02",
            "Native toolSegments 8-tool reordering, subsetting, and unknown-tool rejection",
            "toolbar_and_tools",
            m02_tool_segments_reorder_subset_and_reject(),
        ),
        scenario(
            "M03",
            "Liquid Glass hiding across toolbar & all 8 glass.* targets + glob reset",
            "controls_and_glass",
            m03_liquid_glass_hiding_and_glob_reset(),
        ),
        scenario(
            "M04",
            "Nested dock splits (rowGroup, horizontalDocks) + floating panel round-trip",
            "layout_and_docks",
            m04_nested_dock_splits_and_floating_roundtrip(),
        ),
        scenario(
            "M05",
            "Inline timeline columns + showColumnHeaders TS check & round-trip",
            "timeline_chrome",
            m05_inline_timeline_columns_ts_and_roundtrip(&decls),
        ),
        scenario(
            "M06",
            "Workspace persistence & preset lookup + full workspace CRUD",
            "workspace_crud",
            m06_workspace_persistence_and_preset_lookup(),
        ),
        scenario(
            "M07",
            "UiComponentSpec & 1-shot editor scripts strict TS validation + guardrails",
            "type_safety_and_guards",
            m07_ts_and_ui_component_validation(&decls),
        ),
        scenario(
            "M08",
            "Surface vision targets contract across all 7 capture_panel / look surfaces",
            "surface_vision",
            m08_surface_vision_targets(),
        ),
        scenario(
            "M09",
            "Settings, macOS menu bar, traffic lights & auth/security protection invariants",
            "security_and_protection",
            m09_settings_and_system_protection(),
        ),
        scenario(
            "M10",
            "Workspace + interfaceMod full export/reset/import + atomic save/load round-trip",
            "persistence",
            m10_workspace_interface_mod_roundtrip(),
        ),
        scenario(
            "M11",
            "Zero-error 1-shot full After Effects transformation script",
            "one_shot_mod",
            m11_one_shot_ae_transformation(&decls),
        ),
        scenario(
            "M12",
            "Atomic UI rollback on script throw + pm.change inner rollback",
            "atomicity",
            m12_atomic_rollback_and_pm_change(),
        ),
        scenario(
            "M13",
            "Editor-only access gating on UI mutations",
            "access_gating",
            m13_editor_only_access_gating(),
        ),
        scenario(
            "M14",
            "pm.help() across topics + customize-editor/SKILL.md size & API parity",
            "docs_and_skills",
            m14_pm_help_and_customize_editor_skill(&decls),
        ),
    ];

    let total = scenarios.len();
    let passed = scenarios.iter().filter(|s| s.passed).count();
    let pass_rate_pct = if total == 0 {
        0.0
    } else {
        (passed as f64 / total as f64) * 100.0
    };

    MalleabilityReport {
        passed,
        total,
        pass_rate_pct,
        scenarios,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn malleability_suite_runs_all_14_scenarios() {
        let report = run();
        assert_eq!(report.total, 14);
        assert_eq!(report.scenarios.len(), 14);
        let ids: HashSet<&str> = report.scenarios.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids.len(), 14);
        for core_id in ["M03", "M04", "M05", "M06", "M08", "M09", "M10", "M12", "M13"] {
            let s = report.scenarios.iter().find(|x| x.id == core_id).unwrap();
            assert!(s.passed, "{core_id} ({}) failed: {:?}", s.name, s.detail);
        }
    }
}
