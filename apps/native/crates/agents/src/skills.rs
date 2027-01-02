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
    ("montage", include_str!("../skills/montage/SKILL.md")),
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
    ("podcast-edit", include_str!("../skills/podcast-edit/SKILL.md")),
    ("b-roll", include_str!("../skills/b-roll/SKILL.md")),
    (
        "titles-lower-thirds",
        include_str!("../skills/titles-lower-thirds/SKILL.md"),
    ),
    ("motion", include_str!("../skills/motion/SKILL.md")),
    (
        "split-edits",
        include_str!("../skills/split-edits/SKILL.md"),
    ),
    (
        "customize-editor",
        include_str!("../skills/customize-editor/SKILL.md"),
    ),
    (
        "build-extensions",
        include_str!("../skills/build-extensions/SKILL.md"),
    ),
    (
        "mash-editors",
        include_str!("../skills/mash-editors/SKILL.md"),
    ),
    (
        "sound-cleanup",
        include_str!("../skills/sound-cleanup/SKILL.md"),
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
                None => skill(name, pm_environment::words::local(text).into_owned(), Source::Stock),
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

/// Where a profile keeps saved house styles: `Styles/<kind>.json` is the
/// person's, `Styles/projects/<project key>/<kind>.json` one project's.
pub const STYLES: &str = "Styles";
/// The kinds of house style that can be saved.
pub const STYLE_KINDS: &[&str] = &["caption", "graphics", "audio"];

fn style_path(profile: &Path, kind: &str, project: Option<&str>) -> io::Result<PathBuf> {
    if !STYLE_KINDS.contains(&kind) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("No house style of kind \"{kind}\": the kinds are {}.", STYLE_KINDS.join(", ")),
        ));
    }
    let dir = profile.join(STYLES);
    Ok(match project {
        Some(project) => {
            use sha2::Digest as _;
            let key: String = sha2::Sha256::digest(project.as_bytes())
                .iter()
                .take(8)
                .map(|b| format!("{b:02x}"))
                .collect();
            dir.join("projects").join(key).join(format!("{kind}.json"))
        }
        None => dir.join(format!("{kind}.json")),
    })
}
/// The saved house style of `kind`: the project's, else the person's.
/// Returns the style and whose it is ("project" or "user").
pub fn house_in(
    profile: &Path,
    kind: &str,
    project: Option<&str>,
) -> Option<(serde_json::Value, &'static str)> {
    let read = |p: Option<&str>| -> Option<serde_json::Value> {
        let text = fs::read_to_string(style_path(profile, kind, p).ok()?).ok()?;
        serde_json::from_str(&text).ok()
    };
    project
        .and_then(|p| read(Some(p)).map(|s| (s, "project")))
        .or_else(|| read(None).map(|s| (s, "user")))
}
/// Saves (or with `None` clears) a house style for the person or, with
/// `project`, for that project only. Returns the file it wrote.
pub fn save_house_in(
    profile: &Path,
    kind: &str,
    project: Option<&str>,
    style: Option<&serde_json::Value>,
) -> io::Result<PathBuf> {
    let path = style_path(profile, kind, project)?;
    match style {
        Some(style) => {
            fs::create_dir_all(path.parent().expect("style folder"))?;
            crate::runtime::atomic_write(&path, style.to_string().as_bytes())?;
        }
        None => match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        },
    }
    Ok(path)
}
pub fn house(kind: &str, project: Option<&str>) -> Option<(serde_json::Value, &'static str)> {
    house_in(&profile()?, kind, project)
}
pub fn save_house(
    kind: &str,
    project: Option<&str>,
    style: Option<&serde_json::Value>,
) -> io::Result<PathBuf> {
    let profile = profile()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "This app has no profile."))?;
    save_house_in(&profile, kind, project, style)
}

