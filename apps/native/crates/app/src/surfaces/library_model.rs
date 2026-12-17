//! Immutable presentation; values come from the kernel, dates from the host.
use crate::alert::{Alert, Button};
use pm_services::ServiceErrorCode;
use std::{collections::BTreeSet, path::PathBuf};

/// Home's sections, as v1.2.0's sidebar (`legacy/ui/projects.ts`): Recents
/// and Trash. `All` is Recents without its limit (tests and searches).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    Recents,
    #[default]
    All,
    Deleted,
}
impl Section {
    /// v1's `projectsSection` value.
    pub fn key(self) -> &'static str {
        match self {
            Self::Deleted => "trash",
            _ => "recents",
        }
    }
    pub fn from_key(key: &str) -> Self {
        if key == "trash" {
            Self::Deleted
        } else {
            Self::Recents
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            Self::Deleted => "Trash",
            _ => "Recents",
        }
    }
}
/// v1's sort pop-up (`projectsSort`): Recently edited, Name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Recent,
    Name,
}
impl Sort {
    pub fn key(self) -> &'static str {
        match self {
            Self::Recent => "recent",
            Self::Name => "name",
        }
    }
    pub fn from_key(key: &str) -> Self {
        if key == "name" {
            Self::Name
        } else {
            Self::Recent
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Recent => "Recently edited",
            Self::Name => "Name",
        }
    }
}
/// v1's layout toggle (`projectsView`): a grid of cards or a list of rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    #[default]
    Grid,
    List,
}
impl Layout {
    pub fn key(self) -> &'static str {
        match self {
            Self::Grid => "grid",
            Self::List => "list",
        }
    }
    pub fn from_key(key: &str) -> Self {
        if key == "list" {
            Self::List
        } else {
            Self::Grid
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub thumbnail: Option<String>,
    pub duration_seconds: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
}
/// What a row of Home is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// A project the library keeps.
    #[default]
    Project,
    /// A Powermove Storyboard: a file of its own (`Row::file`) in the
    /// library's folder, or in the Trash. `board` is its document's id,
    /// which names its picture.
    Storyboard { board: String },
}
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub modified_ms: Option<i64>,
    /// When it went to the Trash (v1's `deletedAt`).
    pub deleted_ms: Option<i64>,
    pub trashed: bool,
    pub summary: Option<Summary>,
    pub file: Option<PathBuf>,
    pub edited: bool,
    pub open: bool,
    pub kind: Kind,
}
impl Row {
    pub fn is_storyboard(&self) -> bool {
        matches!(self.kind, Kind::Storyboard { .. })
    }
    /// A storyboard's document id, which names its picture; none for a
    /// project.
    pub fn board(&self) -> Option<&str> {
        match &self.kind {
            Kind::Storyboard { board } => Some(board),
            Kind::Project => None,
        }
    }
    /// What the row is, in a sentence's words ("this storyboard").
    pub fn noun(&self) -> &'static str {
        if self.is_storyboard() { "storyboard" } else { "project" }
    }
    /// v1's card line: `Edited 3 min ago · Launch Film.pmv · 1920×1080`, or
    /// `Deleted 2 d ago · 1920×1080` in the Trash. `now_ms` is the host clock.
    /// The name a card shows: the project's own, except that one still
    /// named "Untitled" ("Untitled 2", …) and kept in a file shows the
    /// file's name, as a Mac document does, so projects made from files
    /// tell apart.
    pub fn title(&self) -> String {
        original_name(self.file_title().unwrap_or_else(|| self.name.clone()))
    }
    fn file_title(&self) -> Option<String> {
        file_title(&self.name, self.file.as_deref())
    }
    /// How long the composition runs (`0:20`, `1:02:03`), when known.
    pub fn length(&self) -> Option<String> {
        let s = self.summary.as_ref()?.duration_seconds?;
        if !s.is_finite() || s <= 0. {
            return None;
        }
        let s = s.round() as u64;
        Some(if s >= 3600 {
            format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
        } else {
            format!("{}:{:02}", s / 60, s % 60)
        })
    }
    pub fn facts(&self, now_ms: i64) -> String {
        // A storyboard says when, then what it is: its name is its file's.
        if self.is_storyboard() {
            let date = if self.trashed {
                format!("Deleted {}", ago(self.deleted_ms.or(self.modified_ms), now_ms))
            } else {
                format!("Edited {}", ago(self.modified_ms, now_ms))
            };
            return format!("{date} · Storyboard");
        }
        let dims = self.dimensions().map(|(w, h)| format!("{w}×{h}"));
        if self.trashed {
            let date = format!(
                "Deleted {}",
                ago(self.deleted_ms.or(self.modified_ms), now_ms)
            );
            return [Some(date), dims]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
        }
        let date = format!("Edited {}", ago(self.modified_ms, now_ms));
        // A file the title already names is not said twice.
        let file = self.file.as_ref().and_then(|p| p.file_name()).map(|name| {
            let name = name.to_string_lossy().into_owned();
            match (self.edited, self.file_title().is_some()) {
                (true, true) => "Unsaved changes".to_owned(),
                (true, false) => format!("Unsaved changes · {name}"),
                (false, true) => String::new(),
                (false, false) => name,
            }
        });
        let file = file.filter(|f| !f.is_empty());
        [Some(date), file, dims]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ")
    }
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        let summary = self.summary.as_ref()?;
        summary
            .width
            .zip(summary.height)
            .filter(|(w, h)| *w > 0 && *h > 0)
    }
}

