//! The Project Library under real input events, over a real kernel and library.
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use pm_design::{Accessibility, Scheme};
use pm_kernel::{KernelActor, KernelConfig, persistence::DiskFormat, session::ShellCall};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

fn value(text: &str) -> pm_model::json::Value {
    pm_model::json::parse(text).unwrap()
}
struct Fixture {
    actor: KernelActor,
    _temp: tempfile::TempDir,
    profile: PathBuf,
}
/// Two library projects, written the way the kernel writes them.
fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().canonicalize().unwrap();
    {
        let writer =
            pm_kernel::persistence::LibraryWriter::open(&profile, DiskFormat::V1_2, None).unwrap();
        for (id, name) in [("first", "First Film"), ("second", "Second Film")] {
            let project = format!(
                r##"{{"id":"{id}","name":"{name}","compId":"c","compName":"Main","comps":{{}},"w":1920,"h":1080,"fps":30,"dur":2,"work":[0,2],"bg":"#000000","assets":{{}},"layers":[],"params":{{}},"markers":[]}}"##
            );
            writer
                .save_project(
                    id,
                    value(&project),
                    value(r#"{"version":1,"paths":"composition","index":-1,"entries":[]}"#),
                    value("{}"),
                    value("{}"),
                )
                .unwrap();
        }
    }
    let actor = KernelActor::spawn(KernelConfig::default());
    actor
        .handle()
        .shell(ShellCall::AttachLibrary {
            profile: profile.clone(),
            format: DiskFormat::V1_2,
            electron_profile: None,
        })
        .wait()
        .unwrap()
        .unwrap();
    Fixture {
        actor,
        _temp: temp,
        profile,
    }
}
type Log = Rc<RefCell<Vec<String>>>;
fn open<'a>(
    cx: &'a mut TestAppContext,
    fixture: &Fixture,
) -> (Entity<ProjectLibrary>, &'a mut VisualTestContext, Log) {
    let log: Log = Rc::default();
    let sink: Sink = {
        let log = log.clone();
        Rc::new(move |outbound, _| {
            log.borrow_mut().push(match outbound {
                Outbound::Opened { name, .. } => format!("opened {name}"),
                Outbound::FocusProject(id) => format!("focus {id}"),
                Outbound::HideHome => "hide home".into(),
                Outbound::Command(name) => format!("command {name}"),
                Outbound::Opening { name, .. } => format!("ghost {name}"),
                Outbound::OpenEnded => "ghost ended".into(),
                Outbound::OpenShared(id) => format!("open shared {id}"),
                Outbound::Share(id) => format!("share {id}"),
            })
        })
    };
    let (port, rx) = ProjectLibrary::port(fixture.actor.handle(), fixture.profile.clone()).unwrap();
    let tokens = Tokens::new(Scheme::Light, Accessibility::default());
    let kernel = fixture.actor.handle();
    let (view, cx) = cx.add_window_view(move |_, cx| {
        ProjectLibrary::new(port, rx, tokens, sink, None, kernel, cx)
    });
    cx.update(|window, cx| {
        let focus = view.read(cx).focus.clone();
        window.focus(&focus, cx);
    });
    view.update(cx, |v, cx| {
        let mut query = v.controller.query.clone();
        query.section = Section::All;
        v.controller.set_query(query).unwrap();
        v.pump(cx);
    });
    settle(&view, cx, |v| !v.controller.rows.is_empty());
    (view, cx, log)
}
/// Waits on the worker for real; the test scheduler can't see its thread.
fn settle(
    view: &Entity<ProjectLibrary>,
    cx: &mut VisualTestContext,
    done: impl Fn(&ProjectLibrary) -> bool,
) {
    let start = Instant::now();
    loop {
        view.update(cx, |v, cx| v.pump(cx));
        cx.run_until_parked();
        if view.read_with(cx, |v, _| done(v)) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "library never settled"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn names(view: &Entity<ProjectLibrary>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| {
        v.controller.rows.iter().map(|r| r.name.clone()).collect()
    })
}

#[::core::prelude::v1::test]
fn home_opens_where_the_person_left_it() {
    let fixture = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx, _) = open(&mut cx, &fixture);
    let there = Place::In("00000000-0000-4000-8000-000000000002".into());
    view.update(cx, |v, cx| v.set_place(there.clone(), cx));
    // The next launch reads it from the profile.
    let start = Instant::now();
    let kept = || {
        let state = fixture.actor.handle().state();
        state.settings.get(HOME_PLACE).and_then(pm_model::Value::as_str).map(Place::from_key)
    };
    while kept().as_ref() != Some(&there) {
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", kept());
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What comes in while Notices is what the person looks at is read, like what
/// was there when they opened it; what comes in later is counted.
#[::core::prelude::v1::test]
fn notices_that_come_in_while_they_are_shown_are_read() {
    use crate::collab::{self, fake::Fake};
    let fixture = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx, _) = open(&mut cx, &fixture);
    let fake = Arc::new(Fake::studio());
    fake.set("notices", 51, "readAt", json!("2026-12-24T10:00:00.000Z"));
    let cloud = pm_cloud_client::Cloud::new(fake.clone());
    let counts = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| collab::lists(cx).map_or(usize::MAX, collab::Lists::waiting))
    };
    // Every look tells this Home, as it does every window's.
    let until = |cx: &mut VisualTestContext, shown: bool, notices: usize, count: usize| {
        let start = Instant::now();
        loop {
            view.update(cx, |v, cx| v.workspaces_changed(shown, cx));
            cx.run_until_parked();
            let there = cx.update(|_, cx| collab::lists(cx).map_or(0, |lists| lists.notices.len()));
            if there == notices && counts(cx) == count {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "{there} notices, {} counted", counts(cx));
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    cx.update(|window, cx| {
        window.activate();
        collab::signed_in_to(cloud, cx);
        collab::refresh(cx);
    });
    // The open invite.
    until(cx, true, 3, 1);
    // Known only once Notices is open.
    fake.tell(81, "signed_in");
    view.update(cx, |v, cx| v.show_notices(cx));
    until(cx, true, 4, 1);
    fake.tell(82, "member_joined");
    cx.update(|_, cx| collab::refresh(cx));
    until(cx, true, 5, 1);
    // A project stands in front of Home.
    fake.tell(83, "member_joined");
    cx.update(|_, cx| collab::refresh(cx));
    until(cx, false, 6, 2);
    until(cx, true, 6, 1);
    // One this version has no words for isn't in the list, so nor in the count.
    fake.tell(84, "something_new");
    cx.update(|_, cx| collab::refresh(cx));
    until(cx, false, 7, 1);
}

/// A project that isn't on this Mac shows the picture that was sent with it.
#[::core::prelude::v1::test]
fn a_project_only_the_cloud_has_shows_its_picture() {
    use crate::collab::{self, fake::{Fake, id}};
    let fixture = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx, _) = open(&mut cx, &fixture);
    let fake = Arc::new(Fake::studio());
    fake.set("projects", 21, "picture", json!(id(91)));
    let dir = fixture.profile.join("caches").join("thumbnails");
    std::fs::create_dir_all(&dir).unwrap();
    let mut jpeg = std::io::Cursor::new(vec![]);
    image::RgbImage::from_fn(90, 160, |x, _| image::Rgb([x as u8; 3])).write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
    std::fs::write(dir.join(format!("cloud-{}-{}.jpg", id(21), id(91))), jpeg.into_inner()).unwrap();
    cx.update(|_, cx| {
        collab::signed_in_to(pm_cloud_client::Cloud::new(fake.clone()), cx);
        collab::refresh(cx);
    });
    view.update(cx, |v, cx| {
        v.show_posters(ThumbnailSource { dir, profile: fixture.profile.clone(), factory: None, published: None, renderer: None });
        v.set_place(Place::In(id(2)), cx);
    });
    let row = |v: &ProjectLibrary, n: u32| {
        v.controller.rows.iter().find(|row| crate::library_surface::places::absent(&row.id) == Some(&*id(n))).cloned()
    };
    let start = Instant::now();
    loop {
        view.update(cx, |v, cx| {
            v.workspaces_changed(true, cx);
            v.pump(cx);
        });
        cx.run_until_parked();
        let shown = view.update(cx, |v, cx| {
            let row = row(v, 21)?;
            v.thumbnail(&row, cx).and_then(|_| v.shape_of(&row))
        });
        if let Some(shape) = shown {
            assert_eq!(shape, (90, 160));
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "the picture never came");
        std::thread::sleep(Duration::from_millis(5));
    }
    // One nobody sent a picture of keeps its cloud.
    assert!(view.update(cx, |v, cx| { let row = row(v, 22).unwrap(); v.thumbnail(&row, cx) }).is_none());
}

