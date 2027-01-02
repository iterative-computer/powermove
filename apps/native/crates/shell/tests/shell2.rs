//! Shell 2 models: drag-to-dock targets, tab order, panel close/reopen, saved
//! layouts and the multi-window session. Screen-free.
use pm_design::{Accessibility, Scheme, Tokens};
use pm_shell::{layout::*, session::*};

fn tokens() -> Tokens {
    Tokens::new(Scheme::Dark, Accessibility::default())
}
const BOUNDS: Rect = Rect {
    x: 6.,
    y: 58.,
    w: 1428.,
    h: 810.,
};
fn geometry(l: &Layout) -> Geometry {
    l.geometry(BOUNDS, &tokens())
}
fn rect_of(l: &Layout, id: &str) -> Rect {
    let g = geometry(l);
    g.panels
        .iter()
        .find(|p| l.docks[p.dock].groups[p.group].tabs.iter().any(|t| t == id))
        .unwrap()
        .rect
}

#[test]
fn drop_targets_cover_header_group_viewer_splits_and_edges() {
    let l = Layout::preset("design");
    let g = geometry(&l);
    let t = tokens();
    let inspector = rect_of(&l, "inspector");
    // Header → join the tab group; right half of a 1-tab header appends.
    let p = l
        .drop_target(
            &g,
            BOUNDS,
            inspector.x + inspector.w * 0.9,
            inspector.y + 4.,
            &t,
        )
        .unwrap();
    assert_eq!(
        p.target,
        DropTarget::Tab {
            dock: 3,
            group: 0,
            index: 1
        }
    );
    // The group body lights up, per main-delta-ui §2.
    assert_eq!(
        p.rect,
        Rect {
            y: inspector.y + t.metrics.header,
            h: inspector.h - t.metrics.header,
            ..inspector
        }
    );
    // Body top/bottom 30% → split before/after with a half-height preview.
    let viewer = rect_of(&l, "viewer");
    let mid = viewer.x + viewer.w / 2.;
    let upper = l
        .drop_target(&g, BOUNDS, mid, viewer.y + viewer.h * 0.25, &t)
        .unwrap();
    assert_eq!(upper.target, DropTarget::Split { dock: 1, group: 0 });
    assert!(upper.rect.h < viewer.h / 2. && upper.rect.y == viewer.y);
    let lower = l
        .drop_target(&g, BOUNDS, mid, viewer.y + viewer.h * 0.75, &t)
        .unwrap();
    assert_eq!(lower.target, DropTarget::Split { dock: 1, group: 1 });
    assert_eq!(lower.rect.y + lower.rect.h, viewer.y + viewer.h);
    // The panel under the pointer wins (the original app); every dock of
    // this workspace stands, so no edge strip: just outside the left dock,
    // the panel goes into it. Far outside is nothing.
    let left = l
        .drop_target(&g, BOUNDS, BOUNDS.x - 5., 300., &t)
        .unwrap();
    assert!(matches!(left.target, DropTarget::Split { dock: 0, .. }), "{left:?}");
    assert!(l.drop_target(&g, BOUNDS, BOUNDS.x - 200., 300., &t).is_none());
    let mut bare = l.clone();
    bare.close_panel("timeline").unwrap();
    let g = bare.geometry(BOUNDS, &t);
    let bottom = bare
        .drop_target(&g, BOUNDS, mid, BOUNDS.y + BOUNDS.h + 4., &t)
        .unwrap();
    assert_eq!(bottom.target, DropTarget::Edge(Edge::Bottom));
}

#[test]
fn drag_to_new_edge_dock_creates_it_and_reopens_collapsed_docks() {
    let mut l = Layout::preset("review"); // center + right only
    assert!(!l.docks.iter().any(|d| d.id == "left"));
    l.move_panel_to("notes", DropTarget::Edge(Edge::Left))
        .unwrap();
    let left = l.docks.iter().find(|d| d.id == "left").unwrap();
    assert_eq!(left.groups[0].tabs, ["notes"]);
    assert_eq!(left.size, Some(DEFAULT_LEFT_FOR_TEST));
    // The emptied right dock disappears from geometry but the layout stays valid.
    l.validate().unwrap();
    let g = geometry(&l);
    assert!(g.panels.iter().all(|p| l.docks[p.dock].id != "right"));
    // Collapsed dock reopens with the dropped panel on top.
    let mut d = Layout::preset("design");
    d.docks
        .iter_mut()
        .find(|d| d.id == "right")
        .unwrap()
        .collapsed = true;
    d.move_panel_to("assets", DropTarget::Edge(Edge::Right))
        .unwrap();
    let right = d.docks.iter().find(|d| d.id == "right").unwrap();
    assert!(!right.collapsed);
    assert_eq!(right.groups[0].tabs, ["assets"]);
    assert_eq!(right.groups.len(), 4);
}
const DEFAULT_LEFT_FOR_TEST: f32 = pm_design::workspace::DEFAULT_LEFT;

