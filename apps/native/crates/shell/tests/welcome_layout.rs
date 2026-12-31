#![cfg(target_os = "macos")]
//! The Welcome window laid out with real fonts (Parley) and drawn by the
//! headless Metal renderer, in its own size: a step's screens keep the title
//! put and the buttons at the bottom, long reasons wrap inside their card,
//! and a list longer than the room scrolls with a fade that says so; nothing
//! runs past the window or under the buttons.
//! `PM_WELCOME_CAPTURE=<dir>` also writes the pictures.
use gpui::{AppContext, HeadlessAppContext, px, size};
use pm_design::{Accessibility, Scheme, Tokens};
use pm_shell::{
    welcome::{Button, Choice, Frame, Names, Progress, Row, Severity, Stat, StepRow},
    welcome_view::WelcomeView,
};
use std::{rc::Rc, sync::Arc};

fn note(name: &str, reason: &str, severity: Severity) -> Row {
    Row {
        symbol: if severity == Severity::Warning {
            "exclamationmark.triangle.fill"
        } else {
            "info.circle"
        },
        severity,
        text: name.into(),
        detail: Some(reason.into()),
    }
}
/// Chike's summary (one skip, 45 names) or one with many long exceptions.
fn summary(overflow: bool) -> Frame {
    let rows = if overflow {
        let mut rows = vec![note(
            "Displacement Origin Guide",
            "It was copied but couldn’t load: requires a stage selector that the viewer no longer has, so it waits until it is updated for this version of Powermove.",
            Severity::Warning,
        )];
        rows.extend((1..14).map(|i| {
            note(
                &format!("Folder {i}"),
                "Its folder is empty or incomplete, so there’s nothing to bring in.",
                Severity::Note,
            )
        }));
        rows
    } else {
        vec![note(
            "figma-layer-import",
            "Its folder is empty or incomplete, so there’s nothing to bring in.",
            Severity::Note,
        )]
    };
    let stat = |value: &str, label: &str| Stat {
        value: value.into(),
        label: label.into(),
    };
    Frame {
        surface: "N006".into(),
        top: true,
        eyebrow: Some("Extensions from the original app".into()),
        title: "Your extensions are in".into(),
        line: "One couldn’t load. The reason is below. Your original app stays unchanged.".into(),
        stats: vec![stat("45", "Brought in"), stat("1", "Skipped")],
        rows_title: Some("Not brought in".into()),
        rows,
        names: Some(Names {
            title: "Brought in".into(),
            names: (1..=45).map(|i| format!("Extension Number {i}")).collect(),
            preview: 6,
        }),
        buttons: vec![Button::new("open_native", "Open Powermove")],
        default: Some("open_native".into()),
        ..Frame::default()
    }
}

