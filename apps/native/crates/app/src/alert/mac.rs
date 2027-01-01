//! The alert as AppKit's own (NSAlert).
use super::*;
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSAppearanceCustomization,
    NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSButtonCell, NSColor, NSEventModifierFlags,
    NSModalResponse, NSTintProminence,
};
use objc2_foundation::{NSArray, NSString};

impl<A: Clone + 'static> Alert<A> {
    /// Shows the alert as a sheet on `window`. Main thread only.
    pub fn sheet(&self, window: &pm_shell::OsWindowRef) -> async_channel::Receiver<Option<A>> {
        self.sheet_with(window, |_| {})
    }
    /// A background event can ask only after its editor is in front.
    pub fn background_sheet(
        self,
        window: &pm_shell::OsWindowRef,
        cx: &gpui::App,
    ) -> async_channel::Receiver<Option<A>> {
        if can_attach_background_sheet(window, cx) || gpui_macos::child_window::would_hold() {
            return self.sheet(window);
        }
        let window = objc2::rc::Weak::from(window);
        let (tx, rx) = async_channel::bounded(1);
        cx.spawn(async move |cx| {
            while !tx.is_closed() {
                let Some(window) = window.load() else { break };
                if cx.update(|cx| can_attach_background_sheet(&window, cx)) {
                    let answer = self.sheet(&window);
                    drop(window);
                    let answer = answer.recv().await.ok().flatten();
                    let _ = tx.try_send(answer);
                    break;
                }
                drop(window);
                cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
            }
        }).detach();
        rx
    }
    /// As `sheet`, after `configure` adds to the alert (an accessory view).
    pub fn sheet_with(
        &self,
        window: &pm_shell::OsWindowRef,
        configure: impl FnOnce(&NSAlert),
    ) -> async_channel::Receiver<Option<A>> {
        // A development lane launch in the background: a question nobody can
        // see takes its Escape choice at once (none: dismissed), so nothing,
        // a quit least of all, waits on it. A normal launch always asks.
        let buttons = keyed(&self.buttons);
        if gpui_macos::child_window::would_hold() {
            let (tx, rx) = async_channel::bounded(1);
            let escape = buttons.iter().find(|b| b.key == Key::Escape);
            let _ = tx.try_send(escape.map(|b| b.action.clone()));
            eprintln!("powermove: a question in the background answered itself (lane launch)");
            return rx;
        }
        let mtm = MainThreadMarker::new().expect("NSAlert must be presented on main");
        let native = NSAlert::new(mtm);
        native.setMessageText(&NSString::from_str(&self.message));
        native.setInformativeText(&NSString::from_str(&self.informative));
        if self.critical {
            native.setAlertStyle(NSAlertStyle::Critical);
        }
        let names = unsafe { [NSAppearanceNameAqua, NSAppearanceNameDarkAqua] };
        let dark = window
            .effectiveAppearance()
            .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&names))
            .is_some_and(|name| &*name == names[1]);
        let mut default_cell = None;
        for b in &buttons {
            let button = native.addButtonWithTitle(&NSString::from_str(&b.label));
            // Explicit for every button: NSAlert gives the first one Return.
            let (key, modifiers) = match b.key {
                Key::Escape => ("\u{1b}", NSEventModifierFlags::empty()),
                Key::CommandD => ("d", NSEventModifierFlags::Command),
                Key::None if b.default => ("\r", NSEventModifierFlags::empty()),
                Key::None => ("", NSEventModifierFlags::empty()),
            };
            button.setKeyEquivalent(&NSString::from_str(key));
            button.setKeyEquivalentModifierMask(modifiers);
            button.setHasDestructiveAction(b.destructive);
            if b.destructive && dark {
                // Its red words on a dim red can hardly be read there: the
                // brighter red, on a ground as quiet as Cancel's.
                button.setTintProminence(NSTintProminence::Secondary);
                button.setContentTintColor(Some(&NSColor::systemRedColor()));
            }
            // A default with its own key (a Cancel that is the default) takes
            // Return as the window's default cell.
            if b.default && b.key != Key::None {
                default_cell = button
                    .cell()
                    .and_then(|cell| cell.downcast::<NSButtonCell>().ok());
            }
        }
        if default_cell.is_some() {
            native
                .window()
                .setDefaultButtonCell(default_cell.as_deref());
        }
        configure(&native);
        let (tx, rx) = async_channel::bounded(1);
        let actions: Vec<A> = buttons.iter().map(|b| b.action.clone()).collect();
        let retained: Retained<NSAlert> = native.clone();
        let sheet = native.window();
        if self.notice {
            NOTICES.with(|n| n.borrow_mut().push(sheet.clone()));
        }
        let done = block2::RcBlock::new(move |response: NSModalResponse| {
            let _keep_alive = &retained;
            NOTICES.with(|n| n.borrow_mut().retain(|w| !std::ptr::eq(&**w, &*sheet)));
            let _ = tx.try_send(chosen(&actions, response));
        });
        native.beginSheetModalForWindow_completionHandler(window, Some(&done));
        rx
    }
}