#[test]
fn tab_drop_inserts_at_index_and_same_group_reorders() {
    let mut l = Layout::preset("design");
    l.move_panel_to(
        "fxbrowser",
        DropTarget::Tab {
            dock: 0,
            group: 0,
            index: 1,
        },
    )
    .unwrap();
    assert_eq!(
        l.docks[0].groups[0].tabs,
        ["assets", "fxbrowser", "layer-effects"]
    );
    assert_eq!(l.docks[0].groups[0].active(), "fxbrowser");
    // Properties, Easing and Agent remain after Effects moves.
    assert_eq!(l.docks[3].groups.len(), 3);
    // Same group: insertion slot semantics on both sides of the source.
    l.move_panel_to(
        "assets",
        DropTarget::Tab {
            dock: 0,
            group: 0,
            index: 3,
        },
    )
    .unwrap();
    assert_eq!(
        l.docks[0].groups[0].tabs,
        ["fxbrowser", "layer-effects", "assets"]
    );
    l.reorder_tab(0, 0, 2, 0).unwrap();
    assert_eq!(
        l.docks[0].groups[0].tabs,
        ["assets", "fxbrowser", "layer-effects"]
    );
    assert_eq!(l.docks[0].groups[0].active, 0);
}

#[test]
fn split_next_to_itself_is_a_no_op_and_bad_targets_are_atomic() {
    let mut l = Layout::preset("design");
    let before = l.clone();
    l.move_panel_to("viewer", DropTarget::Split { dock: 1, group: 0 })
        .unwrap();
    l.move_panel_to("viewer", DropTarget::Split { dock: 1, group: 1 })
        .unwrap();
    assert_eq!(l, before);
    assert!(
        l.move_panel_to(
            "assets",
            DropTarget::Tab {
                dock: 9,
                group: 0,
                index: 0
            }
        )
        .is_err()
    );
    assert!(
        l.move_panel_to("nope", DropTarget::Edge(Edge::Left))
            .is_err()
    );
    assert_eq!(l, before);
    // Splitting a tab out of a group creates a sibling group.
    l.move_panel_to("layer-effects", DropTarget::Split { dock: 0, group: 1 })
        .unwrap();
    assert_eq!(l.docks[0].groups.len(), 2);
    assert_eq!(l.docks[0].groups[1].tabs, ["layer-effects"]);
    l.validate().unwrap();
}

#[test]
fn close_and_show_panels_round_trip_to_their_home_dock() {
    let panels = Panels::default();
    let mut l = Layout::preset("design");
    assert!(l.close_panel("viewer").is_err());
    l.close_panel("timeline").unwrap();
    assert!(!l.open_panels().contains(&"timeline"));
    l.validate().unwrap();
    l.show_panel("timeline", &panels).unwrap();
    let bottom = l.docks.iter().find(|d| d.id == "bottom").unwrap();
    assert_eq!(bottom.groups[0].tabs, ["timeline"]);
    // A panel that is not in this workspace's preset goes to the right dock.
    l.show_panel("notes", &panels).unwrap();
    let right = l.docks.iter().find(|d| d.id == "right").unwrap();
    assert_eq!(right.groups[0].active(), "inspector", "Add preserves the existing area");
    assert_eq!(right.groups.last().unwrap().tabs, ["notes"], "Add creates a separate area");
    // Showing an open panel only activates it.
    let before = l.open_panels().len();
    l.show_panel("assets", &panels).unwrap();
    assert_eq!(l.open_panels().len(), before);
    assert!(l.show_panel("unknown", &panels).is_err());
    for id in PANELS {
        assert_ne!(panels.title(id), id, "{id} needs a title");
    }
}

