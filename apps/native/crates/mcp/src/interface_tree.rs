//! Bounded, read-only description of the window's interface and editing routes.
use pm_shell::{control_plane::EditorControlPlane, layout::readable_title};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Observations supplied by a live window; absent geometry is deliberately null.
#[derive(Default)]
pub struct Facts {
    pub size: Value,
    pub active_screen: Option<String>,
    pub toolbar: Option<Vec<Value>>,
    pub toolbar_visible: BTreeMap<String, bool>,
    pub toolbar_bounds: BTreeMap<String, Value>,
    pub toolbar_observed: bool,
    pub dock_bounds: BTreeMap<String, Value>,
    pub status: Value,
    pub sources: BTreeMap<String, String>,
    pub panel_bounds: BTreeMap<String, Value>,
    pub titles: BTreeMap<String, String>,
    pub timeline: Option<Value>,
}

const MODES: &[&str] = &["replace", "append", "prepend"];
const LAYOUT: &[&str] = &["set", "movePanel", "tabWith", "setSizes", "collapse", "maximize", "open", "close", "popout", "dockFloating"];
const TOOLBAR_KEYS: &[&str] = &["order", "hidden", "toolSegments", "customItems", "centered", "style", "displayMode", "visible", "home", "projectTitle", "projectMenu", "settings"];
const PROJECT_KEYS: &[&str] = &["name", "width", "height", "fps", "duration", "background", "workArea", "colorDepth", "audioGain", "audioLimit", "shutter"];
const STATUS_KEYS: &[&str] = &["visible", "hideDefaults", "hideState", "hideDimensions", "hideWorkspace", "items"];
const TIMELINE_KEYS: &[&str] = &["columns", "clipColorMode", "clipColors", "timecodeSize", "rowHeight", "clipRadius", "gutterWidth", "rulerHeight", "keyframeSize", "showTransport", "showTimecode", "showZoomSlider", "showFooter", "showGraphToggle", "showModeSwitch", "showCompTabs", "showEmptyPrompt", "showColumnHeaders"];

fn text(v: &Value, key: &str) -> Option<String> {
    v[key].as_str().map(|s| s.chars().take(256).collect())
}

fn stock_toolbar() -> Vec<Value> {
    [("title","builtin:title","Home and projects"), ("gap-before-tools","flexibleSpace",""),
     ("tools","builtin:tools","Tools"), ("add","builtin:add","Add"),
     ("gap-after-tools","flexibleSpace",""), ("tasks","builtin:tasks","Tasks"),
     ("task-spacing","space",""), ("sync","builtin:sync","Shared Project"),
     ("sync-spacing","space",""), ("agent","builtin:agent","Agent"),
     ("export","builtin:export","Export"), ("panel-spacing","space",""),
     ("panelLibrary","builtin:panelLibrary","Panel Library"), ("settings","builtin:settings","Settings")]
        .into_iter().map(|(id,kind,label)| json!({"id":id,"kind":kind,"label":label})).collect()
}

fn source<'a>(facts: &'a Facts, id: &'a str) -> &'a str {
    facts.sources.get(id).map(String::as_str).unwrap_or(id)
}

fn panel(plane: &EditorControlPlane, facts: &Facts, id: &str) -> Value {
    let protected = pm_builtins::is_protected_surface(id);
    let forkable = pm_builtins::builtin_panel(id).is_some() && !protected;
    let title: String = plane.chrome.panel_headers.get(id).and_then(|h| h.title.clone())
        .or_else(|| facts.titles.get(id).cloned()).unwrap_or_else(|| readable_title(id)).chars().take(256).collect();
    let mut change = if protected { json!({"protected":true}) }
        else { json!({"layout":"pm.layout","operations":LAYOUT,
            "mounts":[format!("panel.{id}"),format!("panelHeader.{id}")],"modes":MODES,
            "setting":"pm.chrome.panelHeaders.set","panelId":id,"keys":["title","icon","badge","hidden"]}) };
    if forkable { change["fork"] = json!(id); }
    json!({"id":id,"title":title,"kind":"panel","source":source(facts,id),"forkable":forkable,
        "bounds":facts.panel_bounds.get(id), "change":change})
}

fn component_kinds(spec: &pm_design::UiComponentSpec, kinds: &mut Vec<Value>, cap: usize, truncated: &mut bool) {
    if kinds.len() >= cap { *truncated = true; return; }
    kinds.push(json!(spec.kind));
    for child in &spec.children { component_kinds(child, kinds, cap, truncated); }
}