/// v1's `ago`: just now, N min ago, N h ago, N d ago, then the date.
pub fn ago(at_ms: Option<i64>, now_ms: i64) -> String {
    let at = at_ms.unwrap_or(0);
    let s = ((now_ms - at) as f64 / 1000.).max(1.);
    if s < 90. {
        "just now".into()
    } else if s < 3600. {
        format!("{} min ago", (s / 60.).round())
    } else if s < 86400. {
        format!("{} h ago", (s / 3600.).round())
    } else if s < 604800. {
        format!("{} d ago", (s / 86400.).round())
    } else {
        // `toLocaleDateString()` in the en-US locale v1 shipped with.
        let days = at.div_euclid(86_400_000);
        let (y, m, d) = civil(days);
        format!("{m}/{d}/{y}")
    }
}
/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian.
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub rows: Vec<Row>,
    /// Membership is supplied by the service, not guessed from a time cutoff.
    pub recents: BTreeSet<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub section: Section,
    pub text: String,
    pub sort: Sort,
}
impl Query {
    /// Newest first, or by name.
    pub fn apply(&self, snapshot: &Snapshot) -> Vec<Row> {
        let text = self.text.trim().to_lowercase();
        let mut rows: Vec<_> = snapshot
            .rows
            .iter()
            .filter(|row| {
                (match self.section {
                    Section::Deleted => row.trashed,
                    Section::All => !row.trashed,
                    Section::Recents => !row.trashed && snapshot.recents.contains(&row.id),
                }) && row.name.to_lowercase().contains(&text)
            })
            .cloned()
            .collect();
        match self.sort {
            Sort::Recent => rows.sort_by(|a, b| {
                let at = |r: &Row| r.modified_ms.or(r.deleted_ms);
                at(b).cmp(&at(a)).then_with(|| a.id.cmp(&b.id))
            }),
            Sort::Name => rows.sort_by(|a, b| {
                a.name
                    .to_lowercase()
                    .cmp(&b.name.to_lowercase())
                    .then_with(|| a.id.cmp(&b.id))
            }),
        }
        // Authored v1.2.0 recents behavior: 12 until a search is entered.
        // The native spec removes pagination, not this deliberate limit.
        if self.section == Section::Recents && text.is_empty() {
            rows.truncate(12);
        }
        rows
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmptyState {
    pub title: &'static str,
    pub symbol: &'static str,
    pub detail: String,
    /// The buttons under it, the first the primary: label and command, as
    /// the header's Create menu has them.
    pub actions: &'static [(&'static str, &'static str)],
}
/// Home's empty states: v1.2.0's (`emptyState` in `legacy/ui/projects.ts`),
/// naming storyboards beside projects now that Home lists both.
pub fn empty_state(query: &Query) -> EmptyState {
    if !query.text.trim().is_empty() {
        EmptyState {
            title: "No matches",
            symbol: "magnifyingglass",
            detail: "Try a different name.".into(),
            actions: &[],
        }
    } else if query.section == Section::Deleted {
        EmptyState {
            title: "Trash is empty",
            symbol: "trash",
            detail:
                "Projects and storyboards you move to the Trash are listed here for two weeks, until you restore or delete them."
                    .into(),
            actions: &[],
        }
    } else {
        EmptyState {
            title: "No projects or storyboards yet",
            symbol: "folder",
            detail:
                "A project holds an edit: its compositions, layers and exports. A storyboard lays out the footage and ideas for one."
                    .into(),
            actions: &CREATE_ACTIONS,
        }
    }
}
/// Home's ways to start something: the header's Create menu, and the
/// buttons of an empty Home.
pub const CREATE_ACTIONS: [(&str, &str); 2] = [
    ("New Project", "newProject"),
    ("New Storyboard", "newStoryboard"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    Open,
    OpenNewWindow,
    Rename,
    Duplicate,
    Reveal,
    Trash,
    PutBack,
    DeleteImmediately,
}
impl MenuAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::OpenNewWindow => "Open in New Window",
            Self::Rename => "Rename…",
            Self::Duplicate => "Duplicate",
            Self::Reveal => "Show in Finder",
            Self::Trash => "Move to Trash…",
            Self::PutBack => "Restore",
            Self::DeleteImmediately => "Delete Forever…",
        }
    }
}
/// None is a native separator. Same data drives card, row and title menu.
pub fn context_menu(row: &Row) -> Vec<Option<MenuAction>> {
    if row.trashed {
        return vec![
            Some(MenuAction::PutBack),
            None,
            Some(MenuAction::DeleteImmediately),
        ];
    }
    let mut items = vec![
        Some(MenuAction::Open),
        Some(MenuAction::OpenNewWindow),
        None,
        Some(MenuAction::Rename),
        Some(MenuAction::Duplicate),
    ];
    if row.file.is_some() {
        items.push(Some(MenuAction::Reveal));
    }
    items.extend([None, Some(MenuAction::Trash)]);
    items
}

