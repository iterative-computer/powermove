//! The sheet's controls as AppKit's, which only enqueue their stable ids.
use super::*;
use crate::dialogs::{Field, sheet_layout::native::Sheet};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::{
    NSColorWell, NSControl, NSControlTextEditingDelegate, NSEventModifierFlags, NSPopUpButton,
    NSTextDelegate, NSTextField, NSTextFieldDelegate, NSTextView, NSTextViewDelegate,
    NSUserInterfaceItemIdentification,
};
use objc2_foundation::{NSNotification, NSRect, NSString};
use std::{cell::Cell, collections::BTreeMap};

pub struct TargetState {
    tx: async_channel::Sender<String>,
    sheet_keys: Cell<bool>,
}
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMSheetTarget"]
    #[ivars = TargetState]
    struct Target;
    unsafe impl NSObjectProtocol for Target {}
    unsafe impl NSControlTextEditingDelegate for Target {
        #[unsafe(method(controlTextDidChange:))]
        fn changed(&self, notification: &NSNotification) {
            let id = notification
                .object()
                .and_then(|o| o.downcast::<NSControl>().ok())
                .and_then(|c| c.identifier());
            if let Some(id) = id {
                let _ = self.ivars().tx.try_send(format!("changed:{id}"));
            }
        }
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn command(&self, _: &NSControl, _: &NSTextView, selector: Sel) -> bool {
            let action = if !self.ivars().sheet_keys.get() {
                None
            } else if selector == sel!(insertNewline:) {
                Some("apply")
            } else if selector == sel!(cancelOperation:) {
                Some("cancel")
            } else {
                None
            };
            if let Some(action) = action {
                let _ = self.ivars().tx.try_send(action.into());
            }
            action.is_some()
        }
    }
    unsafe impl NSTextFieldDelegate for Target {}
    unsafe impl NSTextDelegate for Target {
        #[unsafe(method(textDidChange:))]
        fn text_changed(&self, notification: &NSNotification) {
            let id = notification
                .object()
                .and_then(|o| o.downcast::<NSTextView>().ok())
                .and_then(|v| v.identifier());
            if let Some(id) = id {
                let _ = self.ivars().tx.try_send(format!("changed:{id}"));
            }
        }
    }
    unsafe impl NSTextViewDelegate for Target {}
    impl Target {
        #[unsafe(method(control:))]
        fn control(&self, sender: &NSControl) {
            if let Some(id) = sender.identifier() {
                let _ = self.ivars().tx.try_send(id.to_string());
            }
        }
    }
);
pub type SheetParts = (Sheet, BTreeMap<String, Retained<NSTextField>>);

/// A presented sheet, its target and its stream of control ids.
pub struct OpenSheet {
    pub sheet: Sheet,
    owner: pm_shell::OsWindow,
    target: Retained<Target>,
    /// What each colour well showed when the sheet opened.
    seeded: BTreeMap<String, String>,
    /// Each field's description line, which can change while the sheet is open.
    descriptions: BTreeMap<String, Retained<NSTextField>>,
    pub actions: async_channel::Receiver<String>,
}
impl OpenSheet {
    pub fn present(
        (sheet, descriptions): SheetParts,
        owner: &pm_shell::OsWindowRef,
        first: Option<&str>,
    ) -> Self {
        let mtm = MainThreadMarker::new().unwrap();
        let (tx, actions) = async_channel::unbounded();
        let cancelled = tx.clone();
        let target: Retained<Target> = unsafe {
            msg_send![
                super(Target::alloc(mtm).set_ivars(TargetState { tx, sheet_keys: Cell::new(false) })),
                init
            ]
        };
        unsafe {
            sheet.bind(target.as_ref() as &AnyObject, sel!(control:));
        }
        for field in sheet.fields.values() {
            unsafe { field.setDelegate(Some(ProtocolObject::from_ref(&*target))) };
        }
        for editor in sheet.editors.values() {
            editor.setDelegate(Some(ProtocolObject::from_ref(&*target)));
        }
        // Never begun (held, then dropped): the loop hears Cancel.
        sheet.present(owner, first, move || {
            let _ = cancelled.try_send("cancel".into());
        });
        let seeded = sheet
            .controls
            .iter()
            .filter_map(|(id, control)| Some((id.clone(), well_colour(control)?)))
            .collect();
        Self {
            sheet,
            owner: owner.into(),
            target,
            seeded,
            descriptions,
            actions,
        }
    }
    /// Sends the sheet's Return and Escape actions from its text editor.
    pub fn use_sheet_keys(&self) {
        self.target.ivars().sheet_keys.set(true);
    }

