//! w196: Return sends a composer's message; Shift-Return and Option-Return
//! make a new line; ⌘Return sends; a held Return sends once; IME composition
//! keeps its Return. Real key events go to the real composer text view
//! through `keyDown:` (AppKit's key bindings, then the field's
//! `doCommandBySelector:`), as the editor window delivers them: the shell
//! holds every key in its ordered queue and replays it a run-loop turn later,
//! when the app's current event is nil (AppKit drops it once the monitor has
//! swallowed the key). The composer must read the key it is handling.
//! A window that is never shown; this binary keeps the main thread.
use gpui_macos::native_text::{NativeTextSlot, TextEvent, TextKind};
use objc2::{MainThreadMarker, MainThreadOnly, Message, msg_send, rc::Retained};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent,
    NSEventModifierFlags as Flags, NSEventType, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRange, NSRect, NSSize, NSString};

const RETURN: u16 = 36;
const KEYPAD_ENTER: u16 = 76;

fn key(window: &NSWindow, code: u16, flags: Flags, text: &str, repeat: bool) -> Retained<NSEvent> {
    let text = NSString::from_str(text);
    NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown,
        NSPoint::new(0., 0.),
        flags,
        0.,
        window.windowNumber(),
        None,
        &text,
        &text,
        repeat,
        code,
    )
    .expect("a key event")
}

/// One key reaching the composer as the shell's replay delivers it: the
/// editor window's monitor swallowed it, and a run-loop turn later
/// `sendEvent:` hands it on with the app's current event already gone.
fn press(app: &NSApplication, window: &NSWindow, event: &NSEvent) {
    assert!(app.currentEvent().is_none(), "as at the shell's replay");
    window.sendEvent(event);
}

fn submitted(slot: &NativeTextSlot) -> Vec<String> {
    slot.take_events()
        .into_iter()
        .filter_map(|e| match e {
            TextEvent::Submitted(text) => Some(text),
            _ => None,
        })
        .collect()
}

struct Composer {
    slot: NativeTextSlot,
    field: Retained<NSView>,
}

fn composer(
    window: &NSWindow,
    gpui: &NSView,
    frame: NSRect,
    setup: impl Fn(&NativeTextSlot),
) -> Composer {
    let slot = NativeTextSlot::new(gpui, TextKind::Composer, "Composer", "");
    setup(&slot);
    let field: Retained<NSView> = slot.native_view().retain();
    let scroll = field.enclosingScrollView().expect("the composer scrolls");
    let wrapper = unsafe { scroll.superview() }.expect("the slot's wrapper");
    scroll.setFrame(NSRect::new(NSPoint::new(0., 0.), frame.size));
    wrapper.setFrame(frame);
    slot.begin_editing();
    assert!(
        window.makeFirstResponder(Some(&field)),
        "the composer takes the keyboard"
    );
    let _ = slot.take_events();
    Composer { slot, field }
}

fn check(name: &str, app: &NSApplication, window: &NSWindow, c: &Composer) {
    let Composer { slot, field } = c;
    let type_text = |text: &str| unsafe {
        let _: () = msg_send![&**field, insertText: &*NSString::from_str(text)];
    };
    type_text("First line");
    let _ = slot.take_events();

    // Shift-Return: a new line, never a send.
    press(app, window, &key(window, RETURN, Flags::Shift, "\r", false));
    assert_eq!(
        submitted(slot),
        Vec::<String>::new(),
        "{name}: Shift-Return sent the message"
    );
    assert_eq!(
        slot.value(),
        "First line\n",
        "{name}: Shift-Return makes a new line"
    );
    // Option-Return: a new line too.
    type_text("Second");
    press(
        app,
        window,
        &key(window, RETURN, Flags::Option, "\r", false),
    );
    assert_eq!(
        submitted(slot),
        Vec::<String>::new(),
        "{name}: Option-Return sent the message"
    );
    assert_eq!(
        slot.value(),
        "First line\nSecond\n",
        "{name}: Option-Return makes a new line"
    );

    // Return sends what is written (the keypad's Enter too); holding it
    // sends once.
    type_text("Third");
    press(
        app,
        window,
        &key(window, RETURN, Flags::empty(), "\r", false),
    );
    for _ in 0..3 {
        press(
            app,
            window,
            &key(window, RETURN, Flags::empty(), "\r", true),
        );
    }
    assert_eq!(
        submitted(slot),
        vec!["First line\nSecond\nThird".to_string()],
        "{name}: Return sends once while held"
    );
    assert_eq!(
        slot.value(),
        "First line\nSecond\nThird",
        "{name}: a send types nothing"
    );
    press(
        app,
        window,
        &key(window, KEYPAD_ENTER, Flags::NumericPad, "\u{3}", false),
    );
    assert_eq!(
        submitted(slot),
        vec!["First line\nSecond\nThird".to_string()],
        "{name}: Enter sends"
    );

    // ⌘Return sends too (its repeat never does).
    slot.replace_value("");
    type_text("Fourth");
    press(
        app,
        window,
        &key(window, RETURN, Flags::Command, "\r", false),
    );
    press(
        app,
        window,
        &key(window, RETURN, Flags::Command, "\r", true),
    );
    assert_eq!(
        submitted(slot),
        vec!["Fourth".to_string()],
        "{name}: ⌘Return sends once"
    );

    // An input method composing: Return is the input method's, never a send.
    slot.replace_value("");
    unsafe {
        let _: () = msg_send![&**field, setMarkedText: &*NSString::from_str("かな"),
            selectedRange: NSRange::new(2, 0), replacementRange: NSRange::new(usize::MAX, 0)];
    }
    assert!(slot.has_marked_text());
    press(
        app,
        window,
        &key(window, RETURN, Flags::empty(), "\r", false),
    );
    assert_eq!(
        submitted(slot),
        Vec::<String>::new(),
        "{name}: Return during composition sent"
    );
    unsafe {
        let _: () = msg_send![&**field, unmarkText];
    }
    slot.replace_value("");
    let _ = slot.take_events();
    println!("composer_return: {name}: ok");
}

pub fn main() {
    let mtm = MainThreadMarker::new().expect("the test binary keeps the main thread");
    let app = NSApplication::sharedApplication(mtm);
    // No Dock icon, never in front of anyone.
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    let frame = NSRect::new(NSPoint::new(0., 0.), NSSize::new(480., 160.));
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let gpui = NSView::initWithFrame(NSView::alloc(mtm), frame);
    window.setContentView(Some(&gpui));

    // Every composer is this text view, set up as its host sets it up: the
    // Agent panel's (and Home's, a new thread's, each agent's: one panel
    // view) with its paste handler, the run's steer field, a caption, a
    // quote's comment.
    let kinds: [(&str, fn(&NativeTextSlot)); 4] = [
        ("agent panel", |slot| {
            slot.set_paste_handler(std::rc::Rc::new(|| false));
            slot.set_placeholder("Message Powermove agent");
        }),
        ("steer", |slot| slot.set_placeholder("Tell the agent…")),
        ("caption", |_| {}),
        ("quote comment", |slot| {
            slot.set_placeholder("Add a comment about this quote")
        }),
    ];
    for (name, setup) in kinds {
        let c = composer(&window, &gpui, frame, setup);
        check(name, &app, &window, &c);
        window.makeFirstResponder(Some(&gpui));
        drop(c);
    }
    window.close();
    println!("composer_return: ok");
}