#[test]
fn a_summary_breathes_wraps_and_scrolls_inside_the_window() {
    objc2::rc::autoreleasepool(|_| {
        for (name, scheme, overflow) in [
            ("dark", Scheme::Dark, false),
            ("light", Scheme::Light, false),
            ("dark-overflow", Scheme::Dark, true),
        ] {
            let tokens = Tokens::new(scheme, Accessibility::default());
            let m = tokens.metrics;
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
            let window_size = size(px(m.welcome_width), px(m.welcome_height));
            let window = cx
                .open_window(window_size, |_, cx| {
                    cx.new(|cx| {
                        let mut view = WelcomeView::new(
                            tokens.clone(),
                            summary(overflow),
                            Rc::new(|_, _| {}),
                            cx,
                        );
                        view.clock = Some(1.);
                        view
                    })
                })
                .unwrap();
            cx.run_until_parked();
            // The fade needs one layout to know there's more: the window asks
            // for the next frame, which the headless harness draws on demand.
            cx.capture_screenshot(window.into()).unwrap();
            cx.update_window(window.into(), |_, window, _| window.refresh())
                .unwrap();
            cx.run_until_parked();
            let image = cx.capture_screenshot(window.into()).unwrap();
            if let Ok(dir) = std::env::var("PM_WELCOME_CAPTURE") {
                std::fs::create_dir_all(&dir).unwrap();
                image
                    .save(format!("{dir}/welcome-summary-{name}.png"))
                    .unwrap();
            }
            let mut bounds = |selector: &str| cx.debug_bounds(window.into(), selector).unwrap();
            let get = |b: Option<gpui::Bounds<gpui::Pixels>>, what: &str| {
                b.unwrap_or_else(|| panic!("{what} is not drawn ({name})"))
            };
            let title = get(bounds("welcome-title"), "title");
            let body = get(bounds("welcome-body"), "body");
            let stats = get(bounds("welcome-stats"), "stats");
            let first = get(bounds("welcome-row-0"), "row 0");
            let button = get(bounds("welcome-open_native"), "button");
            let more = bounds("welcome-more");
            // Air: clear of the title bar, sections apart, buttons on screen.
            assert!(
                title.top() >= px(m.toolbar),
                "{title:?} under the title bar"
            );
            assert!(
                stats.top() - title.bottom() >= px(tokens.space.xxl),
                "{name}"
            );
            assert!(
                body.top() - stats.bottom() >= px(tokens.space.xxl),
                "{name}"
            );
            assert!(
                button.bottom() <= window_size.height - px(m.sheet_inset),
                "{name}"
            );
            assert!(
                body.bottom() <= button.top(),
                "the list {body:?} covers {button:?}"
            );
            assert!(
                first.left() >= body.left() && first.right() <= body.right(),
                "{first:?} vs {body:?}"
            );
            if overflow {
                // Wrapped, not clipped: taller than a one-line reason; and
                // the list that doesn't fit says so.
                let short = get(bounds("welcome-row-1"), "row 1");
                assert!(
                    first.size.height > short.size.height,
                    "{first:?} didn't wrap"
                );
                assert!(more.is_some(), "an overflowing list shows its fade");
            } else {
                // Chike's summary fits whole: nothing cut off, nothing fades.
                assert!(more.is_none(), "{name}: nothing more to see, no fade");
                let names = get(bounds("welcome-names"), "names");
                assert!(
                    names.bottom() <= body.bottom(),
                    "{names:?} cut off at {body:?}"
                );
                assert!(bounds("welcome-names-toggle").is_some(), "Show All 45");
            }
        }
    });
}

#[test]
fn keychain_failure_and_retry_surfaces_render_headlessly() {
    objc2::rc::autoreleasepool(|_| {
        for (name, title, line, retry) in [
            (
                "keychain-missing",
                "Keychain access wasn’t allowed",
                "The original app’s sign-in key wasn’t found in your Keychain. Open the original app and sign in, then try again. Your sign-ins and extension values stay in the original app. You can continue and sign in here.",
                true,
            ),
            (
                "keychain-consent",
                "Keep your sign-ins",
                "Powermove can keep your extension secrets and sign-ins. Continue to allow one macOS Keychain request for Powermove Safe Storage. Your original app stays unchanged.",
                false,
            ),
        ] {
            let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
            let m = tokens.metrics;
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
            let frame = Frame {
                surface: "N002".into(),
                title: title.into(),
                line: line.into(),
                buttons: if retry {
                    vec![
                        Button::new("quit", "Quit Powermove").leading(),
                        Button::new("skip_secret_consent", "Continue Without Them"),
                        Button::new("resume_with_secret_consent", "Try Again"),
                    ]
                } else {
                    vec![
                        Button::new("quit", "Quit Powermove").leading(),
                        Button::new("skip_secret_consent", "Not Now"),
                        Button::new("continue", "Continue"),
                    ]
                },
                default: Some(
                    if retry {
                        "skip_secret_consent"
                    } else {
                        "continue"
                    }
                    .into(),
                ),
                ..Frame::default()
            };
            let window = cx
                .open_window(size(px(m.welcome_width), px(m.welcome_height)), |_, cx| {
                    cx.new(|cx| WelcomeView::new(tokens, frame, Rc::new(|_, _| {}), cx))
                })
                .unwrap();
            cx.run_until_parked();
            let image = cx.capture_screenshot(window.into()).unwrap();
            if let Ok(dir) = std::env::var("PM_WELCOME_CAPTURE") {
                std::fs::create_dir_all(&dir).unwrap();
                image.save(format!("{dir}/{name}.png")).unwrap();
            }
            let title = cx
                .debug_bounds(window.into(), "welcome-title")
                .unwrap()
                .unwrap();
            assert!(title.top() >= px(0.));
            let button_id = if retry {
                "welcome-resume_with_secret_consent"
            } else {
                "welcome-continue"
            };
            let button = cx.debug_bounds(window.into(), button_id).unwrap().unwrap();
            assert!(button.bottom() <= px(m.welcome_height));
        }
    });
}