#[::core::prelude::v1::test]
fn lists_the_library_filters_by_search_and_escape_clears_then_leaves() {
    let fixture = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx, log) = open(&mut cx, &fixture);
    assert_eq!(names(&view, cx).len(), 2);
    // The search field is AppKit's; what it reports drives the same query.
    view.update(cx, |v, cx| v.set_text("sec".into(), cx));
    settle(&view, cx, |v| v.controller.rows.len() == 1);
    assert_eq!(names(&view, cx), ["Second Film"]);
    cx.simulate_keystrokes("escape");
    settle(&view, cx, |v| v.controller.rows.len() == 2);
    assert!(log.borrow().is_empty());
    // With no search, Escape goes back to the project behind Home (v1).
    cx.simulate_keystrokes("escape");
    assert_eq!(*log.borrow(), ["hide home"]);
}
/// The header's two buttons: a test's window holds none of AppKit's, so the
/// Mac shows its quiet icons there.
const OPEN: &str = if cfg!(target_os = "macos") { "home-open" } else { "home.open" };
const NEW: &str = if cfg!(target_os = "macos") { "home-new" } else { "home.header" };
#[::core::prelude::v1::test]
fn header_buttons_run_the_window_commands_and_sort_reorders() {
    let fixture = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx, log) = open(&mut cx, &fixture);
    for (id, command) in [
        (OPEN, "command open"),
        (NEW, "command newProject"),
        ("home-store", "command store"),
        ("home-account", "command cloudSignIn"),
    ] {
        if !pm_shell::menu::is_here(command.trim_start_matches("command ")) {
            assert!(cx.debug_bounds(id).is_none());
            continue;
        }
        let bounds = cx.debug_bounds(id).expect("control on screen");
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(log.borrow().last().map(String::as_str), Some(command));
    }
    let by_name = |v: &ProjectLibrary| {
        let names: Vec<_> = v.controller.rows.iter().map(|r| r.name.clone()).collect();
        let mut sorted = names.clone();
        sorted.sort();
        names.len() == 2 && names == sorted
    };
    view.update(cx, |v, cx| v.set_sort(Sort::Name, cx));
    settle(&view, cx, by_name);
    assert_eq!(names(&view, cx), ["First Film", "Second Film"]);
    // The choice is v1's `projectsSort`, written through the kernel.
    let start = Instant::now();
    while fixture.actor.handle().state().settings.get("projectsSort")
        != Some(&pm_model::Value::String("name".into()))
    {
        assert!(start.elapsed() < Duration::from_secs(10), "never stored");
        std::thread::sleep(Duration::from_millis(5));
    }
}
/// Home's button menus are the system's (NSMenu): none is drawn in the
/// window, a press elsewhere goes where it lands, and the account menu's
/// items run their commands (its separator runs nothing).
#[::core::prelude::v1::test]
fn home_menus_are_system_menus_whose_items_run_their_commands() {
    let fixture = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx, log) = open(&mut cx, &fixture);
    let sort = cx.debug_bounds("home-sort").unwrap().center();
    let open = cx.debug_bounds(OPEN).unwrap().center();
    let modifiers = Modifiers::none();
    cx.simulate_click(sort, modifiers);
    cx.run_until_parked();
    // No AppKit window here: the system menu closed unchosen.
    assert!(view.read_with(cx, |v, _| v.menu.is_none()));
    let sorts = crate::v4_native::last_menu();
    assert_eq!(
        sorts.iter().filter(|(_, checked)| *checked).count(),
        1,
        "{sorts:?}"
    );
    assert!(cx.debug_bounds("home-menu").is_none());
    cx.simulate_click(open, modifiers);
    assert_eq!(*log.borrow(), ["command open"]);
    log.borrow_mut().clear();
    for index in 0..4 {
        view.update(cx, |v, cx| v.choose(super::Menu::Account, index, cx));
    }
    assert_eq!(
        *log.borrow(),
        ["command store", "command settings", "command cloudSignOut"]
    );
}
/// One nobody shared can be shared from its card: it opens, and its window
/// asks. Signed out there is nowhere to share it.
#[::core::prelude::v1::test]
fn a_project_only_on_this_mac_is_shared_from_its_card() {
    let fixture = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx, log) = open(&mut cx, &fixture);
    let shares = |v: &ProjectLibrary, cloud: Option<&str>| {
        let mut row = v.controller.rows.iter().find(|r| r.id == "first").unwrap().clone();
        row.kept.cloud = cloud.map(Into::into);
        [false, true].map(|brief| {
            let (options, chosen) = v.row_options(&row, brief);
            let said = options.iter().filter(|o| o["label"] == "Share…").count();
            (said, chosen.contains(&Some(RowChoice::Share)))
        })
    };
    view.update(cx, |v, _| {
        assert_eq!(shares(v, None), [(0, false); 2]);
        let workspaces = vec![("own".into(), "Mine".into())];
        v.controller.query.scope = Some(Arc::new(crate::library_surface::places::Scope { workspaces, ..Default::default() }));
        assert_eq!(shares(v, None), [(1, true); 2]);
        // Who has one that is shared, instead.
        assert_eq!(shares(v, Some("c1")), [(1, false); 2]);
        // And its owner can move it, here or not.
        use crate::library_surface::places::{Place, Scope, Shared};
        let one = Shared {
            id: "c1".into(), name: "Film".into(), place: Place::In("own".into()), workspace: "Mine".into(),
            owner: true, updated_ms: 0, deleted_ms: None, picture: None,
        };
        let workspaces = vec![("own".into(), "Mine".into()), ("studio".into(), "Studio".into())];
        let scope = Scope { place: Place::In("own".into()), workspaces, shared: vec![one], ..Default::default() };
        v.controller.query.scope = Some(Arc::new(scope.clone()));
        let mut here = v.controller.rows.iter().find(|r| r.id == "first").unwrap().clone();
        here.kept.cloud = Some("c1".into());
        let there = scope.rows(&Default::default()).remove(0);
        for (row, brief) in [(&here, false), (&here, true), (&there, false), (&there, true)] {
            let (options, chosen) = v.row_options(row, brief);
            assert!(chosen.contains(&Some(RowChoice::Move("studio".into()))) && !chosen.contains(&Some(RowChoice::Move("own".into()))));
            // The menu's rows and what they do go together, children included.
            let moves = chosen.iter().position(|c| *c == Some(RowChoice::Move("studio".into()))).unwrap();
            assert_eq!(crate::v4_native::menu_item(&options, moves).unwrap()["label"], "Studio");
        }
    });
    cx.update(|_, cx| crate::sharing::init(cx));
    view.update(cx, |v, cx| v.do_with("first", RowChoice::Share, cx));
    let start = Instant::now();
    while !log.borrow().iter().any(|l| l.starts_with("opened")) {
        view.update(cx, |v, cx| v.pump(cx));
        cx.run_until_parked();
        assert!(start.elapsed() < Duration::from_secs(10), "never opened");
        std::thread::sleep(Duration::from_millis(5));
    }
}
#[::core::prelude::v1::test]
fn newer_work_in_the_original_app_is_one_line_that_offers_to_bring_it_in() {
    let fixture = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx, log) = open(&mut cx, &fixture);
    assert!(cx.debug_bounds("home-recent-work").is_none());
    crate::recent_work::set_newer(true);
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let bounds = cx.debug_bounds("home-recent-work").expect("the line shows");
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
    crate::recent_work::set_newer(false);
    assert_eq!(
        log.borrow().last().map(String::as_str),
        Some("command bringInRecentWork")
    );
}
#[::core::prelude::v1::test]
fn a_click_selects_and_return_opens_through_the_kernel() {
    let fixture = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx, log) = open(&mut cx, &fixture);
    let row = view.read_with(cx, |v, _| {
        v.controller
            .rows
            .iter()
            .position(|r| r.id == "first")
            .unwrap()
    });
    assert!(row < 2);
    let bounds = cx.debug_bounds("project-first").expect("row on screen");
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |v, _| v.controller.selected.clone())
            .as_deref(),
        Some("first")
    );
    cx.simulate_keystrokes("enter");
    // Ghost loading: the window hears of the open at once, before the
    // project has been read.
    view.update(cx, |v, cx| v.pump(cx));
    assert_eq!(
        log.borrow().first().map(String::as_str),
        Some("ghost First Film")
    );
    assert!(!log.borrow().iter().any(|l| l.starts_with("opened")));
    let start = Instant::now();
    while !log.borrow().iter().any(|l| l.starts_with("opened")) {
        view.update(cx, |v, cx| v.pump(cx));
        cx.run_until_parked();
        assert!(start.elapsed() < Duration::from_secs(10), "never opened");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        *log.borrow(),
        ["ghost First Film", "ghost ended", "opened First Film"]
    );
    log.borrow_mut().clear();
    assert!(fixture.actor.handle().published("first").is_some());
    // Opening it again, from this or another window's list, brings forward the
    // window that shows it: no second open, no alert.
    cx.simulate_keystrokes("enter");
    let start = Instant::now();
    while !log.borrow().iter().any(|l| l.starts_with("focus")) {
        view.update(cx, |v, cx| v.pump(cx));
        cx.run_until_parked();
        assert!(start.elapsed() < Duration::from_secs(10), "never answered");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(log.borrow().iter().any(|l| l == "focus first"));
}
#[::core::prelude::v1::test]
fn sections_switch_and_an_empty_trash_says_so() {
    let fixture = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx, _) = open(&mut cx, &fixture);
    let bounds = cx.debug_bounds("home-trash").expect("section on screen");
    cx.simulate_click(bounds.center(), Modifiers::default());
    settle(&view, cx, |v| v.controller.rows.is_empty());
    assert!(view.read_with(cx, |v, _| matches!(
        v.controller.content(),
        Content::Empty(_)
    )));
}

