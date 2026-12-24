//! A stored colour is `#RRGGBB`, or `#RRGGBBAA` when it lets something
//! through. The panel edits its colour and its opacity apart.

/// The two-digit bytes of `#RGB`, `#RGBA`, `#RRGGBB` or `#RRGGBBAA`.
fn digits(text: &str) -> Option<String> {
    let text = text.trim();
    let hex = text.strip_prefix('#').unwrap_or(text);
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        3 | 4 => Some(hex.chars().flat_map(|c| [c, c]).collect()),
        6 | 8 => Some(hex.into()),
        _ => None,
    }
}

/// The colour as its field shows it, and its opacity in percent.
pub(super) fn split(stored: &str) -> (String, f64) {
    let Some(hex) = digits(stored) else {
        return (stored.into(), 100.);
    };
    let alpha = hex
        .get(6..)
        .and_then(|a| u8::from_str_radix(a, 16).ok())
        .unwrap_or(255);
    (
        format!("#{}", hex[..6].to_ascii_uppercase()),
        (f64::from(alpha) / 255. * 100.).round(),
    )
}

pub(super) fn with_opacity(stored: &str, percent: f64) -> Option<String> {
    let hex = digits(stored)?;
    let alpha = (percent.clamp(0., 100.) / 100. * 255.).round() as u8;
    Some(if alpha == 255 {
        format!("#{}", &hex[..6])
    } else {
        format!("#{}{alpha:02X}", &hex[..6])
    })
}

/// What was typed, as a colour the document can store.
pub(super) fn typed(text: &str) -> Option<String> {
    digits(text).map(|hex| format!("#{}", hex.to_ascii_uppercase()))
}

/// `typed`, with the old opacity unless it says its own.
pub(super) fn keeping_opacity(typed: &str, old: &str) -> String {
    match digits(old) {
        Some(old) if typed.len() == 7 && old.len() == 8 => {
            format!("{typed}{}", old[6..].to_ascii_uppercase())
        }
        _ => typed.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_and_opacity_change_apart() {
        assert_eq!(split("#f80"), ("#FF8800".into(), 100.));
        assert_eq!(split("#FF6B1A80"), ("#FF6B1A".into(), 50.));
        assert_eq!(with_opacity("#FF6B1A", 50.).unwrap(), "#FF6B1A80");
        assert_eq!(with_opacity("#FF6B1A80", 100.).unwrap(), "#FF6B1A");
        assert_eq!(with_opacity("tomato", 50.), None);
        let typed = typed("34c759").unwrap();
        assert_eq!(keeping_opacity(&typed, "#FF6B1A80"), "#34C75980");
        assert_eq!(keeping_opacity("#34C759FF", "#FF6B1A80"), "#34C759FF");
        for percent in 0..=100 {
            let percent = f64::from(percent);
            assert_eq!(split(&with_opacity("#000000", percent).unwrap()).1, percent);
        }
    }
}
