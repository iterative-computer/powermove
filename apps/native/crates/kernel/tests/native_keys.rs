//! Profile keys only the native app writes (Settings › Shortcuts' keymap,
//! Settings › General › Open Projects In, Settings › Privacy's sharing
//! switch): accepted as settings, kept in the
//! store, read back on the next launch.
use crate::common;
use pm_kernel::library::{NATIVE_KEYS, StoreKey, parse_key};
use pm_kernel::persistence::{DiskFormat, LibraryWriter};
use pm_kernel::state::{StateOp, StateSnapshot, StateTransaction, is_setting};
use pm_model::json::parse;

#[test]
fn the_keymap_is_a_setting_that_is_stored_and_read_back() {
    assert_eq!(
        NATIVE_KEYS,
        [
            "keymap",
            "studioExtensions",
            "openProjectsIn",
            "shareUsageData",
            "homeAeroliteOfferDismissed",
            "communityStarred",
            "starNudge",
            "autoDownloadUpdates",
            "timelineSnapping",
            "modelPartOrganizer",
            "themeRequests",
            "projectArchive",
            "agentUserMcpServers",
            "projectsWorkspace",
        ]
    );
    assert!(is_setting("agentUserMcpServers"));
    assert!(is_setting("projectsWorkspace"));
    assert!(!is_setting("projectArchive"));
    assert!(is_setting("themeRequests"));
    assert!(is_setting("timelineSnapping"));
    assert!(is_setting("autoDownloadUpdates"));
    assert!(is_setting("communityStarred"));
    assert!(is_setting("starNudge"));
    assert!(is_setting("shareUsageData"));
    assert!(is_setting("homeAeroliteOfferDismissed"));
    assert!(is_setting("keymap"));
    assert!(is_setting("studioExtensions"));
    assert_eq!(parse_key("keymap"), Some(StoreKey::Static("keymap".into())));
    let keymap = parse(
        r#"{"preset":"premiere-pro","bindings":[{"command":"extendEdit","args":[],"keys":["e"]}]}"#,
    )
    .unwrap();
    let (next, _) = StateSnapshot::seeded()
        .stage(StateTransaction {
            ops: vec![StateOp::Setting {
                key: "keymap".into(),
                value: Some(keymap.clone()),
            }],
            ..Default::default()
        })
        .expect("a keymap is a setting");
    assert_eq!(next.settings.get("keymap"), Some(&keymap));
    let dir = common::TempDir::new("native-keys");
    let writer = LibraryWriter::open(&dir.0, DiskFormat::V1_2, None).unwrap();
    writer.set("keymap", keymap.clone()).unwrap();
    writer.flush().unwrap();
    assert!(dir.path("store/keymap.json").exists());
    let loaded = StateSnapshot::load(writer.store()).unwrap();
    assert_eq!(loaded.settings.get("keymap"), Some(&keymap));
}

#[test]
fn how_projects_open_is_a_setting_that_is_stored_and_read_back() {
    assert!(is_setting("openProjectsIn"));
    let windows = parse(r#""windows""#).unwrap();
    let (next, _) = StateSnapshot::seeded()
        .stage(StateTransaction {
            ops: vec![StateOp::Setting {
                key: "openProjectsIn".into(),
                value: Some(windows.clone()),
            }],
            ..Default::default()
        })
        .expect("Open Projects In is a setting");
    assert_eq!(next.settings.get("openProjectsIn"), Some(&windows));
    let dir = common::TempDir::new("native-keys-open");
    let writer = LibraryWriter::open(&dir.0, DiskFormat::V1_2, None).unwrap();
    writer.set("openProjectsIn", windows.clone()).unwrap();
    writer.flush().unwrap();
    let loaded = StateSnapshot::load(writer.store()).unwrap();
    assert_eq!(loaded.settings.get("openProjectsIn"), Some(&windows));
}