#[::core::prelude::v1::test]
fn a_window_without_a_project_uses_the_shipped_defaults() {
    use crate::library_surface::form::NewProjectForm;
    let form = NewProjectForm::new(
        String::new(),
        current_format(None).as_ref(),
        &default_format(),
        &[],
    );
    assert_eq!(
        (form.width.as_str(), form.height.as_str(), form.fps.as_str()),
        ("1920", "1080", "30")
    );
    assert_eq!(form.background, "#09090A");
    assert_eq!(form.preset, Some(1));
}

#[::core::prelude::v1::test]
fn create_opens_a_library_project_with_the_forms_format_and_saves_it() {
    use crate::library_surface::{
        controller::{Command, Outcome},
        form::NewProjectForm,
        kernel::KernelLibrary,
    };
    use pm_kernel::session::ShellReply;
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().canonicalize().unwrap();
    let actor = KernelActor::spawn(KernelConfig {
        journal_root: Some(profile.join("journals")),
        ..Default::default()
    });
    actor
        .handle()
        .shell(ShellCall::AttachLibrary {
            profile: profile.clone(),
            format: DiskFormat::V1_2,
            electron_profile: None,
        })
        .wait()
        .unwrap()
        .unwrap();
    let current = Format {
        width: 1080,
        height: 1920,
        fps: 24.,
        duration: 5.,
        background: "#112233".into(),
    };
    let mut form = NewProjectForm::new(
        String::new(),
        Some(&current),
        &default_format(),
        &["Untitled".into()],
    );
    assert_eq!(form.name, "Untitled 2", "names stay unique");
    form.choose_preset(Some(1)).unwrap();
    let mut service = KernelLibrary {
        kernel: actor.handle(),
        profile: profile.clone(),
    };
    let Outcome::Opened(ShellReply::Opened { session, .. }) = service
        .execute(Command::Create(form.values().unwrap()))
        .unwrap()
    else {
        panic!("a new project opens without recovery");
    };
    let published = actor.handle().published(&session.project).unwrap();
    assert_eq!(
        current_format(Some(&published)),
        Some(Format {
            width: 1920,
            height: 1080,
            fps: 24.,
            duration: 5.,
            background: "#112233".into(),
        }),
        "the next New Project starts from this one"
    );
    let root = published.snapshot.root().unwrap();
    assert_eq!(
        root.get("name").and_then(crate::node_string),
        Some("Untitled 2")
    );
    actor
        .handle()
        .shell(ShellCall::Save(session.clone()))
        .wait()
        .unwrap()
        .unwrap();
    actor.shutdown();
    assert!(
        pm_kernel::LibraryStore::open(&profile)
            .load(&session.project)
            .unwrap()
            .is_some(),
        "the new project is in the library"
    );
}