/// AppKit orders the sheet's parent forward. The editor must already be
/// key, visible and the selected project tab before a background sheet starts.
pub fn can_attach_background_sheet(window: &pm_shell::OsWindowRef, _: &gpui::App) -> bool {
    let app_active = MainThreadMarker::new().is_some_and(|mtm| {
        objc2_app_kit::NSApplication::sharedApplication(mtm).isActive()
    });
    background_sheet_allowed(
        app_active,
        window.isKeyWindow(),
        pm_shell::window_shown(window),
        window.attachedSheet().is_some(),
    )
}

thread_local! {
    /// Sheet windows of alerts that ask nothing (`Alert::notice`).
    static NOTICES: std::cell::RefCell<Vec<pm_shell::OsWindow>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Whether a sheet or a question stands over `window`.
pub fn sheet_shown(window: &pm_shell::OsWindowRef) -> bool {
    window.attachedSheet().is_some()
}

/// Takes away `window`'s sheet, as if dismissed.
pub fn end_sheet(window: &pm_shell::OsWindowRef) {
    if let Some(sheet) = window.attachedSheet() {
        window.endSheet_returnCode(&sheet, objc2_app_kit::NSModalResponseAbort);
    }
}

/// Ends `window`'s sheet when it is an alert that asks nothing, as if
/// dismissed; returns whether the window is now free of sheets.
pub fn dismiss_notice(window: &pm_shell::OsWindowRef) -> bool {
    let Some(sheet) = window.attachedSheet() else {
        return true;
    };
    let notice = NOTICES.with(|n| n.borrow().iter().any(|w| std::ptr::eq(&**w, &*sheet)));
    if notice {
        window.endSheet_returnCode(&sheet, objc2_app_kit::NSModalResponseAbort);
    }
    window.attachedSheet().is_none()
}

/// A one-button alert as a sheet on the key window.
pub fn note(message: &str, informative: &str) {
    let mtm = MainThreadMarker::new().unwrap();
    let Some(window) = objc2_app_kit::NSApplication::sharedApplication(mtm).keyWindow() else {
        return;
    };
    let _ = Alert::new(message, informative, vec![Button::new("OK", ()).default()])
        .notice()
        .sheet(&window);
}

fn chosen<A: Clone>(actions: &[A], response: NSModalResponse) -> Option<A> {
    let index = usize::try_from(response - NSAlertFirstButtonReturn).ok()?;
    actions.get(index).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_app_kit::{
        NSAlertSecondButtonReturn, NSAlertThirdButtonReturn, NSModalResponseAbort,
        NSModalResponseCancel,
};
    #[test]
    fn buttons_keep_their_order_and_dismissed_sheets_choose_nothing() {
        let actions = ["save", "cancel", "discard"];
        assert_eq!(chosen(&actions, NSAlertFirstButtonReturn), Some("save"));
        assert_eq!(chosen(&actions, NSAlertSecondButtonReturn), Some("cancel"));
        assert_eq!(chosen(&actions, NSAlertThirdButtonReturn), Some("discard"));
        assert_eq!(chosen(&actions, NSModalResponseAbort), None);
        assert_eq!(chosen(&actions, NSModalResponseCancel), None);
        assert_eq!(chosen(&actions[..2], NSAlertThirdButtonReturn), None);
    }
}