/// Shared live/headless tree builder. Lists and total structural nodes are
/// capped independently so pathological workspaces cannot inflate the result.
pub fn build(plane: &EditorControlPlane, facts: Facts, opts: &Value) -> Value {
    let cap = opts["limit"].as_u64().unwrap_or(32).clamp(1,64) as usize;
    let mut truncated = false;
    let mut budget = 128usize;
    let mut allow = |len: usize| {
        let n = len.min(cap).min(budget);
        budget -= n;
        truncated |= n < len;
        n
    };
    let screen_count = allow(pm_builtins::SCREENS.len());
    let stock = stock_toolbar();
    let mut toolbar = facts.toolbar.clone().unwrap_or_else(|| stock.clone());
    if !toolbar.iter().any(|i| i["id"] == "settings") {
        toolbar.push(json!({"id":"settings","kind":"builtin:settings","label":"Settings"}));
    }
    let items = toolbar.iter().take(allow(toolbar.len())).filter_map(|i| {
        let id = i["id"].as_str()?;
        let protected = pm_builtins::is_protected_surface(id);
        let visible = facts.toolbar_visible.get(id).copied().unwrap_or_else(||
            (!facts.toolbar_observed || matches!(i["kind"].as_str(),Some("space" | "flexibleSpace"))) && i["visible"] != false && !plane.chrome.toolbar.hidden.iter().any(|h| h.eq_ignore_ascii_case(id))
                && plane.chrome.toolbar.visible != Some(false));
        let mut change = json!({"fork":"toolbar","setting":"pm.chrome.toolbar.set","keys":TOOLBAR_KEYS});
        if !matches!(i["kind"].as_str(), Some("space" | "flexibleSpace")) {
            change["mount"] = json!(format!("toolbar.{id}"));
            change["modes"] = if matches!(id, "tools" | "title" | "agent") {
                json!(MODES)
            } else {
                json!(["replace"])
            };
            change["style"] = json!("pm.controls.set");
        }
        if protected { change = json!({"protected":true}); }
        // The gear is always shown; only its glass is the agent's.
        if id == "settings" {
            change = json!({"protected":true,"alwaysVisible":true,"setting":"pm.chrome.settingsButton.set","keys":["glass"]});
        }
        let mut node = json!({"id":id,"kind":text(i,"kind"),"label":text(i,"label").or_else(||stock.iter().find(|item|item["id"]==id).and_then(|item|text(item,"label"))).unwrap_or_else(||readable_title(id)),
            "visible":visible,"bounds":facts.toolbar_bounds.get(id),"source":if protected {"toolbar"} else {source(&facts,"toolbar")},"change":change});
        if id == "settings" {
            node["visible"] = json!(true);
            node["glass"] = json!(plane.chrome.toolbar.settings.as_ref().and_then(|s| s.glass).unwrap_or(true));
        }
        // The title item holds Home and the project name: each its own setting.
        if id == "title" {
            let tb = &plane.chrome.toolbar;
            node["parts"] = json!([
                {"id":"home","kind":"homeButton","settings":tb.home,
                 "visible":tb.home.as_ref().and_then(|h| h.visible).unwrap_or(true),
                 "change":{"setting":"pm.chrome.home.set","keys":["visible","icon","tooltip","command"],"mount":"toolbar.title","fork":"toolbar"}},
                {"id":"project","kind":"projectTitle","settings":tb.project_title,
                 "visible":tb.project_title.as_ref().and_then(|p| p.visible).unwrap_or(true),
                 "change":{"setting":"pm.chrome.projectTitle.set","keys":["visible","showSubtitle","showChevron"]}},
                {"id":"projectMenu","kind":"menu","settings":tb.project_menu,
                 "change":{"setting":"pm.chrome.projectMenu.set","keys":["items","recent","recentCount"],
                    "builtins":pm_shell::control_plane::PROJECT_MENU_BUILTINS}}
            ]);
        }
        Some(node)
    }).collect::<Vec<_>>();
    let status = &plane.chrome.status_bar;
    let fallback_status = [("state",status.hide_state), ("dimensions",status.hide_dimensions), ("workspace",status.hide_workspace)]
        .into_iter().filter(|(_, hide)| !hide.or(status.hide_defaults).unwrap_or(false))
        .map(|(id,_)| json!({"id":id,"text":id})).chain(status.items.iter().flatten().cloned()).collect::<Vec<_>>();
    let status_items = facts.status["items"].as_array().unwrap_or(&fallback_status);
    let status_items = status_items.iter().take(allow(status_items.len())).map(|i|
        json!({"id":text(i,"id"),"kind":"statusItem","label":text(i,"text").or_else(||text(i,"label")),
            "side":text(i,"side"),"source":source(&facts,"status-bar"),
            "change":{"fork":"status-bar","setting":"pm.chrome.statusBar.set","keys":STATUS_KEYS}})).collect::<Vec<_>>();
    let mut docks = Vec::new();
    for dock in plane.layout.docks.iter().take(allow(plane.layout.docks.len())) {
        let mut groups = Vec::new();
        for (index, group) in dock.groups.iter().enumerate().take(allow(dock.groups.len())) {
            let active = group.tabs.get(group.active.min(group.tabs.len().saturating_sub(1)));
            let panels = group.tabs.iter().take(allow(group.tabs.len())).map(|id|panel(plane,&facts,id)).collect::<Vec<_>>();
            let protected = group.tabs.iter().any(|id| pm_design::is_protected_ui_target(id).is_some());
            let mut change = json!({"layout":"pm.layout","operations":LAYOUT,"setting":"pm.chrome.panelHeaders.set","keys":["title","icon","badge","hidden"]});
            if !protected { change["fork"] = json!("panel-header"); }
            groups.push(json!({"id":format!("{}:{}",dock.id,index),"kind":"panelGroup",
                "activeTab":active,"collapsed":group.collapsed,"bounds":active.and_then(|id|facts.panel_bounds.get(id)),
                "headerSource":if protected {"native"} else {source(&facts,"panel-header")},"panels":panels,
                "change":change}));
        }
        docks.push(json!({"id":dock.id,"kind":"dock","size":dock.size,"collapsed":dock.collapsed,
            "bounds":facts.dock_bounds.get(&dock.id),"groups":groups,"change":{"layout":"pm.layout","operations":LAYOUT}}));
    }
    let floating = plane.chrome.floating_panels.iter().take(allow(plane.chrome.floating_panels.len()))
        .map(|(id,rect)| {
            let mut p=panel(plane,&facts,id);
            p["bounds"]=json!(rect);
            let protected = pm_design::is_protected_ui_target(id).is_some();
            p["headerSource"]=json!(if protected {"native"} else {source(&facts,"panel-header")});
            if !protected {
                p["bodyChange"] = p["change"].clone();
                p["change"]["fork"] = json!("panel-header");
            }
            p
        }).collect::<Vec<_>>();
    let screens = pm_builtins::SCREENS.into_iter().take(screen_count).map(|id| {
        let section = matches!(id, "recents" | "trash");
        let fork = if section && !facts.sources.contains_key(id) && facts.sources.contains_key("home") {
            "home"
        } else { id };
        let active = facts.active_screen.as_deref().map(|current| current == id ||
            id == "home" && matches!(current, "recents" | "trash"));
        let target = format!("screen.{id}");
        json!({"id":id, "kind":"screen", "source":source(&facts, fork), "active":active,
            "change":{"fork":id, "mount":target, "setting":"pm.controls.mount",
                "mounts":[target,format!("{target}.sidebar"),format!("{target}.content")], "modes":MODES}})
    }).collect::<Vec<_>>();
    let mounts_count = allow(plane.controls.components.len());
    drop(allow);
    let mut mounted = Vec::new();
    for (target, mount) in plane.controls.components.iter().take(mounts_count) {
        let mut kinds = Vec::new();
        component_kinds(&mount.component, &mut kinds, cap.min(budget), &mut truncated);
        budget = budget.saturating_sub(kinds.len());
        mounted.push(json!({"id":target,"kind":"controlMount","mountPoint":target,"mode":mount.mode,
            "componentKinds":kinds,"change":{"mount":target,"modes":MODES,"setting":"pm.controls.mount","unmount":"pm.controls.unmount"}}));
    }
    let mut timeline = facts.timeline.clone().unwrap_or_else(||plane.chrome.timeline.to_camel_json());
    timeline["id"] = json!("timeline");
    timeline["note"] = json!("Null columns, clipColors or timecodeSize use the shipped defaults.");
    timeline["kind"] = json!("timelineChrome");
    timeline["source"] = json!(source(&facts,"timeline"));
    timeline["change"] = json!({"fork":"timeline","setting":"pm.chrome.timeline.set","keys":TIMELINE_KEYS});
    json!({"id":"window","kind":"window","size":facts.size,
        "themeMode":plane.theme.mode.as_deref().unwrap_or("system"),
        "change":{"setting":"pm.theme.setMode","keys":["mode"],
            "mounts":["chrome.topBar","chrome.bottomBar","chrome.leftRail","chrome.rightRail"],
            "glass":{"kind":"glass","mount":"pm.controls.mount","unmount":"pm.controls.unmount",
                "style":"pm.controls.set","materials":["liquidGlass","tintedGlass","glass","flat","solid","transparent"]}},
        "regions":{
            "toolbar":{"id":"toolbar","kind":"toolbar","source":source(&facts,"toolbar"),"items":items,
                "change":{"fork":"toolbar","setting":"pm.chrome.toolbar.set","keys":TOOLBAR_KEYS,
                    "materialTarget":"glass.toolbar","mounts":["toolbar.leading","toolbar.center","toolbar.afterAdd","toolbar.trailing"],"modes":MODES}},
            "statusBar":{"id":"status-bar","kind":"statusBar","source":source(&facts,"status-bar"),
                "visible":facts.status["visible"].as_bool().unwrap_or(status.visible.unwrap_or(true)), "items":status_items,
                "change":{"fork":"status-bar","setting":"pm.chrome.statusBar.set","keys":STATUS_KEYS,"mounts":["statusBar.leading","statusBar.trailing"],"modes":MODES}},
            "screens":screens,"docks":docks,"floatingPanels":floating,"mountedControls":mounted,"timelineChrome":timeline,
            "project":{"id":"project","kind":"projectSettings",
                "change":{"setting":"pm.project.settings.set","keys":PROJECT_KEYS,"read":"pm.project.settings.get","open":{"command":"projectSettings"}}},
            "protected":[{"id":"settings","kind":"protected","change":{"protected":true}},
                         {"id":"sign-in","kind":"protected","change":{"protected":true}}]
        },"truncated":truncated,"listLimit":cap})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interface_tree_panel_header_sources() {
        let mut plane = EditorControlPlane::default();
        plane.chrome.floating_panels.insert("color".into(), pm_shell::control_plane::FloatingPanelRect {
            x: 0., y: 0., width: 300., height: 200., visible: true,
        });
        // A protected group must retain its original native strip.
        plane.layout.docks[0].groups[0].tabs.push("settings".into());
        for fork in [None, Some("custom-header")] {
            let mut facts = Facts::default();
            if let Some(id) = fork { facts.sources.insert("panel-header".into(), id.into()); }
            let tree = build(&plane, facts, &Value::Null);
            let protected = &tree["regions"]["docks"][0]["groups"][0];
            assert_eq!(protected["headerSource"], "native");
            assert!(protected["change"]["fork"].is_null());
            let groups = tree["regions"]["docks"].as_array().unwrap().iter()
                .flat_map(|d| d["groups"].as_array().unwrap());
            let expected = fork.unwrap_or("panel-header");
            let mut seen = false;
            for group in groups {
                if group["headerSource"] == "native" { continue; }
                seen = true;
                assert_eq!(group["headerSource"], expected);
                assert_eq!(group["change"]["fork"], "panel-header");
            }
            assert!(seen);
            let floating = &tree["regions"]["floatingPanels"][0];
            assert_eq!(floating["headerSource"], expected);
            assert_eq!(floating["change"]["fork"], "panel-header");
            assert_eq!(floating["bodyChange"]["fork"], "color");
        }
    }

    #[test]
    fn interface_tree_names_home_project_and_settings_routes() {
        let mut plane = EditorControlPlane::default();
        plane.chrome.toolbar.apply_patch(&json!({"home":{"icon":"star"},"settings":{"glass":false}})).unwrap();
        let tree = build(&plane, Facts::default(), &json!({}));
        let items = tree["regions"]["toolbar"]["items"].as_array().unwrap();
        let title = items.iter().find(|i| i["id"] == "title").unwrap();
        let parts = title["parts"].as_array().unwrap();
        assert_eq!(parts[0]["id"], "home");
        assert_eq!(parts[0]["settings"]["icon"], "star");
        assert_eq!(parts[0]["change"]["setting"], "pm.chrome.home.set");
        assert_eq!(parts[1]["change"]["setting"], "pm.chrome.projectTitle.set");
        assert!(parts[2]["change"]["builtins"].as_array().unwrap().iter().any(|b| b == "projectSettings"));
        let gear = items.iter().find(|i| i["id"] == "settings").unwrap();
        assert_eq!(gear["visible"], true);
        assert_eq!(gear["glass"], false);
        assert_eq!(gear["change"]["setting"], "pm.chrome.settingsButton.set");
        assert_eq!(tree["regions"]["project"]["change"]["setting"], "pm.project.settings.set");
    }
}