/// Headless pictures of Home with and without the newer-work line. Run on
/// demand: `PM_WELCOME_CAPTURE=<dir> cargo test -p pm-native-app capture_home_recent_work -- --ignored`
#[cfg(target_os = "macos")]
#[::core::prelude::v1::test]
#[ignore = "writes PNGs; set PM_WELCOME_CAPTURE"]
fn capture_home_recent_work() {
    use gpui::{HeadlessAppContext, px, size};
    let dir = std::env::var("PM_WELCOME_CAPTURE").unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    for (name, newer) in [
        ("home-without-line", false),
        ("after-home-newer-work-line", true),
    ] {
        objc2::rc::autoreleasepool(|_| {
            let fixture = fixture();
            crate::recent_work::set_newer(newer);
            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(
                    gpui_parley::ParleyTextSystem::new(gpui_parley::SystemFonts::Load)
                        .with_automatic_optical_sizing(),
                ),
                Arc::new(()),
                || {
                    Some(Box::new(
                        gpui_apple::metal_renderer::MetalHeadlessRenderer::new(),
                    ))
                },
            );
            let (port, rx) =
                ProjectLibrary::port(fixture.actor.handle(), fixture.profile.clone()).unwrap();
            let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
            let kernel = fixture.actor.handle();
            let sink: Sink = Rc::new(|_, _| {});
            let fill = tokens.colors.window;
            let window = cx
                .open_window(size(px(1100.), px(640.)), move |_, cx| {
                    let view =
                        cx.new(|cx| ProjectLibrary::new(port, rx, tokens, sink, None, kernel, cx));
                    cx.new(|_| Backed { view, fill })
                })
                .unwrap();
            let library = window
                .update(&mut cx, |root, _, _| root.view.clone())
                .unwrap();
            library.update(&mut cx, |v, cx| {
                let mut query = v.controller.query.clone();
                query.section = Section::All;
                v.controller.set_query(query).unwrap();
            });
            for _ in 0..60 {
                library.update(&mut cx, |v, cx| v.pump(cx));
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(20));
            }
            let image = cx.capture_screenshot(window.into()).unwrap();
            image.save(format!("{dir}/{name}.png")).unwrap();
            crate::recent_work::set_newer(false);
        });
    }
}
#[::core::prelude::v1::test]
fn dismissing_the_aerolite_offer_persists_across_reopens() {
    let fixture = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx, _) = open(&mut cx, &fixture);
    assert!(!view.read_with(cx, |v, _| v.offer_closed));
    view.update(cx, |v, cx| v.dismiss_aero_offer(cx));
    assert!(view.read_with(cx, |v, _| v.offer_closed));
    let start = Instant::now();
    while fixture
        .actor
        .handle()
        .state()
        .settings
        .get("homeAeroliteOfferDismissed")
        != Some(&pm_model::Value::Bool(true))
    {
        assert!(start.elapsed() < Duration::from_secs(10), "never stored");
        std::thread::sleep(Duration::from_millis(5));
    }
    // A fresh Home view initialized from the same profile stays dismissed.
    let mut cx2 = TestAppContext::single();
    let (reopened, cx2, _) = open(&mut cx2, &fixture);
    assert!(reopened.read_with(cx2, |v, _| v.offer_closed));
}
fn sample_png() -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, 8, 8);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    let pixels: Vec<u8> = (0..64)
        .flat_map(|i| [(i * 4) as u8, 80, 160, 255])
        .collect();
    writer.write_image_data(&pixels).unwrap();
    drop(writer);
    out
}
#[::core::prelude::v1::test]
fn trashed_projects_render_and_load_previews_and_malformed_thumbs_fall_through() {
    let fixture = fixture();
    // Move "first" to Trash through the real kernel.
    fixture
        .actor
        .handle()
        .shell(ShellCall::Trash("first".into()))
        .wait()
        .unwrap()
        .unwrap();
    let mut cx = TestAppContext::single();
    let (view, cx, _) = open(&mut cx, &fixture);
    let png = sample_png();
    let factory: Rc<dyn Fn(&str) -> Option<pm_compat_runner::FrameRenderer>> = {
        let png = png.clone();
        Rc::new(move |_| {
            let png = png.clone();
            Some(Arc::new(move |_| Ok(png.clone())))
        })
    };
    let dir = fixture.profile.join("caches").join("thumbnails");
    view.update(cx, |v, cx| {
        v.show_posters(ThumbnailSource {
            dir: dir.clone(),
            profile: fixture.profile.clone(),
            factory: Some(factory),
            published: None,
            renderer: None,
        });
        v.set_section(Section::Deleted, cx);
    });
    settle(&view, cx, |v| {
        v.controller.rows.len() == 1 && v.controller.rows[0].id == "first"
    });
    // Advance GPUI's test clock past the idle breath and wait for the
    // background poster render to complete and populate the card thumbnail.
    let start = Instant::now();
    loop {
        cx.background_executor.advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        if view.read_with(cx, |v, _| {
            v.thumbs
                .get("first")
                .is_some_and(|(_, image)| image.is_some())
        }) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "trashed project preview never loaded"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(view.read_with(cx, |v, _| !v.idle_failed.contains("first")));
    let (poster_file, stamp_file) = crate::poster::files(&dir, "first");
    assert!(poster_file.is_file(), "poster cached on disk for trashed project");
    assert!(stamp_file.is_file(), "stamp cached on disk for trashed project");
    // A malformed/empty v1 thumbnail string falls through to the cached poster
    // rather than short-circuiting to None.
    let loaded = view.update(cx, |v, cx| {
        let mut row = v.controller.rows[0].clone();
        row.summary.as_mut().unwrap().thumbnail = Some(String::new());
        v.thumbnail(&row, cx).is_some()
    });
    assert!(loaded, "empty summary.thumbnail should fall through to cached poster");
}
struct Backed {
    view: Entity<ProjectLibrary>,
    fill: u32,
}
impl gpui::Render for Backed {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        gpui::div()
            .size_full()
            .bg(gpui::rgb(self.fill))
            .font_family(pm_design::TEXT_FONT)
            .child(self.view.clone())
    }
}

