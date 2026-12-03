use pm_design::control_style::ResolvedControlStyle;
use pm_mcp::{Automation, McpSession};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

fn new_session() -> (tempfile::TempDir, McpSession) {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let exports = dir.path().join("exports");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::create_dir_all(&exports).unwrap();
    let mut host = Automation::new(profile, exports).unwrap();
    host.create_project(&json!({
        "name": "ControlsAndGlass",
        "width": 1280,
        "height": 720,
        "fps": 30,
        "duration": 10
    }))
    .unwrap();
    let mut session = McpSession::new(Arc::new(Mutex::new(host)));
    let started = session.call(
        "start_session",
        json!({ "prompt": "ControlsAndGlass", "context": "project" }),
    );
    assert_ne!(started["isError"], true, "{started}");
    let body: Value =
        serde_json::from_str(started["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(
        body["pm"]["control"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "controls"),
        "start_session pm.control index should include controls: {body}"
    );
    (dir, session)
}

fn new_internal_editor_session() -> (tempfile::TempDir, McpSession) {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let exports = dir.path().join("exports");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::create_dir_all(&exports).unwrap();
    let mut host = Automation::new(profile, exports).unwrap();
    host.create_project(&json!({
        "name": "EditorOnly",
        "width": 1280,
        "height": 720,
        "fps": 30,
        "duration": 10
    }))
    .unwrap();
    host.agent_grants = Some(Arc::new(|token| {
        (token == "editor-token").then(|| ("run-editor".to_owned(), "editor".to_owned()))
    }));
    let mut session = McpSession::new(Arc::new(Mutex::new(host)));
    session.set_agent_run("editor-token");
    let started = session.call(
        "start_session",
        json!({ "prompt": "Inspect controls", "context": "project" }),
    );
    assert_ne!(started["isError"], true, "{started}");
    (dir, session)
}

fn run_script(session: &mut McpSession, script: &str) -> (bool, Value) {
    let reply = session.call("run_script", json!({ "script": script }));
    let text = reply["content"][0]["text"].as_str().unwrap_or("{}");
    let body: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let ok = reply["isError"] != true && body["ok"] == true;
    (ok, body)
}

fn read_types(session: &mut McpSession, topic: &str) -> String {
    let reply = session.call("run_script", json!({ "types": [topic] }));
    assert_ne!(reply["isError"], true, "{topic}: {reply}");
    let body: Value = serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
    body["declarations"].as_str().unwrap().to_owned()
}

#[test]
fn controls_discovery_compact_and_topics() {
    let (_dir, mut session) = new_session();
    let compact = read_types(&mut session, "compact");
    assert!(
        compact.len() < 1_300,
        "compact_overview grew too large ({} B): {compact}",
        compact.len()
    );
    assert!(compact.contains("controls("), "compact missing controls");

    let controls_topic = read_types(&mut session, "controls");
    for expected in [
        "ControlMaterial",
        "ControlShape",
        "ControlStylePatch",
        "UiComponentSpec",
        "UiComponentMount",
        "ControlInventory",
        "ControlStyleState",
        "namespace controls",
        "function inventory()",
        "function setMany(",
        "function preset(",
        "function mount(",
        "function unmount(",
        "function reset(",
    ] {
        assert!(
            controls_topic.contains(expected),
            "controls topic missing {expected}:\n{controls_topic}"
        );
    }

    let control_topic = read_types(&mut session, "control");
    assert!(control_topic.contains("namespace controls"));

    let overview = read_types(&mut session, "overview");
    assert!(overview.contains("pm.{tools,layout,workspace,theme,chrome,keymap,viewport,timelineUi,fonts,controls}"));
}

#[test]
fn controls_styling_liquid_glass_presets_mount_and_reset_via_script() {
    let (_dir, mut session) = new_session();

    // 1. Inventory exposes real controls and protected targets.
    let (ok, inv_body) = run_script(&mut session, "return await pm.controls.inventory();");
    assert!(ok, "{inv_body}");
    let inv = &inv_body["value"];
    let controls = inv["controls"].as_array().unwrap();
    assert!(controls.iter().any(|c| c["id"] == "toolbar.tools"));
    assert!(controls.iter().any(|c| c["id"] == "glass.popover" && c["supportsLiquidGlass"] == true));
    let protected = inv["protected"].as_array().unwrap();
    for expected in [
        "toolbar.settings",
        "settings.*",
        "system.trafficLights",
        "auth.signIn",
        "security.consent",
    ] {
        assert!(
            protected
                .iter()
                .any(|p| p["target"] == expected && p["mutable"] == false),
            "missing protected entry {expected}: {protected:?}"
        );
    }

    // 2. Style toolbar.tools flat/square + verify wants_flat_native_replacement().
    let (ok, tools_body) = run_script(
        &mut session,
        r##"
        await pm.controls.set("toolbar.tools", {
            material: "flat",
            shape: "square",
            radius: 2,
            fill: "#232323",
            activeFill: "#2D8CEB",
            borderColor: "#383838",
            borderWidth: 1,
            shadow: false,
        });
        return await pm.controls.get("toolbar.tools");
        "##,
    );
    assert!(ok, "{tools_body}");
    let resolved_val = tools_body["value"]["resolved"].clone();
    assert_eq!(resolved_val["hasOverride"], json!(true));
    assert_eq!(resolved_val["material"], json!("flat"));
    assert_eq!(resolved_val["shape"], json!("square"));
    assert_eq!(resolved_val["radius"].as_f64(), Some(2.0));
    assert_eq!(resolved_val["fill"], json!("#232323"));
    assert_eq!(resolved_val["activeFill"], json!("#2D8CEB"));
    assert_eq!(resolved_val["borderColor"], json!("#383838"));
    assert_eq!(resolved_val["borderWidth"].as_f64(), Some(1.0));
    assert_eq!(resolved_val["shadow"], json!(false));
    let resolved_typed: ResolvedControlStyle = serde_json::from_value(resolved_val).unwrap();
    assert!(resolved_typed.wants_flat_native_replacement());

    // 3. Style glass.popover solid + setMany + presets.
    let (ok, batch_body) = run_script(
        &mut session,
        r##"
        const pop = await pm.controls.set("glass.popover", {
            material: "solid",
            shape: "square",
            radius: 2,
            fill: "#1D1D1D",
        });
        const many = await pm.controls.setMany({
            "class:button": { hoverFill: "#2F2F2F" },
            "surface:inspector": { paddingX: 8 },
        });
        return { pop, many };
        "##,
    );
    assert!(ok, "{batch_body}");
    assert_eq!(
        batch_body["value"]["pop"]["resolved"]["material"],
        json!("solid")
    );
    assert_eq!(
        batch_body["value"]["many"]["classes"]["button"]["hoverFill"],
        json!("#2F2F2F")
    );
    assert_eq!(
        batch_body["value"]["many"]["surfaces"]["inspector"]["paddingX"].as_f64(),
        Some(8.0)
    );

    let (ok, presets_body) = run_script(
        &mut session,
        r##"
        await pm.controls.preset("after-effects");
        const aeTools = await pm.controls.get("toolbar.tools");
        const aeSettings = await pm.controls.get("toolbar.settings");
        await pm.controls.preset("liquid-glass");
        const lgPopover = await pm.controls.get("glass.popover");
        return { aeTools, aeSettings, lgPopover };
        "##,
    );
    assert!(ok, "{presets_body}");
    assert_eq!(
        presets_body["value"]["aeTools"]["resolved"]["material"],
        json!("flat")
    );
    assert_eq!(
        presets_body["value"]["aeTools"]["resolved"]["shape"],
        json!("square")
    );
    assert_eq!(
        presets_body["value"]["aeSettings"]["protected"],
        json!(true)
    );
    assert_eq!(
        presets_body["value"]["aeSettings"]["resolved"]["hasOverride"],
        json!(false)
    );
    assert_eq!(
        presets_body["value"]["lgPopover"]["resolved"]["material"],
        json!("liquidGlass")
    );
    assert_eq!(
        presets_body["value"]["lgPopover"]["resolved"]["shape"],
        json!("capsule")
    );

    // 4. Mount sanctioned UI component tree, unmount, and reset.
    let (ok, mount_body) = run_script(
        &mut session,
        r##"
        const mounted = await pm.controls.mount(
            "toolbar.tools",
            {
                id: "ae-tools",
                kind: "row",
                children: [
                    {
                        id: "ae-select",
                        kind: "iconButton",
                        icon: "cursorarrow",
                        label: "Selection (V)",
                        command: "tool.select",
                    },
                ],
            },
            "replace",
        );
        const unmounted = await pm.controls.unmount("toolbar.tools");
        const afterUnmount = await pm.controls.get("toolbar.tools");
        await pm.controls.reset("toolbar.tools");
        const afterResetAll = await pm.controls.reset();
        return { mounted, unmounted, afterUnmount, afterResetAll };
        "##,
    );
    assert!(ok, "{mount_body}");
    assert_eq!(
        mount_body["value"]["mounted"]["component"]["target"],
        json!("toolbar.tools")
    );
    assert_eq!(
        mount_body["value"]["mounted"]["component"]["mode"],
        json!("replace")
    );
    assert_eq!(
        mount_body["value"]["mounted"]["component"]["component"]["id"],
        json!("ae-tools")
    );
    assert_eq!(mount_body["value"]["unmounted"]["removed"], json!(true));
    assert_eq!(
        mount_body["value"]["afterUnmount"]["component"],
        Value::Null
    );
    assert_eq!(
        mount_body["value"]["afterResetAll"]["isEmpty"],
        json!(true)
    );
}

#[test]
fn settings_system_and_security_targets_are_rejected_and_leave_state_unmodified() {
    let (_dir, mut session) = new_session();

    // Seed baseline non-protected customization first.
    let (ok, baseline_body) = run_script(
        &mut session,
        r##"
        await pm.controls.set("toolbar.tools", { material: "flat", shape: "square", radius: 2, fill: "#232323" });
        return await pm.controls.get();
        "##,
    );
    assert!(ok, "{baseline_body}");
    let baseline = baseline_body["value"].clone();

    let rejected_scripts = [
        r##"return await pm.controls.set("toolbar.settings", { material: "flat", hidden: true });"##,
        r##"return await pm.controls.set("settings.general", { material: "flat" });"##,
        r##"return await pm.controls.set("surface:settings", { fill: "#000000" });"##,
        r##"return await pm.controls.mount("toolbar.settings", { id: "hijack", kind: "button", label: "Fake" });"##,
        r##"return await pm.controls.mount("settings", { id: "hijack", kind: "button", label: "Fake" });"##,
        r##"return await pm.controls.mount("toolbar.afterAdd", { id: "hijack", kind: "button", label: "Fake", command: "openSettings" });"##,
        r##"return await pm.controls.mount("toolbar.ext", { id: "hijack2", kind: "button", label: "Prefs", command: "settings.open" });"##,
        r##"return await pm.controls.set("system.trafficLights", { hidden: true });"##,
        r##"return await pm.controls.set("auth.signIn", { hidden: true });"##,
        r##"return await pm.controls.set("security.consent", { disabled: true });"##,
        r##"return await pm.controls.unmount("toolbar.settings");"##,
        r##"return await pm.controls.reset("toolbar.settings");"##,
    ];

    for script in rejected_scripts {
        let (ok, body) = run_script(&mut session, script);
        assert!(!ok, "expected rejection for `{script}`, got: {body}");
    }

    let (ok, after_body) = run_script(&mut session, "return await pm.controls.get();");
    assert!(ok, "{after_body}");
    assert_eq!(
        after_body["value"], baseline,
        "rejected protected mutations must leave controls state unmodified"
    );
}

#[test]
fn atomic_set_many_script_rollback_and_editor_access_gating() {
    let (_dir, mut session) = new_session();

    let (ok, seed_body) = run_script(
        &mut session,
        r##"
        await pm.controls.set("toolbar.tools", { material: "flat", radius: 2 });
        return await pm.controls.get();
        "##,
    );
    assert!(ok, "{seed_body}");
    let baseline = seed_body["value"].clone();

    // Atomic setMany: one valid target + toolbar.settings fails and leaves valid target untouched.
    let (ok, batch_err) = run_script(
        &mut session,
        r##"
        return await pm.controls.setMany({
            "toolbar.export": { fill: "#2D8CEB" },
            "toolbar.settings": { hidden: true },
        });
        "##,
    );
    assert!(!ok, "setMany with toolbar.settings must fail: {batch_err}");

    let (ok, check_batch) = run_script(
        &mut session,
        r##"return { full: await pm.controls.get(), exportCtrl: await pm.controls.get("toolbar.export") };"##,
    );
    assert!(ok, "{check_batch}");
    assert_eq!(check_batch["value"]["full"], baseline);
    assert_eq!(
        check_batch["value"]["exportCtrl"]["resolved"]["hasOverride"],
        json!(false)
    );

    // Script rollback: mutate via preset + mount, then throw -> rolls back completely.
    let (ok, throw_body) = run_script(
        &mut session,
        r##"
        await pm.controls.preset("after-effects");
        await pm.controls.mount("toolbar.ext", { id: "temp", kind: "button", label: "Temp" });
        throw new Error("boom");
        "##,
    );
    assert!(!ok);
    assert_eq!(throw_body["rolledBack"], json!(true), "{throw_body}");

    let (ok, after_throw) = run_script(&mut session, "return await pm.controls.get();");
    assert!(ok, "{after_throw}");
    assert_eq!(after_throw["value"], baseline);

    // pm.change sub-transaction rollback inside a caught block leaves outer script intact.
    let (ok, change_body) = run_script(
        &mut session,
        r##"
        try {
            await pm.change("Controls sub-tx", async () => {
                await pm.controls.preset("liquid-glass");
                throw new Error("inner");
            });
        } catch (_) {}
        return await pm.controls.get();
        "##,
    );
    assert!(ok, "{change_body}");
    assert_eq!(change_body["value"], baseline);

    // Internal Composition-only ("editor") session allows read-only inventory/get, blocks mutations.
    let (_edir, mut editor_session) = new_internal_editor_session();
    let (ok, ro_body) = run_script(
        &mut editor_session,
        r##"
        const inv = await pm.controls.inventory();
        const st = await pm.controls.get("toolbar.tools");
        return { count: inv.controls.length, protected: st.protected };
        "##,
    );
    assert!(ok, "read-only controls access should succeed: {ro_body}");
    assert!(ro_body["value"]["count"].as_u64().unwrap() >= 50);

    for mutating_script in [
        r##"return await pm.controls.set("toolbar.tools", { material: "flat" });"##,
        r##"return await pm.controls.setMany({ "toolbar.tools": { material: "flat" } });"##,
        r##"return await pm.controls.preset("after-effects");"##,
        r##"return await pm.controls.mount("toolbar.ext", { id: "x", kind: "button", label: "X" });"##,
        r##"return await pm.controls.unmount("toolbar.ext");"##,
        r##"return await pm.controls.reset();"##,
    ] {
        let (ok, body) = run_script(&mut editor_session, mutating_script);
        assert!(
            !ok,
            "editor-only session must reject `{mutating_script}`: {body}"
        );
    }
}

#[test]
fn controls_validation_rejects_invalid_inputs_cleanly() {
    let (_dir, mut session) = new_session();

    let invalid_scripts = [
        // Runtime invalid hex & typecheck-caught invalid color string
        r##"return await pm.controls.set("toolbar.tools", { fill: "#12345" });"##,
        r##"return await pm.controls.set("toolbar.tools", { fill: "notacolor" });"##,
        r##"return await pm.controls.set("toolbar.tools", { fill: "notacolor" as unknown as Color });"##,
        // Invalid radius
        r##"return await pm.controls.set("toolbar.tools", { radius: 999 });"##,
        // Clickjacking opacity = 0.0
        r##"return await pm.controls.set("toolbar.tools", { opacity: 0.0 });"##,
        // Unknown style key (caught at typecheck and runtime)
        r##"return await pm.controls.set("toolbar.tools", { unknownStyleKey: 1 });"##,
        r##"return await pm.controls.set("toolbar.tools", { unknownStyleKey: 1 } as unknown as ControlStylePatch);"##,
    ];

    for script in invalid_scripts {
        let (ok, body) = run_script(&mut session, script);
        assert!(!ok, "expected validation failure for `{script}`, got: {body}");
    }

    let (ok, after) = run_script(&mut session, "return await pm.controls.get();");
    assert!(ok, "{after}");
    assert_eq!(after["value"]["isEmpty"], json!(true));
}