/// Library alerts answer `true` for their action, `false` to cancel or acknowledge.
pub fn trash_alert(row: &Row) -> Alert<bool> {
    Alert::new(
        format!("Move “{}” to Trash?", row.name),
        format!("You can restore this {} from Trash.", row.noun()),
        vec![
            Button::new("Move to Trash", true).default(),
            Button::new("Cancel", false).cancel(),
        ],
    )
}
/// A project is archived; a storyboard's file is deleted from the Trash, as
/// Finder's Delete Immediately deletes it.
pub fn delete_alert(row: &Row) -> Alert<bool> {
    Alert::new(
        format!("Delete “{}” forever?", row.name),
        if row.is_storyboard() {
            "The storyboard is deleted immediately. You can’t undo this action."
        } else {
            "The project is archived in Powermove’s storage and can’t be opened from Home again."
        },
        vec![
            Button::new("Cancel", false).default().cancel(),
            Button::new("Delete Forever", true).destructive(),
        ],
    )
    .critical()
}
/// Empty Trash… over `projects` projects and `storyboards` storyboards.
pub fn empty_trash_alert(projects: usize, storyboards: usize) -> Alert<bool> {
    let what = match (projects, storyboards) {
        (1, 0) => "the project".to_owned(),
        (n, 0) => format!("all {n} projects"),
        (0, 1) => "the storyboard".to_owned(),
        (0, n) => format!("all {n} storyboards"),
        (p, s) => format!("all {} items", p + s),
    };
    let detail = match (projects, storyboards) {
        (_, 0) => "They’re archived in Powermove’s storage and can’t be opened from Home again. Projects are also deleted automatically after two weeks in the Trash.",
        (0, _) => "Storyboards are deleted immediately. You can’t undo this action.",
        _ => "Projects are archived in Powermove’s storage and storyboards are deleted immediately; neither can be opened from Home again.",
    };
    Alert::new(
        format!("Delete {what} in the Trash forever?"),
        detail,
        vec![
            Button::new("Cancel", false).default().cancel(),
            Button::new("Empty Trash", true).destructive(),
        ],
    )
    .critical()
}
/// How many rows Home shows, in words: "12 projects", and the storyboards
/// beside them when there are any ("3 projects, 1 storyboard").
pub fn count(rows: &[Row]) -> String {
    let storyboards = rows.iter().filter(|r| r.is_storyboard()).count();
    let projects = rows.len() - storyboards;
    let words = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    match (projects, storyboards) {
        (_, 0) => words(projects, "project"),
        (0, _) => words(storyboards, "storyboard"),
        _ => format!("{}, {}", words(projects, "project"), words(storyboards, "storyboard")),
    }
}
/// Why Home's Rename was refused, for a project it cannot rename closed.
pub fn rename_refused_alert(failure: &Failure, name: &str) -> Option<Alert<bool>> {
    let (message, detail) = match failure {
        Failure::UnsavedWork => (
            format!("“{name}” has changes that weren’t saved."),
            "Open it to recover them, then rename it.",
        ),
        Failure::RenameByOpening => (
            format!("“{name}” is saved as a file."),
            "Open it to rename it.",
        ),
        _ => return None,
    };
    Some(Alert::new(
        message,
        detail,
        vec![Button::new("OK", false).default()],
    ))
}
pub fn error_alert(code: ServiceErrorCode, name: &str) -> Alert<bool> {
    // Use the approved generic error for a vanished, unnamed target.
    let code = if name.is_empty()
        && !matches!(code, ServiceErrorCode::Offline | ServiceErrorCode::DiskFull)
    {
        ServiceErrorCode::Unavailable
    } else {
        code
    };
    let (message, detail) = crate::surfaces::documents::service_copy(code, name);
    Alert::new(message, detail, vec![Button::new("OK", false).default()])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Service(ServiceErrorCode),
    /// Preserve the kernel's diagnostic locally while retaining typed copy.
    Kernel { code: ServiceErrorCode, detail: String },
    /// A storyboard's file could not be read, written or moved: its
    /// diagnostic for the Error Log, with typed copy.
    File { code: ServiceErrorCode, detail: String },
    /// Inspectable technical reason, never used as product copy.
    Unsupported(&'static str),
    Stale,
    Busy,
    /// Rename refused: the project has work a session left without saving,
    /// which its next open offers to recover.
    UnsavedWork,
    /// Rename refused: the project is a file, renamed by opening it.
    RenameByOpening,
}

/// The name a project still named "Untitled" ("Untitled 2", …) shows once
/// it is kept in a file: the file's (`RC Edit.pmv` reads "RC Edit"), as a Mac
/// document does. `None` for any other name, or with no file.
pub(crate) fn file_title(name: &str, file: Option<&std::path::Path>) -> Option<String> {
    let default = name == "Untitled"
        || name
            .strip_prefix("Untitled ")
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    if !default {
        return None;
    }
    let stem = file?.file_stem()?.to_string_lossy().into_owned();
    (!stem.is_empty()).then_some(stem)
}
/// What a project is called wherever it shows (its Home card, its tab, the
/// window's title and menus): [`file_title`], else its own name, with a
/// repeated copy suffix shown once.
pub(crate) fn shown_name(name: &str, file: Option<&std::path::Path>) -> String {
    original_name(file_title(name, file).unwrap_or_else(|| name.to_owned()))
}
/// A copy of a copy was named "X — Native — Native" (each copy added its
/// suffix again; fixed since), a recovered one "X — Recovered — Recovered":
/// a part repeated straight after itself shows once. No part that differs is
/// ever dropped: two names that still read the same are told apart by their
/// second line.
pub(crate) fn original_name(name: String) -> String {
    const SEP: &str = " — ";
    let parts: Vec<&str> = name.split(SEP).collect();
    let mut kept: Vec<&str> = Vec::with_capacity(parts.len());
    for part in parts {
        if kept.last() != Some(&part) {
            kept.push(part);
        }
    }
    kept.join(SEP)
}
#[cfg(test)]
mod original_name_tests {
    #[test]
    fn a_saved_untitled_project_shows_its_files_name() {
        let file = std::path::Path::new("/Users/someone/Movies/RC Edit.pmv");
        assert_eq!(super::shown_name("Untitled", Some(file)), "RC Edit");
        assert_eq!(super::shown_name("Untitled 3", Some(file)), "RC Edit");
        assert_eq!(super::shown_name("Untitled", None), "Untitled");
        assert_eq!(super::shown_name("Launch", Some(file)), "Launch", "a name of its own stays");
        assert_eq!(super::shown_name("Run6 — Native — Native", None), "Run6 — Native");
    }
    #[test]
    fn words_editor_title_keeps_only_one_shipped_copy_suffix() {
        let title = super::shown_name;
        assert_eq!(title("Cut", None), "Cut");
        assert_eq!(title("Cut — Native", None), "Cut — Native");
        assert_eq!(title("Cut — Native — Native", None), "Cut — Native");
    }
    #[test]
    fn a_part_repeated_after_itself_shows_once() {
        let n = |s: &str| super::original_name(s.to_owned());
        assert_eq!(n("Run6 — Native — Native"), "Run6 — Native");
        assert_eq!(n("Accept — Recovered — Recovered"), "Accept — Recovered");
        assert_eq!(
            n("Accept — Recovered — Recovered — Native — Native"),
            "Accept — Recovered — Native"
        );
        assert_eq!(n("cut — Native"), "cut — Native", "one copy keeps its name");
        assert_eq!(n("Run6"), "Run6", "the original is not its copy");
        assert_eq!(n("A — Native — Native 2"), "A — Native — Native 2");
    }
}