/// Files held over Home say what letting go does, and the project made from
/// them waits for its window with them.
#[::core::prelude::v1::test]
fn files_dropped_on_home_start_a_project_that_holds_them() {
    let fixture = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx, log) = open(&mut cx, &fixture);
    let clip = PathBuf::from("/footage/Second Film.mp3");
    cx.simulate_event(FileDropEvent::Entered {
        position: point(px(400.), px(300.)),
        paths: ExternalPaths([clip.clone()].into_iter().collect()),
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("home-drop-target").is_some());
    cx.simulate_event(FileDropEvent::Exited);
    cx.run_until_parked();
    assert!(cx.debug_bounds("home-drop-target").is_none());
    assert_eq!(drop_label(&[clip.clone()]), "Drop to start a project with Second Film.mp3");
    assert_eq!(
        drop_label(&[clip.clone(), "/a/Cut.PMV".into()]),
        "Drop to open Cut.PMV"
    );

    let values = crate::library_surface::form::NewProject {
        name: "Second Film".into(),
        format: default_format(),
        output: crate::library_surface::form::ProjectOutput::Sdr,
        mastering_peak: crate::library_surface::form::DEFAULT_MASTERING_PEAK,
    };
    let media = crate::new_from_media::Media { paths: vec![clip.clone()], received: None };
    view.update(cx, |v, cx| v.create_from(values, media, cx));
    settle(&view, cx, |v| !v.controller.busy());
    assert!(log.borrow().contains(&"opened Second Film 2".to_owned()), "{:?}", log.borrow());
    let made = crate::new_from_media::only_waiting().expect("the files wait for their project");
    assert!(fixture.actor.handle().published(&made).is_some());
    assert_eq!(crate::new_from_media::take(&made).unwrap().paths, [clip]);
    fixture.actor.shutdown();
}

