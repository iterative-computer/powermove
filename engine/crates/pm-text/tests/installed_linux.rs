//! The installed fonts are read once, and again when a folder gains one.
//! A test program of its own: fontconfig's settings are the process's.
#![cfg(all(target_os = "linux", feature = "system"))]
use pm_text::registry::{BUNDLED_FONTS, LinuxRegistry};
use pm_text::system_fonts::{available_files, epoch};

#[test]
fn a_font_installed_meanwhile_is_found() {
    let home = std::env::temp_dir().join(format!("pm-text-installed-{}", std::process::id()));
    let (fonts, later) = (home.join("fonts"), home.join("later"));
    std::fs::create_dir_all(&fonts).unwrap();
    std::fs::write(fonts.join("mono.ttf"), BUNDLED_FONTS[2]).unwrap();
    let config = home.join("fonts.conf");
    let dirs = [&fonts, &later].map(|d| format!("<dir>{}</dir>", d.display()));
    let cache = home.join("cache");
    std::fs::write(
        &config,
        format!(
            "<fontconfig>{}<cachedir>{}</cachedir></fontconfig>",
            dirs.concat(),
            cache.display()
        ),
    )
    .unwrap();
    // SAFETY: no other thread of this program runs yet.
    unsafe { std::env::set_var("FONTCONFIG_FILE", &config) };

    LinuxRegistry::new();
    assert_eq!(available_files(), [fonts.join("mono.ttf")]);
    assert_eq!(epoch(), 0);

    // In a folder that was there, and in one that wasn't.
    std::fs::create_dir(fonts.join("more")).unwrap();
    std::fs::write(fonts.join("more/sans.ttf"), BUNDLED_FONTS[4]).unwrap();
    assert_eq!(available_files().len(), 2);
    assert_eq!(epoch(), 1);
    std::fs::create_dir(&later).unwrap();
    std::fs::write(later.join("thai.ttf"), BUNDLED_FONTS[11]).unwrap();
    assert_eq!(available_files().len(), 3);
    assert_eq!(available_files().len(), 3);
    assert_eq!(epoch(), 2);
    std::fs::remove_dir_all(home).unwrap();
}
