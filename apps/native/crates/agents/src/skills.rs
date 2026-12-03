//! Editing skills: editorial taste (how tight a pause, which take survives,
//! how far a punch-in goes) as short Markdown guides the person can edit.
//!
//! One library feeds every agent: Aero's `skill` tool, `pm.skills` in scripts
//! (Claude Code, Codex and MCP agents), the composer's `/` menu and a pinned
//! `/name` request. The app ships the stock guides inside the binary; a guide
//! of the same name in the profile's `Skills/<name>/SKILL.md` wins, and any
//! other guide there is added. Nothing here knows a guide by its name.
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::RwLock,
};

/// The guides the app ships, in the order the `/` menu lists them.
const STOCK: &[(&str, &str)] = &[
    (
        "dialogue-pass",
        include_str!("../skills/dialogue-pass/SKILL.md"),
    ),
    (
        "tighten-pauses",
        include_str!("../skills/tighten-pauses/SKILL.md"),
    ),
    ("reels", include_str!("../skills/reels/SKILL.md")),
    ("clips", include_str!("../skills/clips/SKILL.md")),
    (
        "add-captions",
        include_str!("../skills/add-captions/SKILL.md"),
    ),
    ("punch-in", include_str!("../skills/punch-in/SKILL.md")),
    (
        "music-under-speech",
        include_str!("../skills/music-under-speech/SKILL.md"),
    ),
    (
        "even-levels",
        include_str!("../skills/even-levels/SKILL.md"),
    ),
    (
        "color-match",
        include_str!("../skills/color-match/SKILL.md"),
    ),
    (
        "split-edits",
        include_str!("../skills/split-edits/SKILL.md"),
    ),
    (
        "customize-editor",
        include_str!("../skills/customize-editor/SKILL.md"),
    ),
];
/// Where a profile keeps the person's own and edited guides.
pub const FOLDER: &str = "Skills";
/// The heading a learned preference goes under.
const PREFERENCES: &str = "## Your preferences";
const MAX_PREFERENCE: usize = 300;

static PROFILE: RwLock<Option<PathBuf>> = RwLock::new(None);

/// The app's profile, set once at start: every later read uses its guides.
pub fn install(profile: &Path) {
    *PROFILE.write().unwrap_or_else(|e| e.into_inner()) = Some(profile.to_owned());
}
fn profile() -> Option<PathBuf> {
    PROFILE.read().unwrap_or_else(|e| e.into_inner()).clone()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// Shipped with the app, unedited.
    Stock,
    /// A shipped guide the person edited (their copy wins).
    Edited,
    /// A guide only the person's profile has.
    Added,
}
impl Source {
    pub fn name(&self) -> &'static str {
        match self {
            Source::Stock => "stock",
            Source::Edited => "edited",
            Source::Added => "added",
        }
    }
}
#[derive(Clone, Debug)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub text: String,
    pub source: Source,
}

/// A guide's name: lowercase letters, digits and dashes.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}
/// The `description:` line of a guide's front matter.
fn description(text: &str) -> String {
    let Some(rest) = text.strip_prefix("---\n") else {
        return String::new();
    };
    let head = rest.split("\n---").next().unwrap_or_default();
    head.lines()
        .find_map(|l| l.strip_prefix("description:"))
        .map(|d| d.trim().trim_matches('"').to_owned())
        .unwrap_or_default()
}
fn skill(name: &str, text: String, source: Source) -> Skill {
    Skill {
        name: name.to_owned(),
        description: description(&text),
        text,
        source,
    }
}

/// Every guide for `profile`: the stock ones (the profile's copy wins), then
/// the profile's own, by name.
pub fn library_in(profile: Option<&Path>) -> Vec<Skill> {
    let mut own: Vec<(String, String)> = vec![];
    if let Some(dir) = profile.map(|p| p.join(FOLDER))
        && let Ok(entries) = fs::read_dir(dir)
    {
        for entry in entries.filter_map(|e| e.ok()) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !valid_name(&name) {
                continue;
            }
            if let Ok(text) = fs::read_to_string(entry.path().join("SKILL.md")) {
                own.push((name, text));
            }
        }
    }
    own.sort();
    let mut out: Vec<Skill> = STOCK
        .iter()
        .map(
            |(name, text)| match own.iter().position(|(n, _)| n == name) {
                Some(at) => skill(name, own.remove(at).1, Source::Edited),
                None => skill(name, (*text).to_owned(), Source::Stock),
            },
        )
        .collect();
    out.extend(own.into_iter().map(|(n, t)| skill(&n, t, Source::Added)));
    out
}
/// Every guide for the app's profile.
pub fn library() -> Vec<Skill> {
    library_in(profile().as_deref())
}
pub fn find_in(profile: Option<&Path>, name: &str) -> Option<Skill> {
    library_in(profile).into_iter().find(|s| s.name == name)
}
pub fn find(name: &str) -> Option<Skill> {
    find_in(profile().as_deref(), name)
}
/// The names of the stock guides (the shared instructions' index lists them).
pub fn stock_names() -> impl Iterator<Item = &'static str> {
    STOCK.iter().map(|(n, _)| *n)
}

