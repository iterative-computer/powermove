//! A key press the app sends itself (`computer_use_panel`'s `press`: an
//! agent's or a tester's), as AppKit would deliver the person's: a key-down
//! and key-up event handed to this window (`sendEvent:`), so it takes the
//! same path through the shell's keymap, extension keys and focused panel.
//! Nothing goes through the system's input: other apps and the real
//! keyboard focus are untouched.
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSWindow};
use objc2_foundation::{NSPoint, NSString};

/// The key's code on an ANSI keyboard and the characters it types.
fn key(name: &str, shift: bool) -> Option<(u16, String)> {
    let f = |c: u32| char::from_u32(c).map(String::from);
    let letter = |code: u16, c: char| Some((code, if shift { c.to_ascii_uppercase() } else { c }.to_string()));
    match name {
        "a" => letter(0, 'a'), "s" => letter(1, 's'), "d" => letter(2, 'd'), "f" => letter(3, 'f'),
        "h" => letter(4, 'h'), "g" => letter(5, 'g'), "z" => letter(6, 'z'), "x" => letter(7, 'x'),
        "c" => letter(8, 'c'), "v" => letter(9, 'v'), "b" => letter(11, 'b'), "q" => letter(12, 'q'),
        "w" => letter(13, 'w'), "e" => letter(14, 'e'), "r" => letter(15, 'r'), "y" => letter(16, 'y'),
        "t" => letter(17, 't'), "o" => letter(31, 'o'), "u" => letter(32, 'u'), "i" => letter(34, 'i'),
        "p" => letter(35, 'p'), "l" => letter(37, 'l'), "j" => letter(38, 'j'), "k" => letter(40, 'k'),
        "n" => letter(45, 'n'), "m" => letter(46, 'm'),
        "1" => Some((18, "1".into())), "2" => Some((19, "2".into())), "3" => Some((20, "3".into())),
        "4" => Some((21, "4".into())), "6" => Some((22, "6".into())), "5" => Some((23, "5".into())),
        "=" => Some((24, "=".into())), "9" => Some((25, "9".into())), "7" => Some((26, "7".into())),
        "-" => Some((27, "-".into())), "8" => Some((28, "8".into())), "0" => Some((29, "0".into())),
        "]" => Some((30, "]".into())), "[" => Some((33, "[".into())), "'" => Some((39, "'".into())),
        ";" => Some((41, ";".into())), "\\" => Some((42, "\\".into())), "," => Some((43, ",".into())),
        "/" => Some((44, "/".into())), "." => Some((47, ".".into())), "`" => Some((50, "`".into())),
        "enter" | "return" => Some((36, "\r".into())),
        "tab" => Some((48, "\t".into())),
        "space" => Some((49, " ".into())),
        "backspace" => Some((51, f(0x7f)?)),
        "escape" => Some((53, f(0x1b)?)),
        "delete" => Some((117, f(0xF728)?)),
        "home" => Some((115, f(0xF729)?)),
        "end" => Some((119, f(0xF72B)?)),
        "pageup" => Some((116, f(0xF72C)?)),
        "pagedown" => Some((121, f(0xF72D)?)),
        "left" => Some((123, f(0xF702)?)),
        "right" => Some((124, f(0xF703)?)),
        "down" => Some((125, f(0xF701)?)),
        "up" => Some((126, f(0xF700)?)),
        f_key if f_key.len() >= 2 && f_key.starts_with('f') => {
            let n: u16 = f_key[1..].parse().ok()?;
            let codes = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90];
            let code = *codes.get(n.checked_sub(1)? as usize)?;
            Some((code, f(0xF704 + u32::from(n) - 1)?))
        }
        _ => None,
    }
}

/// The shell's key monitor (`Host::synthetic_key_target`).
pub type Monitor = block2::RcBlock<dyn Fn(std::ptr::NonNull<NSEvent>) -> *mut NSEvent>;