#[::core::prelude::v1::test]
fn screen_fork_project_actions_use_the_live_library_and_ignore_stale_rows() {
    let fixture = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx, log) = open(&mut cx, &fixture);
    view.update(cx, |v, cx| {
        assert_eq!(v.screen_state()["total"], 2);
        assert!(v.screen_state()["error"].is_null());
        assert!(v.screen_action("unknown", "", cx).is_err());
        v.screen_action("retry", "", cx).unwrap();
        v.screen_action("search", "Second", cx).unwrap();
    });
    settle(&view, cx, |v| v.controller.rows.len() == 1);
    view.update(cx, |v, cx| {
        assert_eq!(v.screen_state()["items"][0]["name"], "Second Film");
        v.screen_action("open", "first", cx).unwrap();
        v.screen_action("trash", "", cx).unwrap();
    });
    settle(&view, cx, |v| v.controller.rows.is_empty());
    assert_eq!(view.read_with(cx, |v, _| v.screen_state()["page"].clone()), "trash");
    assert!(log.borrow().is_empty());
}

#[::core::prelude::v1::test]
fn screen_fork_hidden_library_ignores_native_keys_but_allows_escape() {
    let fixture = fixture();
    let mut cx = TestAppContext::single();
    let (view, cx, log) = open(&mut cx, &fixture);
    // Deliver the keys in the same frame. The fixture has no shell owner
    // and would otherwise redraw stock content between simulated keys.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.controller.select("first").unwrap();
            v.native_content.set(false);
            for key in ["down", "enter", "escape"] {
                let event = KeyDownEvent {
                    keystroke: gpui::Keystroke::parse(key).unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                };
                v.on_key(&event, window, cx);
                assert_eq!(v.controller.selected.as_deref(), Some("first"));
            }
        });
    });
    assert_eq!(*log.borrow(), ["hide home"]);
}