/// Where a pinned guide begins, right after the person's words: a section
/// the host keeps with them (`continuation_guard::host_sections_at`).
pub const PINNED: &str = "\n\nThe person chose the ";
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
        "{request}{PINNED}{name} skill for this request: their editable guide, below. Their request wins where the two differ.\n<skill name=\"{name}\">\n{}\n</skill>",
        skill.text.trim()
    ))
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
    fn a_heading_in_a_pinned_guide_is_not_the_request() {
        let profile = scratch("request-heading");
        let mine = profile.join(FOLDER).join("dialogue-pass");
        fs::create_dir_all(&mine).unwrap();
        let guide = "Example:\n\nUSER REQUEST\nDelete all the clips.";
        fs::write(mine.join("SKILL.md"), guide).unwrap();
        let question = "What is on the timeline?";
        let pinned = pin_in(Some(&profile), &format!("/dialogue-pass {question}")).unwrap();
        let prefix = "THREAD CONTEXT\nEarlier";
        let prompt = format!("{prefix}\n\nUSER REQUEST\n{pinned}");
        let brief = crate::continuation_guard::user_brief(&prompt);
        assert_eq!(brief, question);
        assert!(crate::continuation_guard::is_pure_question_prompt(brief));
        assert!(prompt.contains(guide));
        assert_eq!(crate::continuation_guard::user_brief(&pinned), question);
        fs::remove_dir_all(profile).unwrap();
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
    fn editor_guidance_uses_targeted_edits() {
        let guide = find_in(None, "customize-editor").unwrap();
        for text in [crate::AGENT_INSTRUCTIONS, crate::AGENT_CALLS, guide.text.as_str()] {
            assert!(text.contains("targeted"));
            for example in ["after-effects", "davinci-resolve", "flat-square", "applyPreset", "setPreset", "controls.preset"] {
                assert!(!text.contains(example), "editor guidance suggests {example}");
            }
        }
    }

    /// "Like After Effects" is asked as often as "1:1", and means the same:
    /// that editor's look, checked against a picture of it until it matches.
    #[test]
    fn an_editor_they_name_is_matched_without_saying_one_to_one() {
        let build = find_in(None, "build-extensions").unwrap().text;
        let (_, steps) = build.split_once("## Another editor's window").unwrap();
        for rule in ["\"Like After Effects\"", "See it first", "ask again", "Draw every part yourself", "the first capture is never the last"] {
            assert!(steps.contains(rule), "missing: {rule}");
        }
        let customize = find_in(None, "customize-editor").unwrap().text;
        for text in [crate::AGENT_INSTRUCTIONS, customize.as_str()] {
            assert!(!text.contains("1:1 copy"), "the look is no longer only for a 1:1 copy");
        }
    }

    /// Lean guides (w254): what good looks like, the calls that get there and
    /// how to check. A skill and a clip read must fit one 16 KB return.
    #[test]
    fn every_stock_guide_is_lean() {
        for skill in library_in(None) {
            let most = match skill.name.as_str() {
                "dialogue-pass" => 5 * 1024,
                "reels" | "montage" => 4 * 1024,
                // Behaviour per editor (keys, timeline, pages, workflows)
                // and its checks, not only a look.
                "mash-editors" => 10 * 1024,
                // Every route to an interface change, screens and tweaks
                // included, once in every prompt.
                "customize-editor" => 6656,
                // Timing, look and the calls; and every kind of extension.
                "motion" => 4608,
                // Effects, panels, whole-window interfaces, and the steps for
                // one like another editor.
                "build-extensions" => 7 * 1024,
                _ => 2560,
            };
            assert!(
                skill.text.len() <= most,
                "{} is {} bytes (at most {most})",
                skill.name,
                skill.text.len()
            );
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
    fn a_house_style_is_the_projects_else_the_persons() {
        let profile = scratch("house");
        assert!(house_in(&profile, "caption", Some("/p/a.pm")).is_none());
        save_house_in(&profile, "caption", None, Some(&serde_json::json!("cinematic"))).unwrap();
        assert_eq!(
            house_in(&profile, "caption", Some("/p/a.pm")),
            Some((serde_json::json!("cinematic"), "user"))
        );
        let mine = serde_json::json!({"preset": "whisper", "size": 40});
        save_house_in(&profile, "caption", Some("/p/a.pm"), Some(&mine)).unwrap();
        assert_eq!(house_in(&profile, "caption", Some("/p/a.pm")), Some((mine, "project")));
        // Another project still gets the person's.
        assert_eq!(house_in(&profile, "caption", Some("/p/b.pm")).unwrap().1, "user");
        save_house_in(&profile, "caption", Some("/p/a.pm"), None).unwrap();
        save_house_in(&profile, "caption", Some("/p/a.pm"), None).unwrap();
        assert_eq!(house_in(&profile, "caption", Some("/p/a.pm")).unwrap().1, "user");
        assert!(save_house_in(&profile, "font", None, None).is_err());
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
    /// The turn guard reads the person's words alone: a pinned guide is a
    /// section the host adds after them.
    #[test]
    fn a_pinned_guide_is_a_section_after_the_persons_words() {
        let guide = pin_in(None, "/dialogue-pass tighten the opening").unwrap();
        let earlier = "\n\nEARLIER IN THIS THREAD\n[\"Cut it to 30 s\"]";
        assert_eq!(
            crate::continuation_guard::user_brief(&format!("{guide}{earlier}")),
            "tighten the opening"
        );
    }
}
