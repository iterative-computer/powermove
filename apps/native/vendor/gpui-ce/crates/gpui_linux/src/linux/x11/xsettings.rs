//! Powermove: what an X11 desktop tells its programs by XSETTINGS, its light or
//! dark and its window buttons, for one without a settings portal (Xfce).

use gpui::{WindowAppearance, WindowButtonLayout};
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, Window,
};
use x11rb::xcb_ffi::XCBConnection;

use super::XcbAtoms;

/// What the desktop told: nothing of what it has no word for.
#[derive(Default)]
pub(crate) struct Told {
    pub(crate) appearance: Option<WindowAppearance>,
    pub(crate) buttons: Option<WindowButtonLayout>,
}

/// The window that holds the settings, watched from now on for new ones.
pub(crate) fn watch(xcb: &XCBConnection, atoms: &XcbAtoms) -> Option<Window> {
    let owner = xcb.get_selection_owner(atoms._XSETTINGS_S0).ok()?.reply().ok()?.owner;
    let changes = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    (owner != x11rb::NONE)
        .then(|| xcb.change_window_attributes(owner, &changes).ok()?.check().ok())
        .flatten()
        .map(|()| owner)
}

pub(crate) fn read(xcb: &XCBConnection, atoms: &XcbAtoms, owner: Window) -> Told {
    let any = AtomEnum::ANY;
    xcb.get_property(false, owner, atoms._XSETTINGS_SETTINGS, any, 0, 1 << 16)
        .ok()
        .and_then(|asked| asked.reply().ok())
        .map(|reply| parse(&reply.value))
        .unwrap_or_default()
}

fn parse(data: &[u8]) -> Told {
    let mut told = Told::default();
    let _ = each_text(data, |name, text| match name {
        // GTK's themes have no other word for it: "Adwaita-dark", "Arc-Dark".
        b"Net/ThemeName" => {
            let dark = text.to_ascii_lowercase().contains("dark");
            told.appearance = Some(if dark { WindowAppearance::Dark } else { WindowAppearance::Light });
        }
        b"Gtk/DecorationLayout" => told.buttons = WindowButtonLayout::parse(text).ok(),
        _ => {}
    });
    told
}

/// Each setting that is a text. The rest, numbers and colours, is stepped over.
fn each_text(data: &[u8], mut take: impl FnMut(&[u8], &str)) -> Option<()> {
    let big = *data.first()? != 0;
    let number = |at: usize| {
        let bytes = data.get(at..at + 4)?.try_into().ok()?;
        Some(if big { u32::from_be_bytes(bytes) } else { u32::from_le_bytes(bytes) } as usize)
    };
    let mut at = 12;
    for _ in 0..number(8)? {
        let bytes = data.get(at + 2..at + 4)?.try_into().ok()?;
        let length = if big { u16::from_be_bytes(bytes) } else { u16::from_le_bytes(bytes) } as usize;
        let name = data.get(at + 4..at + 4 + length)?;
        let value = at + 4 + length.next_multiple_of(4) + 4;
        at = value
            + match data.get(at)? {
                0 => 4,
                1 => {
                    let length = number(value)?;
                    let text = data.get(value + 4..value.checked_add(4)?.checked_add(length)?)?;
                    take(name, std::str::from_utf8(text).unwrap_or_default());
                    4 + length.next_multiple_of(4)
                }
                _ => 8,
            };
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(name: &str, value: &str) -> Vec<u8> {
        let padded = |text: &str| {
            let mut bytes = text.as_bytes().to_vec();
            bytes.resize(text.len().next_multiple_of(4), 0);
            bytes
        };
        let mut bytes = vec![1, 0];
        bytes.extend((name.len() as u16).to_le_bytes());
        bytes.extend(padded(name));
        bytes.extend([0; 4]);
        bytes.extend((value.len() as u32).to_le_bytes());
        bytes.extend(padded(value));
        bytes
    }

    #[test]
    fn the_theme_and_the_buttons_are_found_among_other_settings() {
        let mut data = vec![0, 0, 0, 0, 7, 0, 0, 0, 4, 0, 0, 0];
        data.extend([0, 0, 11, 0]);
        data.extend(b"Xft/Hinting\0");
        data.extend([0, 0, 0, 0, 255, 255, 255, 255]);
        data.extend([2, 0, 1, 0, b'C', 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]);
        data.extend(text("Net/ThemeName", "Greybird-Dark"));
        data.extend(text("Gtk/DecorationLayout", "close:menu,minimize"));
        let told = parse(&data);
        assert_eq!(told.appearance, Some(WindowAppearance::Dark));
        assert_eq!(told.buttons, WindowButtonLayout::parse("close:minimize").ok());
        // Cut short, it says what it still can and no more.
        assert!(parse(&data[..data.len() - 30]).buttons.is_none());
        assert!(parse(&[]).appearance.is_none());
    }
}
