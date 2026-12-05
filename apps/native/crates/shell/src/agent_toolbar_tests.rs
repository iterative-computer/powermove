use super::AgentStatus;
use objc2_app_kit::NSAttributedStringNSStringDrawing;

fn tokens() -> super::Tokens {
    super::Tokens::new(super::Scheme::Dark, super::Accessibility::default())
}

fn working(progress: Option<&str>) -> AgentStatus {
    AgentStatus {
        working: true,
        progress: progress.map(Into::into),
        ..Default::default()
    }
}

#[test]
fn the_pill_hugs_its_whole_line_and_fades_what_does_not_fit() {
    use super::coedit_presence;
    let t = tokens();
    // Pause and Stop stand after the line: 4 pt, two 28 pt buttons, 4 pt.
    let after_line = 4. + 56. + 4.;
    let phrase = "Checking the newest timeline edit";
    let snug = coedit_presence::layout(&working(Some(phrase)), &t);
    assert_eq!(snug.text, phrase);
    assert!(!snug.cut());
    assert_eq!(snug.shown, snug.natural);
    assert_eq!(snug.width - snug.text_x - snug.natural, after_line);
    let actions = snug.actions.unwrap();
    assert_eq!(actions.origin.x + actions.size.width, snug.width - 4.);
    assert_eq!(actions.size.width, 56.);

    // Longer than the cap: the pill stops at 340 pt and the line stays
    // whole, its end faded, never shortened to "…".
    let long = format!("{phrase} and checking the result in the canvas");
    let capped = coedit_presence::layout(&working(Some(&long)), &t);
    assert_eq!(capped.width, 340.);
    assert_eq!(capped.text, long);
    assert!(capped.cut());
    assert_eq!(capped.text_x + capped.shown, 340. - after_line);

    // However narrow the toolbar makes it, and whatever the first word.
    for text in [
        long.as_str(),
        "mcp__powermove__apply_timeline_commands_with_checks",
    ] {
        let narrow = coedit_presence::layout_at(&working(Some(text)), &t, 140.);
        assert_eq!(narrow.text, text);
        assert!(!narrow.text.contains('…'));
        assert!(narrow.cut());
        assert_eq!(narrow.text_x + narrow.shown, 140. - after_line);
    }
}

#[test]
fn the_pill_never_says_a_bare_ellipsis_and_thinks_before_its_first_step() {
    use super::coedit_presence::{layout, step};
    let t = tokens();
    let say = |progress: Option<&str>| layout(&working(progress), &t).text;
    assert_eq!(say(None), "Thinking");
    for empty in ["", "…", "...", " … ", "**", "· …"] {
        assert_eq!(step(empty), None, "{empty:?}");
        assert_eq!(say(Some(empty)), "Thinking");
    }
    // A step reads whole, without the trailing ellipsis a host adds.
    assert_eq!(say(Some("Using Read…")), "Using Read");
    assert_eq!(
        say(Some("Resuming the interrupted turn...")),
        "Resuming the interrupted turn"
    );
    assert_eq!(
        say(Some("  Running   bun test\ntitles ")),
        "Running bun test titles"
    );
    let thinking = layout(&working(None), &t);
    assert_eq!(thinking.width, thinking.text_x + thinking.natural + 64.);
}

#[test]
fn a_second_run_badge_stays_clear_of_pause_and_stop() {
    use super::coedit_presence;
    let t = tokens();
    for progress in ["Checking", "Checking the newest edit in the timeline and more"] {
        let pill = coedit_presence::layout(
            &AgentStatus {
                additional_runs: 1,
                ..working(Some(progress))
            },
            &t,
        );
        let (badge, count) = pill.badge.unwrap();
        assert_eq!(count.string().to_string(), "+1");
        assert_eq!(badge.origin.x, pill.text_x + pill.shown + 6.);
        assert!(badge.origin.x + badge.size.width <= pill.actions.unwrap().origin.x - 4.);
    }
}

#[test]
fn done_keeps_the_compact_undo_next_to_the_label() {
    use super::coedit_presence;
    let t = tokens();
    let status = AgentStatus {
        undo_available: true,
        ..Default::default()
    };
    let done = coedit_presence::layout(&status, &t);
    assert_eq!(done.text, "Done");
    assert!(done.actions.is_none());
    let (button, undo) = done.undo.unwrap();
    assert_eq!(undo.string().to_string(), "Undo");
    assert_eq!(button.origin.x - done.text_x - done.natural, 10.);
    assert_eq!(button.size.width - undo.size().width.ceil(), 10.);
    assert_eq!(done.width, button.origin.x + button.size.width + 14.);
}

#[test]
fn undo_feedback_hides_the_action_until_it_can_be_retried() {
    use super::coedit_presence;
    let t = tokens();
    for (feedback, label, available) in [
        (None, "Done", false),
        (Some(AgentStatus::UNDOING), "Undoing…", true),
        (Some(AgentStatus::UNDONE), "Undone", false),
        (Some("Nothing to undo"), "Nothing to undo", false),
    ] {
        let status = AgentStatus {
            undo_available: available,
            undo_feedback: feedback,
            ..Default::default()
        };
        let pill = coedit_presence::layout(&status, &t);
        assert_eq!(pill.text, label);
        assert!(pill.undo.is_none());
        assert!(pill.actions.is_none());
    }
    let retry = AgentStatus {
        undo_available: true,
        undo_feedback: Some("Finish the active edit first"),
        ..Default::default()
    };
    let pill = coedit_presence::layout(&retry, &t);
    assert_eq!(pill.text, "Finish the active edit first");
    assert!(pill.undo.is_some());
    assert!(pill.actions.is_none());
}