/// Every first-launch frame keeps its actions in one place: the primary
/// button's frame is the same on all of them, short or long, and a list
/// taller than the room scrolls above it instead of pushing it.
#[test]
fn the_primary_button_never_moves_between_frames() {
    let continuing = |title: &str, choices: Vec<Choice>| Frame {
        title: title.into(),
        line: "Work the way you already do. Switch anytime.".into(),
        choices,
        buttons: vec![Button::new("continue", "Continue")],
        default: Some("continue".into()),
        back: Some("Back".into()),
        ..Frame::default()
    };
    let row = |id: &str| Choice {
        id: id.into(),
        label: format!("Choice {id}"),
        detail: Some("A short line under it.".into()),
        ..Choice::default()
    };
    let steps = (0..5)
        .map(|i| StepRow {
            title: format!("Step {i}"),
            value: "Done".into(),
            progress: (i == 4).then_some(Progress::Indeterminate),
        })
        .collect();
    let frames = vec![
        Frame {
            title: "Welcome to Powermove".into(),
            line: "A few quick steps, then your editor.".into(),
            buttons: vec![Button::new("begin", "Begin")],
            default: Some("begin".into()),
            ..Frame::default()
        },
        continuing("Choose your timeline", vec![row("a"), row("b")]),
        continuing("Choose your agent", vec![row("a"), row("b"), row("c")]),
        Frame {
            title: "Sign in to Powermove".into(),
            line: "Your account remembers the extensions you install on each Mac.".into(),
            buttons: vec![
                Button::new("create_account", "Create Account"),
                Button::new("log_in", "Log In"),
                Button::new("not_now", "Not Now"),
            ],
            default: Some("create_account".into()),
            ..Frame::default()
        },
        Frame {
            title: "Quit the original app to continue".into(),
            line: "Powermove copies your library while the original app is closed. Save your work there and quit it.".into(),
            steps,
            buttons: vec![Button::new("pause", "Pause"), Button::new("quit", "Quit Powermove").leading()],
            default: Some("pause".into()),
            ..Frame::default()
        },
        summary(false),
        summary(true),
    ];
    objc2::rc::autoreleasepool(|_| {
        let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
        let m = tokens.metrics;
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
        let window_size = size(px(m.welcome_width), px(m.welcome_height));
        let mut first = None;
        for (i, frame) in frames.into_iter().enumerate() {
            let title = frame.title.clone();
            let window = cx
                .open_window(window_size, |_, cx| {
                    cx.new(|cx| {
                        let mut view =
                            WelcomeView::new(tokens.clone(), frame, Rc::new(|_, _| {}), cx);
                        view.stage = true;
                        view.ground = true;
                        view.clock = Some(1.);
                        view
                    })
                })
                .unwrap();
            cx.run_until_parked();
            let image = cx.capture_screenshot(window.into()).unwrap();
            if let Ok(dir) = std::env::var("PM_WELCOME_CAPTURE") {
                std::fs::create_dir_all(&dir).unwrap();
                image.save(format!("{dir}/actions-{i}.png")).unwrap();
            }
            let primary = cx
                .debug_bounds(window.into(), "welcome-primary")
                .unwrap()
                .unwrap_or_else(|| panic!("{title}: no primary"));
            match first {
                None => first = Some(primary),
                Some(first) => assert_eq!(primary, first, "{title}: the primary moved"),
            }
            assert!(primary.bottom() <= window_size.height, "{title}");
            if let Some(content) = cx.debug_bounds(window.into(), "welcome-content").unwrap() {
                assert!(
                    content.bottom() <= primary.top(),
                    "{title}: {content:?} runs into the actions {primary:?}"
                );
            }
        }
    });
}