/// Sends `chord` ("p", "shift+r", "cmd+b", "space", "left", "f9") to
/// `window` as a press and release: through the shell's key monitor first,
/// as AppKit passes the person's keys, then to the window unless the monitor
/// took it. `None` when the key is unknown, else whether the shell's keys
/// took the press (a binding ran it).
pub fn send(window: &NSWindow, monitor: Option<&Monitor>, chord: &str) -> Option<bool> {
    let chord = chord.trim().to_ascii_lowercase();
    let (mods, last) = match chord.strip_suffix("++") {
        Some(head) => (head.to_owned(), "=".to_owned()),
        None => match chord.rsplit_once('+') {
            Some((m, k)) => (m.to_owned(), k.to_owned()),
            None => (String::new(), chord.clone()),
        },
    };
    let has = |m: &str| mods.split('+').any(|x| x == m);
    let shift = has("shift");
    let (code, typed) = key(&last, shift)?;
    let mut flags = NSEventModifierFlags::empty();
    if shift {
        flags |= NSEventModifierFlags::Shift;
    }
    if has("ctrl") {
        flags |= NSEventModifierFlags::Control;
    }
    if has("alt") {
        flags |= NSEventModifierFlags::Option;
    }
    if has("cmd") {
        flags |= NSEventModifierFlags::Command;
    }
    if typed.chars().next().is_some_and(|c| ('\u{F700}'..='\u{F8FF}').contains(&c)) {
        flags |= NSEventModifierFlags::Function;
        if matches!(code, 123..=126) {
            flags |= NSEventModifierFlags::NumericPad;
        }
    }
    let unmodified = key(&last, false).map(|(_, s)| s).unwrap_or_else(|| typed.clone());
    let (chars, bare) = (NSString::from_str(&typed), NSString::from_str(&unmodified));
    let number = window.windowNumber();
    let now = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
    let mut taken = false;
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind, NSPoint::ZERO, flags, now, number, None, &chars, &bare, false, code,
        )?;
        if let Some(monitor) = monitor {
            let passed = monitor.call((std::ptr::NonNull::from(&*event),));
            if passed.is_null() {
                taken |= kind == NSEventType::KeyDown;
                continue;
            }
        }
        // A Command chord nobody's keys took is the menu bar's to answer,
        // which a key sent to the window never reaches: the caller runs it.
        if flags.contains(NSEventModifierFlags::Command) {
            continue;
        }
        window.sendEvent(&event);
    }
    Some(taken)
}

/// Types `text` into `window` a character at a time, as key presses: what
/// has focus (a text field's editor) receives them as the person's typing.
pub fn type_text(window: &NSWindow, monitor: Option<&Monitor>, text: &str) {
    let number = window.windowNumber();
    for ch in text.chars() {
        let lower = ch.to_lowercase().to_string();
        let shift = ch.is_uppercase();
        let code = key(&lower, false).map(|k| k.0).unwrap_or(0);
        let typed = NSString::from_str(&ch.to_string());
        let bare = NSString::from_str(&lower);
        let flags = if shift { NSEventModifierFlags::Shift } else { NSEventModifierFlags::empty() };
        let now = objc2_foundation::NSProcessInfo::processInfo().systemUptime();
        for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
            let Some(event) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind, NSPoint::ZERO, flags, now, number, None, &typed, &bare, false, code,
            ) else {
                continue;
            };
            if let Some(monitor) = monitor
                && monitor.call((std::ptr::NonNull::from(&*event),)).is_null()
            {
                continue;
            }
            window.sendEvent(&event);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_have_their_codes_and_characters() {
        assert_eq!(super::key("p", false), Some((35, "p".into())));
        assert_eq!(super::key("r", true), Some((15, "R".into())));
        assert_eq!(super::key("space", false), Some((49, " ".into())));
        assert_eq!(super::key("f9", false).map(|k| k.0), Some(101));
        assert_eq!(super::key("left", false).map(|k| k.0), Some(123));
        assert!(super::key("hyper", false).is_none());
    }
}