#[test]
fn workspace_names_are_trimmed_and_bounded() {
    assert!(layout_name("  ").is_err());
    assert!(layout_name(&"x".repeat(LAYOUT_NAME_MAX + 1)).is_err());
    assert!(layout_name("Bad\nName").is_err());
    assert_eq!(layout_name("  Colour pass ").unwrap(), "Colour pass");
}

fn win(id: u64, tab: Option<u64>) -> WindowState {
    WindowState {
        id,
        frame: [100. * id as f64, 100., 1200., 800.],
        project: format!("p{id}"),
        workspace: "design".into(),
        tab_group: tab,
        tab_index: 0,
        pages: Vec::new(),
        fullscreen: false,
        maximized: false,
        name: None,
    }
}

#[test]
fn a_maximised_window_is_restored_so_and_an_older_session_still_opens() {
    let mut s = Session::default();
    s.upsert(win(1, None));
    let plain = serde_json::to_value(&s).unwrap();
    assert!(plain["windows"][0].get("maximized").is_none());
    assert!(!serde_json::from_value::<Session>(plain).unwrap().windows[0].maximized);
    s.upsert(WindowState { maximized: true, ..win(1, None) });
    let back: Session = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
    assert!(back.restore_plan(true)[0].maximized);
}

/// Tabs mode: a session comes back with its tab groups as they were, each
/// group's leader before its members (it must be open for them to join).
#[test]
fn tabs_mode_restores_tab_groups_leaders_first() {
    let mut s = Session::default();
    s.upsert(win(2, Some(1)));
    s.upsert(win(1, None));
    s.upsert(win(3, None));
    s.upsert(win(4, Some(1)));
    s.key = Some(4);
    let plan = s.restore_plan_tabs(true);
    let ids: Vec<u64> = plan.iter().map(|w| w.id).collect();
    assert_eq!(ids.len(), 4);
    let at = |id| ids.iter().position(|i| *i == id).unwrap();
    assert!(at(1) < at(2) && at(1) < at(4), "{ids:?}");
    assert_eq!(plan[at(2)].tab_group, Some(1));
    assert_eq!(plan[at(4)].tab_group, Some(1));
    assert_eq!(plan[at(3)].tab_group, None);
    // "Close windows when quitting": the key window with its tabs.
    let one = s.restore_plan_tabs(false);
    assert_eq!(one.iter().map(|w| w.id).collect::<Vec<_>>(), [1, 2, 4]);
    let mut lone = s.clone();
    lone.key = Some(3);
    let one = lone.restore_plan_tabs(false);
    assert_eq!((one.len(), one[0].id, one[0].tab_group), (1, 3, None));
}