/// Glyph only, system bezel not shown. No NSApplication or NSWindow.
#[test]
#[ignore = "writes glyph PNGs; set PM_AGENT_GLYPH_CAPTURE"]
fn capture_agent_toolbar_glyphs_without_windows() {
    use super::*;
    use objc2::AnyThread;
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext,
    };
    use objc2_foundation::NSDictionary;
    let dir = std::path::PathBuf::from(
        std::env::var("PM_AGENT_GLYPH_CAPTURE").expect("capture directory"),
    );
    std::fs::create_dir_all(&dir).unwrap();
    for (name, scheme) in [("light", Scheme::Light), ("dark", Scheme::Dark)] {
        objc2::rc::autoreleasepool(|_| {
            let appearance = NSAppearance::appearanceNamed(unsafe {
                if scheme == Scheme::Light {
                    NSAppearanceNameAqua
                } else {
                    NSAppearanceNameDarkAqua
                }
            })
            .unwrap();
            let draw = block2::StackBlock::new(|| {
                let tokens = Tokens::new(scheme, Default::default());
                for (state, status) in [
                    ("idle", AgentStatus::default()),
                    (
                        "working",
                        AgentStatus {
                            working: true,
                            ..Default::default()
                        },
                    ),
                    (
                        "unread",
                        AgentStatus {
                            unread: true,
                            ..Default::default()
                        },
                    ),
                    (
                        "error",
                        AgentStatus {
                            failed: true,
                            ..Default::default()
                        },
                    ),
                    (
                        "attention",
                        AgentStatus {
                            attention: true,
                            ..Default::default()
                        },
                    ),
                ] {
                    let rep = unsafe {
                        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                                NSBitmapImageRep::alloc(), std::ptr::null_mut(), 46, 46, 8, 4, true, false,
                                NSDeviceRGBColorSpace, 46 * 4, 32,
                            ).unwrap()
                    };
                    let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep).unwrap();
                    NSGraphicsContext::saveGraphicsState_class();
                    NSGraphicsContext::setCurrentContext(Some(&ctx));
                    NSColor::clearColor().set();
                    NSRectFillUsingOperation(
                        NSRect::new(NSPoint::ZERO, NSSize::new(46., 46.)),
                        NSCompositingOperation::Copy,
                    );
                    agent_toolbar_image(&status, 0., &tokens)
                        .drawInRect(NSRect::new(NSPoint::ZERO, NSSize::new(46., 46.)));
                    ctx.flushGraphics();
                    NSGraphicsContext::restoreGraphicsState_class();
                    let png = unsafe {
                        rep.representationUsingType_properties(
                            NSBitmapImageFileType::PNG,
                            &NSDictionary::new(),
                        )
                    }
                    .unwrap();
                    std::fs::write(
                        dir.join(format!("agent-{state}-{name}-glyph-only.png")),
                        png.to_vec(),
                    )
                    .unwrap();
                }
            });
            appearance.performAsCurrentDrawingAppearance(&draw);
        });
    }
}
#[test]
fn hidden_run_notices_follow_attention_error_unread_priority() {
    let mut status = AgentStatus {
        unread: true,
        ..Default::default()
    };
    assert_eq!(status.tooltip(), "Agent finished · unread reply");
    status.failed = true;
    assert_eq!(status.tooltip(), "Agent run failed");
    status.attention = true;
    assert_eq!(status.tooltip(), "Agent needs your answer");
    status = AgentStatus::default();
    assert_eq!(status.tooltip(), "Ask the Agent");
}
#[test]
fn the_agent_item_says_what_the_agent_is_doing_and_attention_wins() {
    assert_eq!(AgentStatus::default().tooltip(), "Ask the Agent");
    let working = AgentStatus {
        working: true,
        elapsed: Some("1:04".into()),
        ..Default::default()
    };
    assert_eq!(working.tooltip(), "Agent is working · 1:04");
    let asking = AgentStatus {
        attention: true,
        ..working
    };
    assert_eq!(asking.tooltip(), "Agent needs your answer");
}

#[test]
fn the_pill_says_the_runs_state_when_it_is_not_working() {
    use super::{Accessibility, Scheme, Tokens, coedit_presence};

    let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
    let say = |status: AgentStatus| {
        // At rest, as it's read.
        coedit_presence::layout(&status, &tokens).text
    };
    assert_eq!(say(AgentStatus::default()), "Done");
    assert_eq!(
        say(AgentStatus {
            stopped: true,
            ..Default::default()
        }),
        "Stopped"
    );
    assert_eq!(
        say(AgentStatus {
            failed: true,
            ..Default::default()
        }),
        "Needs attention"
    );
    assert_eq!(
        say(AgentStatus {
            working: true,
            attention: true,
            ..Default::default()
        }),
        "Needs your answer"
    );
    // Working: its whole current step, else that it works.
    assert_eq!(
        say(AgentStatus {
            working: true,
            ..Default::default()
        }),
        "Thinking"
    );
    assert_eq!(
        say(AgentStatus {
            working: true,
            progress: Some("Running bun test titles".into()),
            ..Default::default()
        }),
        "Running bun test titles"
    );
    assert_eq!(
        AgentStatus {
            stopped: true,
            ..Default::default()
        }
        .tooltip(),
        "Agent run stopped"
    );
}

#[test]
fn clicking_the_working_agent_pill_opens_agent_panel_without_steer_popup() {
    assert_eq!(super::coedit_command(0), "agent");
    assert_eq!(super::coedit_command(1), "agent.undoTurn");
    assert_eq!(super::coedit_command(2), "agent.pause");
    assert_eq!(super::coedit_command(3), "agent.stop");
}