/// Adds a preference the person OK'd to `name`'s guide in their profile
/// (copying the shipped text first), under "Your preferences". Returns the
/// file it wrote.
pub fn learn_in(profile: &Path, name: &str, preference: &str) -> io::Result<PathBuf> {
    let invalid = |m: String| io::Error::new(io::ErrorKind::InvalidInput, m);
    let preference = preference.split_whitespace().collect::<Vec<_>>().join(" ");
    if preference.is_empty() || preference.chars().count() > MAX_PREFERENCE {
        return Err(invalid(format!(
            "A preference is one line of 1 to {MAX_PREFERENCE} characters."
        )));
    }
    let current = find_in(Some(profile), name).ok_or_else(|| {
        invalid(format!(
            "No skill named \"{name}\". pm.skills.list() names them all."
        ))
    })?;
    let mut text = current.text.trim_end().to_owned();
    if !text.lines().any(|l| l.trim() == PREFERENCES) {
        text.push_str(&format!("\n\n{PREFERENCES}\n"));
    }
    text.push_str(&format!("\n- {preference}\n"));
    let path = profile.join(FOLDER).join(name).join("SKILL.md");
    fs::create_dir_all(path.parent().expect("skill folder"))?;
    crate::runtime::atomic_write(&path, text.as_bytes())?;
    Ok(path)
}
pub fn learn(name: &str, preference: &str) -> io::Result<PathBuf> {
    let profile = profile()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "This app has no profile."))?;
    learn_in(&profile, name, preference)
}

/// A request that starts with `/<skill>` carries that guide in full: the
/// pinned guide is the run's direction, and the rest is the request.
pub fn pin_in(profile: Option<&Path>, prompt: &str) -> Option<String> {
    let rest = prompt.strip_prefix('/')?;
    let (name, request) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let skill = find_in(profile, name)?;
    let request = request.trim();
    let request = if request.is_empty() {
        "Follow this skill on the open composition (only the selection, if there is one)."
    } else {
        request
    };
    Some(format!(
        "{request}\n\nThe person chose the {name} skill for this request: their editable guide, below. Their request wins where the two differ.\n<skill name=\"{name}\">\n{}\n</skill>",
        skill.text.trim()
    ))
}
pub fn pin(prompt: &str) -> Option<String> {
    pin_in(profile().as_deref(), prompt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pm-skills-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn every_stock_guide_has_its_name_and_a_one_line_description() {
        for skill in library_in(None) {
            assert!(valid_name(&skill.name));
            assert!(
                skill
                    .text
                    .starts_with(&format!("---\nname: {}\n", skill.name)),
                "{} names itself",
                skill.name
            );
            assert!(
                (20..=240).contains(&skill.description.len()),
                "{}: {}",
                skill.name,
                skill.description
            );
            assert_eq!(skill.source, Source::Stock);
        }
    }

    #[test]
    fn the_persons_copy_wins_and_their_own_guides_are_added() {
        let profile = scratch("override");
        let mine = profile.join(FOLDER).join("dialogue-pass");
        fs::create_dir_all(&mine).unwrap();
        fs::write(
            mine.join("SKILL.md"),
            "---\nname: dialogue-pass\ndescription: My own pass that keeps every laugh.\n---\nKeep the laughs.\n",
        )
        .unwrap();
        let added = profile.join(FOLDER).join("house-style");
        fs::create_dir_all(&added).unwrap();
        fs::write(
            added.join("SKILL.md"),
            "---\nname: house-style\ndescription: Our channel's look.\n---\nWarm.\n",
        )
        .unwrap();
        // Not a guide: a stray file and a bad name.
        fs::write(profile.join(FOLDER).join("notes.txt"), "x").unwrap();
        fs::create_dir_all(profile.join(FOLDER).join("Bad Name")).unwrap();
        let library = library_in(Some(&profile));
        assert_eq!(library.len(), STOCK.len() + 1);
        let pass = &library[0];
        assert_eq!(pass.name, "dialogue-pass");
        assert_eq!(pass.source, Source::Edited);
        assert!(pass.text.contains("Keep the laughs."));
        assert_eq!(pass.description, "My own pass that keeps every laugh.");
        let last = library.last().unwrap();
        assert_eq!(
            (last.name.as_str(), &last.source),
            ("house-style", &Source::Added)
        );
        fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn a_learned_preference_lands_in_the_persons_copy_only() {
        let profile = scratch("learn");
        let path = learn_in(
            &profile,
            "dialogue-pass",
            "  Keep the laughs,\n even long ones. ",
        )
        .unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("---\nname: dialogue-pass"));
        assert!(text.ends_with("## Your preferences\n\n- Keep the laughs, even long ones.\n"));
        learn_in(&profile, "dialogue-pass", "Leave a beat after each answer.").unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches(PREFERENCES).count(), 1);
        assert!(text.ends_with(
            "\n- Keep the laughs, even long ones.\n- Leave a beat after each answer.\n"
        ));
        assert_eq!(
            find_in(Some(&profile), "dialogue-pass").unwrap().source,
            Source::Edited
        );
        // The shipped guide is untouched; the others stay stock.
        assert!(
            !find_in(None, "dialogue-pass")
                .unwrap()
                .text
                .contains("laughs")
        );
        assert_eq!(
            find_in(Some(&profile), "punch-in").unwrap().source,
            Source::Stock
        );
        assert!(learn_in(&profile, "no-such-skill", "x").is_err());
        assert!(learn_in(&profile, "dialogue-pass", "   ").is_err());
        fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn a_slash_request_pins_its_guide_and_anything_else_is_left_alone() {
        let pinned = pin_in(None, "/dialogue-pass cut the ums").unwrap();
        assert!(pinned.starts_with("cut the ums\n\nThe person chose the dialogue-pass skill"));
        assert!(pinned.contains("<skill name=\"dialogue-pass\">\n---\nname: dialogue-pass"));
        let bare = pin_in(None, "/tighten-pauses").unwrap();
        assert!(bare.starts_with("Follow this skill on the open composition"));
        assert!(pin_in(None, "/model sol").is_none());
        assert!(pin_in(None, "use dialogue-pass").is_none());
        assert!(pin_in(None, "/").is_none());
    }
}