    /// Rewrites a field's description line (its reserved height stays).
    pub fn describe(&self, id: &str, text: &str, rgb: u32) {
        if let Some(label) = self.descriptions.get(id) {
            label.setStringValue(&NSString::from_str(text));
            label.setTextColor(Some(&crate::dialogs::sheet_layout::native::colour(rgb)));
        }
    }
    /// Underlines the character at `offset` (UTF-16 code units) of a
    /// multi-line editor in `rgb`: where a parser stopped. `None` clears it.
    pub fn mark(&self, id: &str, offset: Option<usize>, rgb: u32) {
        use objc2_app_kit::{NSUnderlineColorAttributeName, NSUnderlineStyleAttributeName};
        use objc2_foundation::{NSNumber, NSRange};
        let Some(editor) = self.sheet.editors.get(id) else {
            return;
        };
        let Some(storage) = (unsafe { editor.textStorage() }) else {
            return;
        };
        let len = storage.length();
        let (style, colour) =
            unsafe { (NSUnderlineStyleAttributeName, NSUnderlineColorAttributeName) };
        storage.removeAttribute_range(style, NSRange::new(0, len));
        storage.removeAttribute_range(colour, NSRange::new(0, len));
        if let Some(at) = offset.filter(|_| len > 0) {
            // Past the end (a value is missing there): the last character.
            let range = NSRange::new(at.min(len - 1), 1);
            unsafe {
                storage.addAttribute_value_range(
                    style,
                    &NSNumber::new_isize(objc2_app_kit::NSUnderlineStyle::Thick.0),
                    range,
                );
                storage.addAttribute_value_range(
                    colour,
                    &crate::dialogs::sheet_layout::native::colour(rgb),
                    range,
                );
            }
        }
    }
    pub fn text(&self, id: &str) -> String {
        if let Some(editor) = self.sheet.editors.get(id) {
            return editor.string().to_string();
        }
        if let Some(switch) = self
            .sheet
            .controls
            .get(id)
            .and_then(|c| c.downcast_ref::<objc2_app_kit::NSSwitch>())
        {
            return (switch.state() == objc2_app_kit::NSControlStateValueOn).to_string();
        }
        self.sheet
            .fields
            .get(id)
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default()
    }
    pub fn popup(&self, id: &str) -> Option<usize> {
        let control = self.sheet.controls.get(id)?.clone();
        let popup = control.downcast::<NSPopUpButton>().ok()?;
        usize::try_from(popup.indexOfSelectedItem()).ok()
    }
    /// Whether the radio or checkbox `id` is on.
    pub fn on(&self, id: &str) -> bool {
        let Some(control) = self.sheet.controls.get(id) else { return false };
        // A switch isn't a button.
        let button = control.downcast_ref::<objc2_app_kit::NSButton>().map(|b| b.state());
        let state = button.or_else(|| control.downcast_ref::<objc2_app_kit::NSSwitch>().map(|s| s.state()));
        state == Some(objc2_app_kit::NSControlStateValueOn)
    }
    /// The segment chosen of a [`Sheet::choice`], if one is.
    pub fn chosen(&self, id: &str) -> Option<usize> {
        let control = self.sheet.controls.get(id)?;
        let control = control.downcast_ref::<objc2_app_kit::NSSegmentedControl>()?;
        usize::try_from(control.selectedSegment()).ok()
    }
    pub fn choose(&self, id: &str, segment: usize) {
        if let Some(control) = (self.sheet.controls.get(id))
            .and_then(|c| c.downcast_ref::<objc2_app_kit::NSSegmentedControl>())
        {
            control.setSelectedSegment(segment as isize);
        }
    }
    pub fn select(&self, id: &str, index: usize) {
        if let Some(popup) = self
            .sheet
            .controls
            .get(id)
            .and_then(|c| c.clone().downcast::<NSPopUpButton>().ok())
        {
            popup.selectItemAtIndex(index as isize);
        }
    }
    pub fn set_text(&self, id: &str, value: &str) {
        if let Some(field) = self.sheet.fields.get(id) {
            field.setStringValue(&NSString::from_str(value));
        }
    }
    pub fn enable(&self, id: &str, enabled: bool) {
        if let Some(button) = self.sheet.buttons.get(id) {
            button.setEnabled(enabled);
        } else if let Some(control) = self.sheet.controls.get(id) {
            control.setEnabled(enabled);
        }
    }
    /// The well's colour as `#RRGGBB`, only once the person has changed it: an
    /// untouched well never rewrites the authored string it was seeded from.
    pub fn changed_colour(&self, id: &str) -> Option<String> {
        let colour = well_colour(self.sheet.controls.get(id)?)?;
        (self.seeded.get(id) != Some(&colour)).then_some(colour)
    }
    /// Gives `id` the keyboard.
    pub fn enter(&self, id: &str) {
        if let Some(field) = self.sheet.fields.get(id) {
            self.sheet.window.makeFirstResponder(Some(field));
        }
    }
    pub fn close(&self) {
        gpui_macos::child_window::forget_sheet(&self.sheet.window);
        self.owner.endSheet(&self.sheet.window);
        self.sheet.window.orderOut(None);
    }
}
/// Rewrites a line of a sheet, in the colour it has.
pub fn retext(label: &NSTextField, text: &str, _: u32) {
    label.setStringValue(&NSString::from_str(text));
}
fn well_colour(control: &NSControl) -> Option<String> {
    let well = control.downcast_ref::<NSColorWell>()?;
    crate::colour_panel::hex(&well.color())
}

pub(super) fn colour_well(sheet: &mut Sheet, field: &Field, value: &str, mtm: MainThreadMarker) {
    let well = NSColorWell::initWithFrame(NSColorWell::alloc(mtm), NSRect::ZERO);
    if let Some(rgb) = hex_colour(value) {
        well.setColor(&crate::dialogs::sheet_layout::native::colour(rgb));
    }
    sheet.swatch(&field.id, &field.label, well);
}
pub(super) fn popup(sheet: &mut Sheet, field: &Field, mtm: MainThreadMarker) {
    let popup = NSPopUpButton::initWithFrame_pullsDown(
        NSPopUpButton::alloc(mtm),
        NSRect::ZERO,
        false,
    );
    for item in &field.values {
        popup.addItemWithTitle(&NSString::from_str(item));
    }
    popup.selectItemAtIndex(field.selected as isize);
    popup.setEnabled(field.enabled);
    sheet.control(&field.id, &field.label, popup.into_super().into_super());
}
pub(super) fn placeholder(sheet: &mut Sheet, field: &Field) {
    if let (Some(placeholder), Some(control)) = (field.placeholder, sheet.fields.get(&field.id))
    {
        control.setPlaceholderString(Some(&NSString::from_str(placeholder)));
    }
}
pub(super) fn command_return(button: &objc2_app_kit::NSButton) {
    button.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
}