#[test]
fn session_restores_one_window_per_tab_group_and_respects_close_windows_on_quit() {
    let mut s = Session::default();
    s.upsert(win(1, None));
    s.upsert(win(2, Some(1)));
    s.upsert(win(3, None));
    s.upsert(win(4, Some(1)));
    s.key = Some(3);
    assert_eq!(s.next_id(), 5);
    // One project per window: a session saved with window tabs (an earlier
    // version) reopens one window per tab group, untabbed, showing the
    // group's first project when the key window was elsewhere ...
    let all = s.restore_plan(true);
    assert_eq!(all.iter().map(|w| w.id).collect::<Vec<_>>(), [1, 3]);
    assert!(all.iter().all(|w| w.tab_group.is_none()));
    // ... and the project that was in front when the key window was a tab.
    let mut front = s.clone();
    front.key = Some(4);
    let plan = front.restore_plan(true);
    assert_eq!(plan.iter().map(|w| w.project.as_str()).collect::<Vec<_>>(), ["p4", "p3"]);
    assert!(plan.iter().all(|w| w.tab_group.is_none()));
    // "Close windows when quitting": only the key window, untabbed.
    let one = s.restore_plan(false);
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].id, 3);
    // Closing a tab-group leader promotes the next member.
    s.remove(1);
    assert_eq!(
        s.windows.iter().find(|w| w.id == 2).unwrap().tab_group,
        None
    );
    assert_eq!(
        s.windows.iter().find(|w| w.id == 4).unwrap().tab_group,
        Some(2)
    );
    // Upsert replaces in place.
    let mut moved = win(3, None);
    moved.workspace = "edit".into();
    s.upsert(moved);
    assert_eq!(s.windows.len(), 3);
    assert_eq!(s.windows[1].workspace, "edit");
    let path = std::env::temp_dir().join(format!("pm-shell2-session-{}.json", std::process::id()));
    s.save(&path).unwrap();
    assert_eq!(Session::load(&path).unwrap(), s);
    std::fs::write(&path, br#"{"version":2,"windows":[]}"#).unwrap();
    assert!(
        Session::load(&path).is_err(),
        "newer sessions are not overwritten"
    );
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn restored_frames_are_sane_and_on_screen() {
    assert_eq!(
        sane_frame([0., 0., 10., 10.]),
        [0., 0., MIN_FRAME[0], MIN_FRAME[1]]
    );
    assert_eq!(
        sane_frame([f64::NAN, 0., 900., 900.]),
        [0., 0., MIN_FRAME[0], MIN_FRAME[1]]
    );
    let screens = [[0., 0., 1512., 945.], [1512., 0., 2560., 1415.]];
    // Off every screen → first screen, kept whole.
    assert_eq!(
        constrain_to_screens([9000., 9000., 800., 600.], &screens),
        [712., 345., 800., 600.]
    );
    // Mostly on the second screen → pulled fully onto it.
    assert_eq!(
        constrain_to_screens([3900., 100., 400., 300.], &screens),
        [3672., 100., 400., 300.]
    );
    // Larger than its screen → shrunk to fit.
    assert_eq!(
        constrain_to_screens([0., 0., 3000., 3000.], &screens[..1]),
        [0., 0., 1512., 945.]
    );
    // A dangling tab-group reference is dropped instead of failing restore.
    let mut s = Session::default();
    s.upsert(win(7, Some(99)));
    assert_eq!(s.restore_plan(true)[0].tab_group, None);
}

#[test]
fn display_only_menu_items_carry_the_old_apps_registry_shortcuts() {
    use pm_shell::{keyboard::shipped, keymap, menu};
    // The shipped registry, and the default preset's keys over it (what the menus read).
    let registry = [shipped(), keymap::current()].concat();
    let mut items: Vec<menu::Item> = menu::menus()
        .into_iter()
        .filter(|(title, _)| menu::DISPLAY_ONLY.contains(title))
        .flat_map(|(_, i)| i)
        // A submenu's parent row (Layer ▸ Add 3D Layer) has no chord of its own.
        .filter(|i| !i.label.is_empty() && !menu::SUBMENUS.contains(&i.command.as_str()))
        .collect();
    items.extend(menu::tools());
    assert!(items.len() > 40);
    for i in &items {
        assert!(
            registry.iter().any(|b| b.command == i.command
                && (b.chord == i.chord && b.args == i.args
                    // A keyless row of a bound command (Layer ▸ Fill Frame beside ⌥⌘F's Fit to Frame).
                    || i.chord.is_empty() && b.command == "frameLayers"))
                // A keyless row of a command the default keys leave unbound
                // (Move Clip Up a Track: ⌥↑ in the Premiere and Resolve presets).
                || i.chord.is_empty() && !registry.iter().any(|b| b.command == i.command),
            "{} ({}) is not a W1 binding",
            i.label,
            i.chord
        );
    }
    // The registry is portable. Show a row for each tool available here.
    for b in registry.iter().filter(|b| b.command.starts_with("tool")) {
        assert_eq!(
            items.iter().any(|i| i.command == b.command),
            menu::is_here(&b.command),
            "{}",
            b.command
        );
    }
    // New real key equivalents outside display-only menus are also W1 chords.
    let all: Vec<_> = menu::menus().into_iter().flat_map(|(_, i)| i).collect();
    for (command, chord) in [
        ("projects", "cmd+p"),
        ("deselect", "cmd+shift+a"),
        ("palette", "cmd+k"),
        ("agent", "cmd+shift+k"),
    ] {
        assert!(
            registry
                .iter()
                .any(|b| b.command == command && b.chord == chord)
        );
        let item = all.iter().find(|i| i.command == command);
        assert_eq!(item.is_some(), menu::is_here(command), "{command}");
        if let Some(item) = item {
            assert_eq!(menu::accelerator(&item.chord), menu::accelerator(chord));
        }
    }
    // Workspace and panel menus exist (HIG placement), and v1's tab items
    // (for Open Projects In: Tabs). The system's own tab bar stays
    // hidden behind the toolbar's tabs: no Show Tab Bar.
    for c in ["newTab", "mergeAllWindows", "nextTab", "moveTabToNewWindow", "panels", "workspaces"] {
        assert!(all.iter().any(|i| i.command == c), "{c}");
    }
    assert!(all.iter().all(|i| i.command != "toggleTabBar:"));
}

#[test]
fn accelerators_map_special_keys_and_render_glyphs() {
    use pm_shell::menu::{accelerator, glyphs};
    assert_eq!(
        accelerator("Command+Shift+H"),
        ("h".into(), (1 << 20) | (1 << 17))
    );
    assert_eq!(accelerator("cmd+shift+h"), accelerator("Command+Shift+H"));
    assert_eq!(accelerator("space").0, " ");
    assert_eq!(accelerator("home").0, "\u{F729}");
    assert_eq!(accelerator("f9").0, "\u{F70C}");
    assert_eq!(
        accelerator("cmd+shift++"),
        ("+".into(), (1 << 20) | (1 << 17))
    );
    assert_eq!(accelerator("backspace").0, "\u{8}");
    #[cfg(target_os = "macos")]
    {
        assert_eq!(glyphs("cmd+shift+k"), "⇧⌘K");
        assert_eq!(glyphs("Control+Shift+Tab"), "⌃⇧⇥");
        assert_eq!(glyphs("shift+f3"), "⇧F3");
        assert_eq!(glyphs("alt+["), "⌥[");
        assert_eq!(glyphs("pageup"), "⇞");
    }
    #[cfg(not(target_os = "macos"))]
    {
        assert_eq!(glyphs("cmd+shift+k"), "Ctrl+Shift+K");
        assert_eq!(glyphs("Control+Shift+Tab"), "Ctrl+Shift+Tab");
        assert_eq!(glyphs("shift+f3"), "Shift+F3");
        assert_eq!(glyphs("alt+["), "Alt+[");
        assert_eq!(glyphs("pageup"), "Page Up");
    }
    assert_eq!(glyphs("space"), "Space");
    assert_eq!(glyphs(""), "");
}

#[test]
fn palette_ranks_prefix_word_substring_then_subsequence() {
    use pm_shell::transient::{Choice, Picker, rank};
    let c = |l: &str, cmd: &str| Choice {
        label: l.into(),
        command: cmd.into(),
        ..Default::default()
    };
    let mut p = Picker {
        open: true,
        choices: vec![
            c("Go to Start", "gotoStart"),
            c("Show in Workspace: Timeline", "panel:show:timeline"),
            c("Timeline", "x"),
            c("New Composition…", "newComposition"),
        ],
        ..Default::default()
    };
    p.search("time".into());
    assert_eq!(p.filtered(), [2, 1]);
    p.search("gtst".into());
    assert_eq!(p.filtered(), [0]);
    p.search("newcomp".into());
    assert_eq!(p.filtered(), [3], "command ids match literally");
    p.search(String::new());
    assert_eq!(p.filtered(), [0, 1, 2, 3]);
    assert_eq!(rank("Timeline", "line"), Some(2));
    assert_eq!(rank("Save Layout…", "lay"), Some(1));
    assert_eq!(rank("Zoom", "q"), None);
}

/// The project name's menu in the bar: every project job, Recent by name
/// only (the project shown left out, five at most), Close Project last.
#[test]
fn the_project_menu_holds_every_project_job_and_names_recent_projects() {
    let recent: Vec<(String, String)> = (0..8)
        .map(|i| (format!("id{i}"), format!("Film {i}")))
        .collect();
    let entries = pm_shell::project_menu_entries("Film 1", &recent);
    let labels: Vec<&str> = entries.iter().map(|e| e.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "Home", "Open…", "New Project", "New Window", "", "Recent", "Film 0", "Film 2",
            "Film 3", "Film 4", "Film 5", "", "Rename Project…",
            if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in Folder" },
            "Project History…", "", "Close Project",
        ]
    );
    assert!(!entries[5].enabled, "Recent is a heading");
    assert_eq!(entries[7].command, "openRecentProject:id2");
    assert_eq!(entries.last().unwrap().command, "closeProject");
    // No recent projects: no Recent heading.
    let bare = pm_shell::project_menu_entries("Film", &[]);
    assert!(bare.iter().all(|e| e.label != "Recent"));
}
