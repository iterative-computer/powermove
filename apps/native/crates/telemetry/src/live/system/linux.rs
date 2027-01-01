//! Linux's facts, as the kernel and the distribution's own files give them.
//! Whatever anybody could have written there freely (a computer's name, a
//! kernel's) is not read.
pub use crate::process::started as process_start;
use crate::events::{Linux, clean_id, part_name};

/// The value after `key` and its colon in one of /proc's tables.
fn entry<'a>(table: &'a str, key: &str) -> Option<&'a str> {
    table.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        (name.trim_end() == key).then(|| value.trim())
    })
}

/// An entry in kB, in bytes.
fn size(table: &str, key: &str) -> Option<u64> {
    let (kb, _) = entry(table, key)?.split_once(' ')?;
    Some(kb.parse::<u64>().ok()? << 10)
}

pub fn chip() -> String {
    let table = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    entry(&table, "model name").and_then(part_name).unwrap_or_else(|| "unknown".into())
}

pub fn ram_bytes() -> u64 {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|table| size(&table, "MemTotal"))
        .unwrap_or(0)
}

/// The distribution's own id and version, e.g. "ubuntu" and "24.04". One that
/// is always the newest has no version.
fn distribution(release: &str) -> (Option<String>, Option<String>) {
    let value = |key: &str| {
        let line = release.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='))?;
        clean_id(line.trim().trim_matches(['"', '\'']))
    };
    (value("ID"), value("VERSION_ID"))
}

/// The first of its names this list knows ("ubuntu:GNOME" is GNOME), or
/// "other": the variable holds whatever a person's own setup put there.
fn desktop(names: &str) -> &'static str {
    const DESKTOPS: &[&str] = &[
        "GNOME", "KDE", "XFCE", "X-Cinnamon", "MATE", "LXQt", "LXDE", "Budgie", "Pantheon", "COSMIC",
        "Unity", "Deepin", "Enlightenment", "Hyprland", "sway", "niri", "river", "labwc", "wlroots", "i3",
    ];
    names
        .split(':')
        .find_map(|name| DESKTOPS.iter().find(|d| d.eq_ignore_ascii_case(name)))
        .copied()
        .unwrap_or("other")
}

pub fn linux(graphics: Option<(String, String)>) -> Linux {
    let release = std::fs::read_to_string("/etc/os-release")
        .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
        .unwrap_or_default();
    let (distribution, version) = distribution(&release);
    let (card, driver) = graphics.unzip();
    Linux {
        os: "Linux",
        os_version: version.unwrap_or_else(|| "unknown".into()),
        distribution: distribution.unwrap_or_else(|| "unknown".into()),
        desktop: desktop(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default()),
        display_server: None,
        graphics_card: card.as_deref().and_then(part_name),
        graphics_driver: driver.as_deref().and_then(part_name),
    }
}

/// The language and region codes only (e.g. "en", "US").
pub fn locale() -> (String, String) {
    let name = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()));
    codes(&name.unwrap_or_default())
}

/// The codes in a name such as "en_US.UTF-8".
fn codes(name: &str) -> (String, String) {
    let name = name.split(['.', '@']).next().unwrap_or_default();
    let (language, region) = name.split_once('_').unwrap_or((name, ""));
    let code = |text: &str, good: bool| if good { text.to_owned() } else { String::new() };
    (
        code(language, matches!(language.len(), 2 | 3) && language.bytes().all(|b| b.is_ascii_lowercase())),
        code(region, region.len() == 2 && region.bytes().all(|b| b.is_ascii_uppercase())),
    )
}

/// What this process has of memory for itself, swapped out or not, in bytes.
pub fn footprint() -> u64 {
    let table = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    size(&table, "RssAnon").unwrap_or(0) + size(&table, "VmSwap").unwrap_or(0)
}

/// Linux has no one answer to how hot a computer is for what it does.
pub fn thermal_state() -> Option<u8> {
    None
}

/// Running on battery power now (a mouse's own battery doesn't count).
pub fn on_battery() -> bool {
    let read = |path: &std::path::Path, name: &str| {
        std::fs::read_to_string(path.join(name)).unwrap_or_default().trim().to_owned()
    };
    std::fs::read_dir("/sys/class/power_supply").is_ok_and(|all| {
        all.flatten().map(|supply| supply.path()).any(|supply| {
            read(&supply, "type") == "Battery"
                && read(&supply, "scope") != "Device"
                && read(&supply, "status") == "Discharging"
        })
    })
}

/// Which start of the computer this is: a number made of the kernel's random
/// id for it, which says nothing else.
pub fn boot() -> Option<f64> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let digits: String = id.chars().filter(char::is_ascii_hexdigit).take(12).collect();
    Some(u64::from_str_radix(&digits, 16).ok()? as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_answers() {
        assert!(ram_bytes() > 1 << 30);
        assert_ne!(chip(), "unknown");
        assert!(footprint() > 0);
        assert!(boot().is_some() && boot() == boot());
        let start = process_start().unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
        assert!((0. ..600.).contains(&(now.as_secs_f64() - start)));
        let _ = (on_battery(), locale());
    }

    #[test]
    fn the_distribution_and_the_desktop_are_ids_only() {
        let ubuntu = "PRETTY_NAME=\"Ubuntu 24.04\"\nVERSION_ID=\"24.04\"\nID=ubuntu\nID_LIKE=debian\n";
        assert_eq!(distribution(ubuntu), (Some("ubuntu".into()), Some("24.04".into())));
        assert_eq!(distribution("ID=arch\nBUILD_ID=rolling\n"), (Some("arch".into()), None));
        assert_eq!(distribution("ID=\"Jane's own\"\nVERSION_ID=/home/jane\n"), (None, None));
        assert_eq!(desktop("ubuntu:GNOME"), "GNOME");
        assert_eq!(desktop("jane-session"), "other");
        assert_eq!(desktop(""), "other");
    }

    #[test]
    fn a_locale_is_two_codes() {
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(codes("en_US.UTF-8"), pair("en", "US"));
        assert_eq!(codes("de_DE@euro"), pair("de", "DE"));
        assert_eq!(codes("C.UTF-8"), pair("", ""));
        assert_eq!(codes("/home/jane/locale"), pair("", ""));
    }

    #[test]
    fn a_graphics_card_says_its_name() {
        let facts = linux(Some(("NVIDIA GeForce RTX 5080".into(), "NVIDIA 580.95.05".into())));
        assert_eq!(facts.graphics_card.as_deref(), Some("NVIDIA GeForce RTX 5080"));
        assert_eq!(facts.graphics_driver.as_deref(), Some("NVIDIA 580.95.05"));
    }
}