/// The account step's Continue with Google stands under the email's note,
/// above the actions, and the news line under the links: with them or without
/// them, the title, the note (and the email above it), Continue and the links
/// stay where they were, and the line is whole. The email
/// is a real AppKit field, which a headless window can't make: the note
/// under it stands for it.
#[test]
fn continue_with_google_moves_nothing_on_the_account_step() {
    let account = |google: bool, fine: bool| {
        let mut buttons = vec![
            Button::new("continue", "Continue"),
            Button::new("not_now", "Not now"),
        ];
        if google {
            buttons.push(Button::new("google", "Continue with Google"));
        }
        Frame {
            surface: "S109".into(),
            title: "Create your account".into(),
            line: "Your account remembers the extensions you install on each Mac, and lets you publish your own on the Store.".into(),
            note: Some("Already have an account? Use the same email.".into()),
            buttons,
            fine: fine.then(|| "We’ll email you about updates. Unsubscribe anytime.".into()),
            default: Some("continue".into()),
            back: Some("Back to Timeline Choice".into()),
            ..Frame::default()
        }
    };
    objc2::rc::autoreleasepool(|_| {
        let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
        let m = tokens.metrics;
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
        let window_size = size(px(m.welcome_width), px(m.welcome_height));
        let mut laid = vec![];
        for (google, fine) in [(false, false), (true, false), (true, true)] {
            let frame = account(google, fine);
            let window = cx
                .open_window(window_size, |_, cx| {
                    cx.new(|cx| {
                        let mut view =
                            WelcomeView::new(tokens.clone(), frame, Rc::new(|_, _| {}), cx);
                        view.stage = true;
                        view.ground = true;
                        view.clock = Some(1.);
                        view
                    })
                })
                .unwrap();
            cx.run_until_parked();
            if let Ok(dir) = std::env::var("PM_WELCOME_CAPTURE") {
                std::fs::create_dir_all(&dir).unwrap();
                let image = cx.capture_screenshot(window.into()).unwrap();
                image
                    .save(format!("{dir}/account-google-{google}-fine-{fine}.png"))
                    .unwrap();
            }
            let mut bounds = |id: &str| cx.debug_bounds(window.into(), id).unwrap();
            let (title, note, primary, links, button) = (
                bounds("welcome-title").expect("the title"),
                bounds("welcome-note").expect("the note"),
                bounds("welcome-primary").expect("Continue"),
                bounds("welcome-links").expect("the links"),
                bounds("welcome-google-row"),
            );
            assert_eq!(button.is_some(), google);
            let line = cx.debug_bounds(window.into(), "welcome-fine").unwrap();
            assert_eq!(line.is_some(), fine);
            if let Some(line) = line {
                assert!(line.top() >= links.bottom(), "{line:?} over {links:?}");
                assert!(line.bottom() <= window_size.height - px(16.), "{line:?}");
            }
            // The links row is as wide as before: Google is not one of them.
            if let Some(button) = button {
                assert!(button.top() >= note.bottom(), "{button:?} over {note:?}");
                assert!(
                    button.bottom() <= primary.top(),
                    "{button:?} on {primary:?}"
                );
            }
            laid.push((title, note, primary, links));
        }
        assert_eq!(laid[0], laid[1], "something moved for the Google button");
        assert_eq!(laid[1], laid[2], "something moved for the news line");
    });
}

/// An agent has the library: each choice on its own line, whole in the window,
/// and the middle one at one place with and without a primary above it.
#[test]
fn each_choice_while_an_agent_works_has_its_own_line() {
    objc2::rc::autoreleasepool(|_| {
        let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
        let m = tokens.metrics;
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
        let window_size = size(px(m.welcome_width), px(m.welcome_height));
        let mut middle = vec![];
        for again in [false, true] {
            let mut buttons = vec![
                Button::new("quit", "Quit Powermove").leading(),
                Button::new("stop_agent", "Stop Agent and Open…").wide(),
            ];
            if again {
                buttons.push(Button::new("try_again", "Try Again"));
            }
            let frame = Frame {
                surface: "N001".into(),
                title: "An agent is still working".into(),
                buttons,
                default: again.then(|| "try_again".into()),
                ..Frame::default()
            };
            let window = cx
                .open_window(window_size, |_, cx| {
                    cx.new(|cx| {
                        let mut view =
                            WelcomeView::new(tokens.clone(), frame, Rc::new(|_, _| {}), cx);
                        view.stage = true;
                        view.ground = true;
                        view.clock = Some(1.);
                        view
                    })
                })
                .unwrap();
            cx.run_until_parked();
            let mut bounds = |id: &str| cx.debug_bounds(window.into(), id).unwrap();
            assert_eq!(bounds("welcome-try_again").is_some(), again);
            let (primary, stop, quit) = (
                bounds("welcome-primary").expect("the primary's place"),
                bounds("welcome-stop_agent").expect("Stop Agent and Open"),
                bounds("welcome-quit").expect("Quit"),
            );
            assert!(stop.top() > primary.bottom(), "{stop:?} on {primary:?}");
            assert!(quit.top() > stop.bottom(), "{quit:?} on {stop:?}");
            assert!(quit.bottom() <= window_size.height - px(16.), "{quit:?}");
            middle.push(stop);
        }
        assert_eq!(middle[0], middle[1]);
    });
}
